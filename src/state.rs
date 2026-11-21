//! Persistent sender state under `$XDG_STATE_HOME/opendisplay-hypr/`.
//!
//! Two things live here:
//!
//! * the **managed-output ledger** — every headless output this process asks a
//!   compositor to create is recorded *before* the create call returns to the
//!   caller, so a `kill -9` still leaves a record that the next start can sweep
//!   (PLAN M2, lifecycle step 5);
//! * **device associations** — USB `udid` ↔ per-install `hello.id`, kept apart
//!   on purpose because they are different namespaces (PLAN M8/D9).
//!
//! The file is TOML and is rewritten atomically (temp file + rename) so a crash
//! mid-write cannot truncate the ledger. A corrupt or unreadable ledger is
//! never fatal: it is renamed aside and a fresh one is started, because losing
//! the ledger costs at most one stranded output that a compositor restart also
//! clears.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// Current on-disk schema version. Bump when a field changes meaning.
pub const STATE_VERSION: u32 = 1;

/// File name inside the state directory.
pub const LEDGER_FILE: &str = "managed-outputs.toml";

/// One output this process created and is responsible for removing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ManagedOutput {
    /// The name the compositor actually assigned. This is what `remove` takes.
    pub name: String,
    /// The name we asked for. Differs from `name` when the compositor ignored
    /// the requested name and handed back e.g. `HEADLESS-2`.
    pub requested_name: String,
    /// True when `name == requested_name`, i.e. the name-preserving path.
    #[serde(default)]
    pub name_preserved: bool,
    /// `hello.id` of the device this output belongs to, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    /// PID that created it. Used only for diagnostics in log lines.
    #[serde(default)]
    pub pid: u32,
    /// Unix seconds at creation, for diagnostics.
    #[serde(default)]
    pub created_unix: u64,
    /// Workspaces that were on the output when it was last torn down for sleep,
    /// so a restart can still restore them (PLAN M7).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parked_workspaces: Vec<String>,
}

impl ManagedOutput {
    /// Record for an output that the compositor named as requested.
    pub fn new(requested_name: impl Into<String>, assigned_name: impl Into<String>) -> Self {
        let requested_name = requested_name.into();
        let name = assigned_name.into();
        Self {
            name_preserved: name == requested_name,
            name,
            requested_name,
            device_id: None,
            pid: std::process::id(),
            created_unix: now_unix(),
            parked_workspaces: Vec::new(),
        }
    }

    /// Attach the originating device id.
    #[must_use]
    pub fn with_device(mut self, device_id: impl Into<String>) -> Self {
        self.device_id = Some(device_id.into());
        self
    }
}

/// A remembered USB ↔ install-id pairing (PLAN M8). Written only once an
/// observed connection has produced a `hello.id`; never assumed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceAssociation {
    /// usbmuxd hardware UDID.
    pub udid: String,
    /// `hello.id`, a per-install UUID from the iOS receiver.
    pub install_id: String,
    /// Best-effort human name from lockdown, purely cosmetic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    #[serde(default)]
    pub last_seen_unix: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct StateDoc {
    #[serde(default)]
    version: u32,
    /// Keyed by actual output name so a repeated create is idempotent.
    #[serde(default)]
    outputs: BTreeMap<String, ManagedOutput>,
    #[serde(default)]
    associations: Vec<DeviceAssociation>,
    /// Workspaces parked while a device output is absent, keyed by `hello.id`.
    #[serde(default)]
    parked: BTreeMap<String, Vec<String>>,
}

/// What a startup sweep decided to do about each ledger entry.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SweepPlan {
    /// Entries whose output still exists and still looks virtual: remove the
    /// output from the compositor, then clear the entry.
    pub remove: Vec<ManagedOutput>,
    /// Entries whose output is gone: clear the entry only.
    pub forget: Vec<ManagedOutput>,
    /// Entries whose name now resolves to something that is *not* virtual.
    /// These are left completely alone — a real monitor must never be removed
    /// because a stale ledger happens to name it.
    pub skipped: Vec<ManagedOutput>,
}

impl SweepPlan {
    /// True when there is nothing at all to do.
    pub fn is_empty(&self) -> bool {
        self.remove.is_empty() && self.forget.is_empty() && self.skipped.is_empty()
    }
}

/// A live output as far as the sweep is concerned. Kept as a tiny local type so
/// `state` does not depend on `compositor`, which lets it be unit-tested with
/// no compositor at all.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveOutput {
    pub name: String,
    /// True when the compositor reports this output as headless/virtual.
    pub virtual_output: bool,
}

