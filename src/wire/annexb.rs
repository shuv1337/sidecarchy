//! H.264 Annex B normalizer (PROTOCOL.md §5).
//!
//! Parses mixed 3- and 4-byte start codes, emits 4-byte start codes only,
//! drops AUD and filler, caches SPS/PPS, and prepends them on every IDR so
//! a keyframe is always `SPS, PPS, IDR` regardless of encoder behaviour.

use thiserror::Error;

pub const START_CODE: [u8; 4] = [0, 0, 0, 1];

pub const NAL_SLICE: u8 = 1;
pub const NAL_IDR: u8 = 5;
pub const NAL_SEI: u8 = 6;
pub const NAL_SPS: u8 = 7;
pub const NAL_PPS: u8 = 8;
pub const NAL_AUD: u8 = 9;
pub const NAL_FILLER: u8 = 12;

#[derive(Debug, Clone, PartialEq, Error)]
pub enum AnnexBError {
    #[error("no NAL units in access unit")]
    Empty,
    #[error("encoder packet contains more than one H.264 picture")]
    MultiplePictures,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TelemetryPrefix {
    pub cap: f64,
    pub snd: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nalu {
    pub bytes: Vec<u8>,
}

impl Nalu {
    pub fn nal_type(&self) -> u8 {
        self.bytes.first().copied().map(nal_unit_type).unwrap_or(0)
    }
}

pub fn nal_unit_type(first_byte: u8) -> u8 {
    first_byte & 0x1f
}

/// Find the next Annex B start code. Prefers a 4-byte code when both match.
fn find_start_code(data: &[u8], from: usize) -> Option<(usize, usize)> {
    let mut i = from;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 {
            if i + 4 <= data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                return Some((i, 4));
            }
            if data[i + 2] == 1 {
                return Some((i, 3));
            }
        }
        i += 1;
    }
    None
}

/// Split `data` into (bytes before first start code, NAL bodies without start codes).
pub fn split_nalus(data: &[u8]) -> (Vec<u8>, Vec<Nalu>) {
    let Some((first_at, first_len)) = find_start_code(data, 0) else {
        return (data.to_vec(), Vec::new());
    };
    let prefix = data[..first_at].to_vec();
    let mut nalus = Vec::new();
    let mut nalu_start = first_at + first_len;
    let mut search = nalu_start;
    while let Some((at, sc_len)) = find_start_code(data, search) {
        if at >= nalu_start {
            let body = &data[nalu_start..at];
            if !body.is_empty() {
                nalus.push(Nalu {
                    bytes: body.to_vec(),
                });
            }
        }
        nalu_start = at + sc_len;
        search = nalu_start;
    }
    if nalu_start < data.len() {
        nalus.push(Nalu {
            bytes: data[nalu_start..].to_vec(),
        });
    }
    (prefix, nalus)
}

/// Everything before the first start code is the optional telemetry JSON.
pub fn strip_telemetry(data: &[u8]) -> (Option<TelemetryPrefix>, &[u8]) {
    let Some((at, _)) = find_start_code(data, 0) else {
        return (None, data);
    };
    if at == 0 {
        return (None, data);
    }
    let prefix = &data[..at];
    let rest = &data[at..];
    let telemetry = serde_json::from_slice::<serde_json::Value>(prefix)
        .ok()
        .and_then(|v| {
            Some(TelemetryPrefix {
                cap: v.get("cap")?.as_f64()?,
                snd: v.get("snd")?.as_f64()?,
            })
        });
    (telemetry, rest)
}

/// NAL types in emission order, after stripping an optional telemetry prefix.
pub fn walk_nal_types(data: &[u8]) -> Vec<u8> {
    let (_, annex) = strip_telemetry(data);
    let (_, nalus) = split_nalus(annex);
    nalus.iter().map(|n| n.nal_type()).collect()
}

pub fn contains_vcl(data: &[u8]) -> bool {
    walk_nal_types(data)
        .into_iter()
        .any(|nal_type| (NAL_SLICE..=NAL_IDR).contains(&nal_type))
}

fn first_mb_in_slice(nalu: &[u8]) -> Option<u32> {
    let mut rbsp = Vec::with_capacity(nalu.len().saturating_sub(1));
    let mut zeros = 0;
    for &byte in nalu.get(1..)? {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        rbsp.push(byte);
        zeros = if byte == 0 { zeros + 1 } else { 0 };
    }

    let mut bit = 0usize;
    let mut leading_zeros = 0u32;
    while bit < rbsp.len() * 8 && ((rbsp[bit / 8] >> (7 - bit % 8)) & 1) == 0 {
        leading_zeros += 1;
        bit += 1;
    }
    if bit >= rbsp.len() * 8 || leading_zeros > 31 {
        return None;
    }
    bit += 1;
    let mut suffix = 0u32;
    for _ in 0..leading_zeros {
        if bit >= rbsp.len() * 8 {
            return None;
        }
        suffix = (suffix << 1) | u32::from((rbsp[bit / 8] >> (7 - bit % 8)) & 1);
        bit += 1;
    }
    Some(((1u32 << leading_zeros) - 1) + suffix)
}

fn picture_starts(nalus: &[Nalu]) -> usize {
    nalus
        .iter()
        .filter(|nalu| {
            (NAL_SLICE..=NAL_IDR).contains(&nalu.nal_type())
                && first_mb_in_slice(&nalu.bytes) == Some(0)
        })
        .count()
}

pub fn picture_count(data: &[u8]) -> usize {
    let (_, annex) = strip_telemetry(data);
    let (_, nalus) = split_nalus(annex);
    picture_starts(&nalus)
}

fn emit(out: &mut Vec<u8>, nalu: &[u8]) {
    if nalu.is_empty() {
        return;
    }
    out.extend_from_slice(&START_CODE);
    out.extend_from_slice(nalu);
}

/// Stateful normalizer: one access unit in, one access unit out.
#[derive(Debug, Clone, Default)]
pub struct AnnexBNormalizer {
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
}

impl AnnexBNormalizer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn sps(&self) -> Option<&[u8]> {
        self.sps.as_deref()
    }

    pub fn pps(&self) -> Option<&[u8]> {
        self.pps.as_deref()
    }

    /// Parse mixed 3/4-byte start codes; emit 4-byte only; drop AUD/filler;
    /// cache SPS/PPS; prepend them on IDR. Preserves a telemetry prefix if
    /// present. Returns `Err` only when the input contains no NAL units.
    pub fn normalize(&mut self, input: &[u8]) -> Result<Vec<u8>, AnnexBError> {
        let (prefix, nalus) = split_nalus(input);
        if nalus.is_empty() {
            // Bare NAL without a start code (some encoders). Treat as one unit.
            if !input.is_empty() && find_start_code(input, 0).is_none() {
                let nalu = Nalu {
                    bytes: input.to_vec(),
                };
                return Ok(self.emit_access_unit(&[], std::slice::from_ref(&nalu)));
            }
            return Err(AnnexBError::Empty);
        }
        if picture_starts(&nalus) > 1 {
            return Err(AnnexBError::MultiplePictures);
        }
        Ok(self.emit_access_unit(&prefix, &nalus))
    }

    fn emit_access_unit(&mut self, prefix: &[u8], nalus: &[Nalu]) -> Vec<u8> {
        let mut rest = Vec::with_capacity(nalus.len());
        let mut saw_idr = false;
        for nalu in nalus {
            match nalu.nal_type() {
                NAL_SPS => self.sps = Some(nalu.bytes.clone()),
                NAL_PPS => self.pps = Some(nalu.bytes.clone()),
                NAL_AUD | NAL_FILLER => continue,
                NAL_IDR => {
                    saw_idr = true;
                    rest.push(nalu);
                }
                _ => rest.push(nalu),
            }
        }

        let mut out = Vec::with_capacity(
            prefix.len() + 64 + nalus.iter().map(|n| n.bytes.len() + 4).sum::<usize>(),
        );
        out.extend_from_slice(prefix);

        if saw_idr {
            if let Some(sps) = &self.sps {
                emit(&mut out, sps);
            }
            if let Some(pps) = &self.pps {
                emit(&mut out, pps);
            }
            for nalu in rest {
                let ty = nalu.nal_type();
                if ty == NAL_SPS || ty == NAL_PPS {
                    continue;
                }
                emit(&mut out, &nalu.bytes);
            }
        } else {
            for nalu in rest {
                emit(&mut out, &nalu.bytes);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sc3() -> &'static [u8] {
        &[0, 0, 1]
    }
    fn sc4() -> &'static [u8] {
        &START_CODE
    }

    fn concat(parts: &[&[u8]]) -> Vec<u8> {
        parts.iter().copied().flatten().copied().collect()
    }

    #[test]
    fn mixed_start_codes_emit_four_byte_only() {
        let sps = [0x67, 0x42];
        let pps = [0x68, 0xce];
        let idr = [0x65, 0x88];
        let input = concat(&[sc3(), &sps, sc4(), &pps, sc3(), &idr]);
        let mut n = AnnexBNormalizer::new();
        let out = n.normalize(&input).unwrap();
        let mut i = 0;
        let mut codes = 0;
        while i + 3 < out.len() {
            if i + 4 <= out.len()
                && out[i] == 0
                && out[i + 1] == 0
                && out[i + 2] == 0
                && out[i + 3] == 1
            {
                codes += 1;
                i += 4;
                continue;
            }
            if out[i] == 0 && out[i + 1] == 0 && out[i + 2] == 1 {
                panic!("3-byte start code at {i}");
            }
            i += 1;
        }
        assert_eq!(codes, 3);
        assert_eq!(walk_nal_types(&out), vec![NAL_SPS, NAL_PPS, NAL_IDR]);
    }

    #[test]
    fn drops_aud_and_filler() {
        let sps = [0x67, 0x00];
        let pps = [0x68, 0x00];
        let aud = [0x09, 0x10];
        let idr = [0x65, 0x00];
        let filler = [0x0c, 0xff];
        let input = concat(&[
            sc4(),
            &sps,
            sc3(),
            &aud,
            sc4(),
            &pps,
            sc3(),
            &filler,
            sc4(),
            &idr,
        ]);
        let mut n = AnnexBNormalizer::new();
        let out = n.normalize(&input).unwrap();
        assert_eq!(walk_nal_types(&out), vec![NAL_SPS, NAL_PPS, NAL_IDR]);
    }

    #[test]
    fn caches_sps_pps_and_prepends_on_later_idr() {
        let sps = [0x67, 0xaa];
        let pps = [0x68, 0xbb];
        let idr = [0x65, 0xcc];
        let p = [0x41, 0xdd];
        let mut n = AnnexBNormalizer::new();
        n.normalize(&concat(&[sc4(), &sps, sc4(), &pps, sc4(), &idr]))
            .unwrap();
        let p_out = n.normalize(&concat(&[sc3(), &p])).unwrap();
        assert_eq!(walk_nal_types(&p_out), vec![NAL_SLICE]);
        let idr_out = n.normalize(&concat(&[sc4(), &idr])).unwrap();
        assert_eq!(walk_nal_types(&idr_out), vec![NAL_SPS, NAL_PPS, NAL_IDR]);
        assert_eq!(&idr_out[4..6], &sps);
        assert_eq!(&idr_out[10..12], &pps);
    }

    #[test]
    fn does_not_duplicate_leading_sps_pps_on_idr() {
        let sps = [0x67, 0x11];
        let pps = [0x68, 0x22];
        let idr = [0x65, 0x33];
        let mut n = AnnexBNormalizer::new();
        let out = n
            .normalize(&concat(&[sc4(), &sps, sc4(), &pps, sc4(), &idr]))
            .unwrap();
        assert_eq!(walk_nal_types(&out), vec![NAL_SPS, NAL_PPS, NAL_IDR]);
    }

    #[test]
    fn preserves_and_strips_telemetry_prefix() {
        let prefix = br#"{"cap":10,"snd":12}"#;
        let idr = [0x65, 0x01];
        let sps = [0x67, 0x01];
        let pps = [0x68, 0x01];
        let input = concat(&[prefix, sc4(), &sps, sc4(), &pps, sc4(), &idr]);
        let mut n = AnnexBNormalizer::new();
        let out = n.normalize(&input).unwrap();
        assert!(out.starts_with(prefix));
        let (tel, rest) = strip_telemetry(&out);
        assert_eq!(
            tel,
            Some(TelemetryPrefix {
                cap: 10.0,
                snd: 12.0
            })
        );
        assert_eq!(walk_nal_types(rest), vec![NAL_SPS, NAL_PPS, NAL_IDR]);
    }

    #[test]
    fn empty_input_errors() {
        let mut n = AnnexBNormalizer::new();
        assert_eq!(n.normalize(&[]).unwrap_err(), AnnexBError::Empty);
    }

    #[test]
    fn rejects_two_pictures_in_one_encoder_packet() {
        let first_picture = [0x41, 0x80]; // first_mb_in_slice = 0
        let second_picture = [0x41, 0x80];
        let input = concat(&[sc4(), &first_picture, sc4(), &second_picture]);
        let mut n = AnnexBNormalizer::new();
        assert_eq!(
            n.normalize(&input).unwrap_err(),
            AnnexBError::MultiplePictures
        );
    }

    #[test]
    fn permits_multiple_slices_of_one_picture() {
        let first_slice = [0x41, 0x80]; // first_mb_in_slice = 0
        let later_slice = [0x41, 0x40]; // first_mb_in_slice = 1
        let input = concat(&[sc4(), &first_slice, sc4(), &later_slice]);
        let mut n = AnnexBNormalizer::new();
        assert_eq!(walk_nal_types(&n.normalize(&input).unwrap()), [1, 1]);
    }
}