impl LiveOutput {
    pub fn new(name: impl Into<String>, virtual_output: bool) -> Self {
        Self {
            name: name.into(),
            virtual_output,
        }
    }
}

/// Handle on the state directory.
#[derive(Debug)]
pub struct StateStore {
    path: PathBuf,
    doc: StateDoc,
}

impl StateStore {
    /// Open (or start) the ledger under the default state directory.
    pub fn open_default() -> Result<Self> {
        Self::open_at(&default_state_dir()?)
    }

    /// Open (or start) the ledger under an explicit directory. Used by tests.
    pub fn open_at(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir)
            .with_context(|| format!("creating state directory {}", dir.display()))?;
        let path = dir.join(LEDGER_FILE);
        let doc = match fs::read_to_string(&path) {
            Ok(text) => match toml::from_str::<StateDoc>(&text) {
                Ok(mut doc) => {
                    doc.version = STATE_VERSION;
                    doc
                }
                Err(err) => {
                    // Corruption is survivable; keep the evidence, start clean.
                    let aside = path.with_extension("toml.corrupt");
                    let _ = fs::rename(&path, &aside);
                    tracing::warn!(
                        error = %err,
                        moved_to = %aside.display(),
                        "managed-output ledger unreadable; starting a fresh one"
                    );
                    StateDoc {
                        version: STATE_VERSION,
                        ..StateDoc::default()
                    }
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => StateDoc {
                version: STATE_VERSION,
                ..StateDoc::default()
            },
            Err(err) => {
                return Err(err).with_context(|| format!("reading {}", path.display()));
            }
        };
        Ok(Self { path, doc })
    }

    /// Path of the ledger file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// All recorded outputs, in stable name order.
    pub fn outputs(&self) -> impl Iterator<Item = &ManagedOutput> {
        self.doc.outputs.values()
    }

    /// Look one up by actual output name.
    pub fn output(&self, name: &str) -> Option<&ManagedOutput> {
        self.doc.outputs.get(name)
    }

    /// Record an output and flush immediately. Callers must do this *before*
    /// they start depending on the output, so a hard kill still leaves a trace.
    pub fn record_output(&mut self, entry: ManagedOutput) -> Result<()> {
        self.doc.outputs.insert(entry.name.clone(), entry);
        self.flush()
    }

    /// Replace the recorded name for an entry, for the rename that happens when
    /// a compositor assigns a different name than the one requested.
    pub fn rename_output(&mut self, old_name: &str, new_name: &str) -> Result<()> {
        if let Some(mut entry) = self.doc.outputs.remove(old_name) {
            entry.name = new_name.to_string();
            entry.name_preserved = entry.name == entry.requested_name;
            self.doc.outputs.insert(entry.name.clone(), entry);
            self.flush()?;
        }
        Ok(())
    }

    /// Remember the workspaces parked off an output that is being torn down for
    /// sleep, so a restart in the meantime can still restore them.
    pub fn park_workspaces(&mut self, name: &str, workspaces: &[String]) -> Result<()> {
        if let Some(entry) = self.doc.outputs.get_mut(name) {
            entry.parked_workspaces = workspaces.to_vec();
            self.flush()?;
        }
        Ok(())
    }

    pub fn park_device_workspaces(&mut self, device_id: &str, workspaces: &[String]) -> Result<()> {
        self.doc
            .parked
            .insert(device_id.to_owned(), workspaces.to_vec());
        self.flush()
    }

    pub fn device_workspaces(&self, device_id: &str) -> &[String] {
        self.doc
            .parked
            .get(device_id)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    pub fn take_device_workspaces(&mut self, device_id: &str) -> Result<Vec<String>> {
        let removed = self.doc.parked.remove(device_id);
        if removed.is_some() {
            self.flush()?;
        }
        Ok(removed.unwrap_or_default())
    }

    /// Drop an entry after the output has actually been removed.
    pub fn clear_output(&mut self, name: &str) -> Result<()> {
        if self.doc.outputs.remove(name).is_some() {
            self.flush()?;
        }
        Ok(())
    }

    /// Persist a UDID ↔ install-id pairing observed on a real connection.
    pub fn associate(
        &mut self,
        udid: &str,
        install_id: &str,
        device_name: Option<&str>,
    ) -> Result<()> {
        let now = now_unix();
        if let Some(existing) = self.doc.associations.iter_mut().find(|a| a.udid == udid) {
            existing.install_id = install_id.to_string();
            if device_name.is_some() {
                existing.device_name = device_name.map(str::to_string);
            }
            existing.last_seen_unix = now;
        } else {
            self.doc.associations.push(DeviceAssociation {
                udid: udid.to_string(),
                install_id: install_id.to_string(),
                device_name: device_name.map(str::to_string),
                last_seen_unix: now,
            });
        }
        self.flush()
    }

    /// True when the ledger has seen this install id before.
    pub fn knows_install_id(&self, install_id: &str) -> bool {
        self.doc
            .associations
            .iter()
            .any(|a| a.install_id == install_id)
            || self.doc.parked.contains_key(install_id)
            || self
                .doc
                .outputs
                .values()
                .any(|o| o.device_id.as_deref() == Some(install_id))
    }

    /// The install id previously observed for a USB device, if any.
    pub fn install_id_for_udid(&self, udid: &str) -> Option<&str> {
        self.doc
            .associations
            .iter()
            .find(|a| a.udid == udid)
            .map(|a| a.install_id.as_str())
    }

    /// Decide what to do about ledger entries given the compositor's current
    /// output set. Pure with respect to the compositor: it only reads.
    ///
    /// Entries are matched by *name from the ledger only*, so an unrelated
    /// `HEADLESS-*` output created by some other tool is never touched.
    pub fn plan_sweep(&self, live: &[LiveOutput]) -> SweepPlan {
        let mut plan = SweepPlan::default();
        for entry in self.doc.outputs.values() {
            match live.iter().find(|o| o.name == entry.name) {
                Some(o) if o.virtual_output => plan.remove.push(entry.clone()),
                Some(_) => plan.skipped.push(entry.clone()),
                None => plan.forget.push(entry.clone()),
            }
        }
        plan
    }

    /// Clear every entry a completed sweep dealt with. `skipped` entries are
    /// deliberately kept: they name something we refused to touch, and a human
    /// should see them in the file.
    pub fn commit_sweep(&mut self, plan: &SweepPlan) -> Result<()> {
        let mut changed = false;
        for entry in plan.remove.iter().chain(plan.forget.iter()) {
            changed |= self.doc.outputs.remove(&entry.name).is_some();
        }
        if changed {
            self.flush()?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        self.doc.version = STATE_VERSION;
        let text = toml::to_string_pretty(&self.doc).context("serializing sender state")?;
        let dir = self
            .path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("state path {} has no parent", self.path.display()))?;
        fs::create_dir_all(dir)?;
        let tmp = self.path.with_extension("toml.tmp");
        {
            let mut f =
                fs::File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
            f.write_all(text.as_bytes())?;
            f.sync_all()?;
        }
        fs::rename(&tmp, &self.path)
            .with_context(|| format!("replacing {}", self.path.display()))?;
        Ok(())
    }
}

/// `$XDG_STATE_HOME/opendisplay-hypr`, falling back to `~/.local/state/...`.
pub fn default_state_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(dir).join("opendisplay-hypr"));
    }
    let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("no home directory"))?;
    Ok(home.join(".local/state/opendisplay-hypr"))
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, StateStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::open_at(dir.path()).unwrap();
        (dir, store)
    }

    #[test]
    fn records_and_reloads_an_output() {
        let (dir, mut s) = store();
        s.record_output(ManagedOutput::new("OD-abc", "OD-abc").with_device("dev-1"))
            .unwrap();
        let reloaded = StateStore::open_at(dir.path()).unwrap();
        let e = reloaded.output("OD-abc").expect("entry survives reload");
        assert!(e.name_preserved);
        assert_eq!(e.device_id.as_deref(), Some("dev-1"));
    }

    #[test]
    fn assigned_name_differs_from_requested() {
        let e = ManagedOutput::new("OD-abc", "HEADLESS-2");
        assert!(!e.name_preserved);
        assert_eq!(e.name, "HEADLESS-2");
        assert_eq!(e.requested_name, "OD-abc");
    }

    #[test]
    fn sweep_removes_only_ledger_entries_that_are_still_virtual() {
        let (_dir, mut s) = store();
        s.record_output(ManagedOutput::new("OD-a", "OD-a")).unwrap();
        s.record_output(ManagedOutput::new("OD-b", "HEADLESS-9"))
            .unwrap();
        s.record_output(ManagedOutput::new("OD-c", "OD-c")).unwrap();

        let live = vec![
            LiveOutput::new("DP-1", false),
            LiveOutput::new("HEADLESS-3", true), // not ours: must be ignored
            LiveOutput::new("OD-a", true),       // ours and still virtual
            LiveOutput::new("OD-c", false),      // name got reused by a real monitor
        ];
        let plan = s.plan_sweep(&live);
        assert_eq!(
            plan.remove.iter().map(|e| &e.name).collect::<Vec<_>>(),
            vec!["OD-a"]
        );
        assert_eq!(
            plan.forget.iter().map(|e| &e.name).collect::<Vec<_>>(),
            vec!["HEADLESS-9"]
        );
        assert_eq!(
            plan.skipped.iter().map(|e| &e.name).collect::<Vec<_>>(),
            vec!["OD-c"]
        );
        assert!(
            !live
                .iter()
                .any(|o| o.name == "HEADLESS-3" && plan.remove.iter().any(|e| e.name == o.name))
        );
    }

    #[test]
    fn commit_sweep_keeps_skipped_entries() {
        let (_dir, mut s) = store();
        s.record_output(ManagedOutput::new("OD-a", "OD-a")).unwrap();
        s.record_output(ManagedOutput::new("OD-c", "OD-c")).unwrap();
        let live = vec![
            LiveOutput::new("OD-a", true),
            LiveOutput::new("OD-c", false),
        ];
        let plan = s.plan_sweep(&live);
        s.commit_sweep(&plan).unwrap();
        assert!(s.output("OD-a").is_none());
        assert!(s.output("OD-c").is_some());
    }

    #[test]
    fn empty_sweep_on_empty_ledger() {
        let (_dir, s) = store();
        assert!(
            s.plan_sweep(&[LiveOutput::new("HEADLESS-1", true)])
                .is_empty()
        );
    }

    #[test]
    fn rename_tracks_the_assigned_name() {
        let (_dir, mut s) = store();
        s.record_output(ManagedOutput::new("OD-x", "OD-x")).unwrap();
        s.rename_output("OD-x", "HEADLESS-4").unwrap();
        assert!(s.output("OD-x").is_none());
        let e = s.output("HEADLESS-4").unwrap();
        assert_eq!(e.requested_name, "OD-x");
        assert!(!e.name_preserved);
    }

    #[test]
    fn parks_and_clears_workspaces() {
        let (dir, mut s) = store();
        s.record_output(ManagedOutput::new("OD-a", "OD-a")).unwrap();
        s.park_workspaces("OD-a", &["7".into(), "8".into()])
            .unwrap();
        let reloaded = StateStore::open_at(dir.path()).unwrap();
        assert_eq!(
            reloaded.output("OD-a").unwrap().parked_workspaces,
            vec!["7", "8"]
        );
        s.clear_output("OD-a").unwrap();
        assert!(
            StateStore::open_at(dir.path())
                .unwrap()
                .output("OD-a")
                .is_none()
        );
    }

    #[test]
    fn device_parked_workspaces_survive_output_removal_and_restart() {
        let (dir, mut s) = store();
        s.record_output(ManagedOutput::new("OD-a", "OD-a").with_device("device-a"))
            .unwrap();
        s.park_device_workspaces("device-a", &["7".into(), "8".into()])
            .unwrap();
        s.clear_output("OD-a").unwrap();

        let mut reloaded = StateStore::open_at(dir.path()).unwrap();
        assert_eq!(reloaded.device_workspaces("device-a"), ["7", "8"]);
        assert_eq!(
            reloaded.take_device_workspaces("device-a").unwrap(),
            ["7", "8"]
        );
        assert!(
            StateStore::open_at(dir.path())
                .unwrap()
                .device_workspaces("device-a")
                .is_empty()
        );
    }

    #[test]
    fn associations_are_separate_from_hello_ids() {
        let (_dir, mut s) = store();
        assert_eq!(s.install_id_for_udid("UDID1"), None);
        s.associate("UDID1", "install-uuid", Some("iPad")).unwrap();
        assert_eq!(s.install_id_for_udid("UDID1"), Some("install-uuid"));
        s.associate("UDID1", "install-uuid-2", None).unwrap();
        assert_eq!(s.install_id_for_udid("UDID1"), Some("install-uuid-2"));
        assert_eq!(s.doc.associations.len(), 1);
    }

    #[test]
    fn corrupt_ledger_is_moved_aside_not_fatal() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(LEDGER_FILE), "this is not = = toml [[[").unwrap();
        let s = StateStore::open_at(dir.path()).unwrap();
        assert_eq!(s.outputs().count(), 0);
        assert!(dir.path().join("managed-outputs.toml.corrupt").exists());
    }
}
