// QML callers import TextSafety.js as TextSafety alongside this script; QML
// supplies that namespace in the importing object's context. Node can use the
// same model directly without evaluating any QML-specific syntax.
var nodeTextSafety = typeof module !== "undefined" && module.exports ? require("./TextSafety.js") : null

function safety() {
  return nodeTextSafety || TextSafety
}

var PLUGIN_ID = "dev.shuv.sidecarchy"
var UNIT_NAME = "sidecarchy-session"
var DEFAULT_BACKEND = "opendisplay-hypr"
var MIN_PROTO = 1
var MAX_PROTO = 2
var MAX_LINE_BYTES = 65536
var MAX_LIST_BYTES = 1048576
var MAX_RECEIVERS = 64
var MAX_SAVED_RECEIVERS = 16
var SCAN_STALE_MS = 10000
var PUBLIC_STATES = ["starting", "connecting", "streaming", "sleeping", "retrying", "stopping", "ended"]
var WIFI_END_REASONS = ["peer_not_paired", "tls_auth_failed", "alpn_mismatch", "receiver_busy"]
var ENDED_REASONS = ["stopped", "lease_expired", "receiver_closed", "receiver_refused",
  "receiver_withdrawn", "identity_mismatch", "error"].concat(WIFI_END_REASONS)
var FEATURES = ["wifi", "usb", "wifi-mtls"]
var SETTINGS = ["position", "scale", "encoder", "fps", "bitrate", "showCursor", "lastUsedMs"]

function object(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value)
}

function readJson(raw, limit) {
  if (typeof raw !== "string" || raw.length > limit || safety().utf8Length(raw) > limit) return null
  try {
    var parsed = JSON.parse(raw)
    return object(parsed) ? parsed : null
  } catch (e) {
    return null
  }
}

function numeric(n, min, max, integer) {
  return typeof n === "number" && n >= min && n <= max && (!integer || Math.floor(n) === n) ? n : null
}

function counter(n) {
  return numeric(n, 0, 9007199254740991, true)
}

function u32(n) {
  return numeric(n, 0, 4294967295, true)
}

function display(value, cap) {
  return typeof value === "string" ? safety().plainText(value, cap) || null : null
}

function token(value, re, max) {
  return safety().validateToken(value, re, max) ? value : null
}

function installId(value) {
  return token(value, /^[A-Za-z0-9][A-Za-z0-9._-]*$/, 128)
}

function usbId(value) {
  return token(value, /^[A-Za-z0-9][A-Za-z0-9-]*$/, 128)
}

function endpoint(value) {
  var checked = token(value, /^(?:[A-Za-z0-9][A-Za-z0-9.-]*|\[[0-9A-Fa-f:.]+\]):[0-9]{1,5}$/, 255)
  if (!checked) return null
  var port = Number(checked.slice(checked.lastIndexOf(":") + 1))
  return port > 0 && port <= 65535 ? checked : null
}

function selectionKey(transport, value) {
  if (typeof value !== "string") return null
  if (transport === "usb") return value.indexOf("udid:") === 0 && usbId(value.slice(5)) ? value : null
  if (transport !== "wifi") return null
  if (value.indexOf("addr:") === 0) return endpoint(value.slice(5)) ? value : null
  return installId(value)
}

function ipv4(value) {
  var parts = value.split(".")
  return parts.length === 4 && parts.every(function(p) {
    return /^(0|[1-9][0-9]{0,2})$/.test(p) && Number(p) <= 255
  })
}

function ipLiteral(value) {
  if (!token(value, /^[0-9a-fA-F:.]+$/, 45)) return null
  if (value.indexOf(":") === -1) return ipv4(value) ? value : null
  var groups = value
  if (groups.indexOf(".") !== -1) {
    var tail = groups.lastIndexOf(":") + 1
    if (!ipv4(groups.slice(tail))) return null
    groups = groups.slice(0, tail) + "0:0"
  }
  var halves = groups.split("::")
  if (halves.length > 2) return null
  var count = 0
  for (var i = 0; i < halves.length; ++i) {
    if (!halves[i]) continue
    var words = halves[i].split(":")
    if (!words.every(function(w) { return /^[0-9a-fA-F]{1,4}$/.test(w) })) return null
    count += words.length
  }
  return (halves.length === 2 ? count < 8 : count === 8) ? value : null
}

// A backend-saved manual host may be a DNS name. Display it, but only
// synthesize --host for literal IPs; the backend owns saved route resolution.
function dnsHost(value) {
  return !!token(value, /^[a-zA-Z0-9.-]+$/, 253) && /[a-zA-Z]/.test(value)
    && value.replace(/\.$/, "").split(".").every(function(label) {
      return /^[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?$/.test(label)
    })
}

function socketAddress(value) {
  if (!endpoint(value)) return null
  var split = value.lastIndexOf(":")
  var host = value.slice(0, split)
  if (host[0] === "[") {
    host = host.slice(1, -1)
    if (host.indexOf(":") === -1) return null
  }
  return ipLiteral(host) ? { host: host, port: Number(value.slice(split + 1)) } : null
}

// Rust's short_fp is the first four bytes of the SHA-256 digest, in hex.
function shortFingerprint(fp) {
  if (!token(fp, /^sha256:[A-Za-z0-9_-]{42}[AEIMQUYcgkosw048]$/, 50)) return null
  var alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"
  var bits = 0
  for (var i = 7; i < 13; ++i) bits = bits * 64 + alphabet.indexOf(fp[i])
  var hex = ("00000000" + Math.floor(bits / 16).toString(16)).slice(-8).toUpperCase()
  return hex.slice(0, 4) + "-" + hex.slice(4)
}

function sanitizeSecurity(receiver) {
  var sec = receiver.security
  if (!object(sec)) return null
  if (receiver.transport === "usb" && sec.mode === "usb-usbmuxd" && sec.peer_fp == null)
    return { mode: sec.mode, peer_fp: null }
  if (receiver.transport !== "wifi" || sec.mode !== "tls13-mtls") return null
  var short = shortFingerprint(sec.peer_fp)
  return short ? { mode: sec.mode, peer_fp: sec.peer_fp, peer_fp_short: short } : null
}

// A live peer whose hello has unusable features is kept (as featureless) so it is rejected once,
// not retried; the executable probe stays strict and classifies it as broken.
function sanitizeHello(doc, lenientFeatures) {
  var listed = object(doc) && Array.isArray(doc.features)
  if (!object(doc) || doc.type !== "hello" || u32(doc.proto) === null
      || !display(doc.backend_version, 64) || !u32(doc.pid) || (!listed && !lenientFeatures)) return null
  return { type: "hello", proto: doc.proto, backend_version: display(doc.backend_version, 64),
    pid: doc.pid, features: listed ? FEATURES.filter(function(t) { return doc.features.indexOf(t) !== -1 }) : [] }
}

function sanitizeReceiver(r) {
  if (!object(r) || ["wifi", "usb", "auto"].indexOf(r.transport) === -1) return null
  return { transport: r.transport, name: display(r.name, 120), address: endpoint(r.address),
    udid: usbId(r.udid), install_id: installId(r.install_id), protocol_version: u32(r.protocol_version),
    security: sanitizeSecurity(r) }
}

function sanitizeOutput(o) {
  if (!object(o) || !object(o.position)) return null
  var name = display(o.name, 120)
  var width = u32(o.width)
  var height = u32(o.height)
  var scale = numeric(o.scale, 0.01, 100, false)
  var x = numeric(o.position.x, -2147483648, 2147483647, true)
  var y = numeric(o.position.y, -2147483648, 2147483647, true)
  return name && width && height && scale && x !== null && y !== null
    ? { name: name, width: width, height: height, scale: scale, position: { x: x, y: y } } : null
}

function sanitizeState(doc) {
  if (!object(doc) || doc.type !== "state" || PUBLIC_STATES.indexOf(doc.state) === -1) return null
  var reason = ENDED_REASONS.indexOf(doc.reason) !== -1 ? doc.reason : null
  if (doc.state === "ended" && !reason) return null
  var result = { type: "state", state: doc.state, since_ms: counter(doc.since_ms),
    receiver: sanitizeReceiver(doc.receiver), output: sanitizeOutput(doc.output),
    encoder: object(doc.encoder) ? { backend: display(doc.encoder.backend, 64),
      fps_target: u32(doc.encoder.fps_target), bitrate: counter(doc.encoder.bitrate) } : null,
    lease: object(doc.lease) ? { attached: doc.lease.attached === true, grace_s: counter(doc.lease.grace_s) } : null,
    last_error: display(doc.last_error, 200), attempt: u32(doc.attempt), next_retry_ms: counter(doc.next_retry_ms) }
  if (doc.state === "ended") result.reason = reason
  return result
}

function sanitizeStats(doc) {
  if (!object(doc) || doc.type !== "stats") return null
  return { type: "stats", fps: u32(doc.fps), encode_ms: numeric(doc.encode_ms, 0, 60000, false),
    queue_bytes: counter(doc.queue_bytes), phone: object(doc.phone)
      ? { fps: numeric(doc.phone.fps, 0, 1000, false) } : null }
}

function sanitizeBye(doc) {
  return object(doc) && doc.type === "bye" && ENDED_REASONS.indexOf(doc.reason) !== -1
    ? { type: "bye", reason: doc.reason, last_error: display(doc.last_error, 200) } : null
}

function parseLine(raw) {
  var doc = readJson(raw, MAX_LINE_BYTES)
  if (!doc) return null
  switch (doc.type) {
  case "hello": return sanitizeHello(doc, true)
  case "state": return sanitizeState(doc)
  case "stats": return sanitizeStats(doc)
  case "bye": return sanitizeBye(doc)
  default: return null
  }
}

function parsePairingEvent(raw) {
  var d = readJson(raw, MAX_LINE_BYTES)
  if (!d || !token(d.tx_id, /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/, 36)) return null
  if (d.type === "ready") {
    var matrix = d.qr_matrix
    if (!Array.isArray(matrix) || matrix.length < 21 || matrix.length > 177 || (matrix.length - 21) % 4
        || !matrix.every(function(row) { return Array.isArray(row) && row.length === matrix.length
          && row.every(function(bit) { return bit === 0 || bit === 1 }) })
        || !token(d.sender_fp_short, /^[A-F0-9]{4}-[A-F0-9]{4}$/, 9)
        || !numeric(d.expires_in_s, 1, 120, true)) return null
    var uri = null
    if (d.qr_uri !== undefined && d.qr_uri !== null) {
      uri = token(d.qr_uri, /^sidecarchy:\/\/pair\?v=1&sid=[A-Za-z0-9._-]+&sfp=[A-Za-z0-9_-]{43}&tok=[A-Za-z0-9_-]{22}$/, 256)
      if (!uri) return null
    }
    return { type: d.type, tx_id: d.tx_id, qr_matrix: matrix, qr_uri: uri,
      sender_fp_short: d.sender_fp_short, expires_in_s: d.expires_in_s }
  }
  if (d.type === "candidate") {
    var short = shortFingerprint(d.peer_fp)
    var name = display(d.name, 120)
    if (!installId(d.receiver_id) || !name || !short || d.peer_fp_short !== short || !socketAddress(d.address)) return null
    return { type: d.type, tx_id: d.tx_id, receiver_id: d.receiver_id, name: name,
      peer_fp: d.peer_fp, peer_fp_short: short, address: d.address }
  }
  if (d.type === "terminal" && ["paired", "cancelled", "expired", "disconnected", "id_pin_conflict", "error"].indexOf(d.status) !== -1)
    return { type: d.type, tx_id: d.tx_id, status: d.status }
  return null
}

// SplitParser delivers decoded chunks without retaining an incomplete line.
// Keep only a bounded partial line; a dropped line stays dropped until LF.
function frameChunk(frame, chunk, onLine) {
  var start = 0
  while (start < chunk.length) {
    var newline = chunk.indexOf("\n", start)
    var end = newline === -1 ? chunk.length : newline
    if (!frame.skipping) {
      var remaining = MAX_LINE_BYTES - frame.bytes
      var part = end - start <= remaining ? chunk.slice(start, end) : null
      var size = part === null ? remaining + 1 : safety().utf8Length(part)
      if (size > remaining) {
        frame.text = ""
        frame.bytes = 0
        frame.skipping = true
      } else {
        frame.text += part
        frame.bytes += size
      }
    }
    if (newline === -1) return
    var line = frame.skipping ? null : frame.text
    frame.text = ""
    frame.bytes = 0
    frame.skipping = false
    if (line !== null && onLine(line) === false) return
    start = newline + 1
  }
}

function classifyStopEvidence(result) {
  if (result.exitCode !== 0 || result.timedOut || result.overflow) return "unconfirmed"
  var lines = result.stdout.trim().split("\n")
  var code = lines.find(function(line) { return /^ExecMainCode=[123]$/.test(line) })
  var status = lines.find(function(line) { return /^ExecMainStatus=[0-9]+$/.test(line) })
  if (!code || !status) return "unconfirmed"
  if (Number(status.slice("ExecMainStatus=".length)) > 0) return "crashed"
  return code === "ExecMainCode=1" && lines.indexOf("Result=success") !== -1 ? "stopped" : "unconfirmed"
}

function protocolCompatible(hello) {
  return hello.proto >= MIN_PROTO && hello.proto <= MAX_PROTO
}

function compatible(hello) {
  return protocolCompatible(hello) && hello.features.indexOf("usb") !== -1
    && hello.features.indexOf("wifi") === -1
}

function supportsWifiMtls(hello) {
  return !!hello && hello.proto === 2 && Array.isArray(hello.features)
    && hello.features.indexOf("wifi-mtls") !== -1 && hello.features.indexOf("wifi") === -1
}

function classifyCapabilities(result) {
  if (result.failedToStart || result.timedOut) return { phase: "missing", hello: null }
  var hello = result.exitCode === 0 && !result.overflow ? sanitizeHello(readJson(result.stdout, MAX_LINE_BYTES)) : null
  return { phase: !hello ? "broken" : compatible(hello) ? "ok" : "incompatible", hello: hello }
}

function discoveryKey(row) {
  if (row.transport === "wifi" && row.key === "wifi:" + row.install_id) return installId(row.install_id)
  return selectionKey(row.transport, row.key)
}

function sanitizeRow(row) {
  if (!object(row)) return null
  var key = discoveryKey(row)
  var id = installId(row.install_id)
  // Never silently downgrade an advertised but invalid identity to an unverified one.
  if (!key || (row.install_id != null && !id)) return null
  var wifi = null
  var usb = null
  if (row.transport === "wifi") {
    if (row.encrypted !== true || !id || key !== id || !object(row.wifi)) return null
    var address = row.wifi.address
    var port = numeric(row.wifi.port, 1, 65535, true)
    if ((address != null && !ipLiteral(address) && !(row.paired === true && dnsHost(address)))
        || (row.wifi.port != null && !port)) return null
    wifi = { address: address || null, port: port, addresses: Array.isArray(row.wifi.addresses)
      ? row.wifi.addresses.slice(0, 16).filter(ipLiteral) : [] }
  } else {
    var udid = object(row.usb) ? usbId(row.usb.udid) : null
    if (!udid || key !== "udid:" + udid) return null
    usb = { udid: udid, paired_name: row.usb.paired_name === true }
  }
  return { transport: row.transport, key: key, name: display(row.name, 120), install_id: id,
    protocol_version: u32(row.protocol_version), wifi: wifi, usb: usb, known: row.known === true,
    encrypted: !!wifi && row.encrypted === true, paired: row.paired === true }
}

function parseList(raw) {
  var doc = readJson(raw, MAX_LIST_BYTES)
  if (!doc || doc.schema !== 1 || !Array.isArray(doc.receivers) || !object(doc.errors)) return null
  // Drop malformed rows, but never let one hide an ambiguous identity. Also
  // look for duplicates beyond the display cap before retaining any row.
  var counts = Object.create(null)
  doc.receivers.forEach(function(row) {
    var key = object(row) ? discoveryKey(row) : null
    if (key) {
      var identity = row.transport + "/" + key
      counts[identity] = (counts[identity] || 0) + 1
    }
  })
  var usb = []
  var wifi = []
  for (var i = 0; i < doc.receivers.length && usb.length < MAX_RECEIVERS; i++) {
    var row = sanitizeRow(doc.receivers[i])
    if (row) {
      row.ambiguous = counts[row.transport + "/" + row.key] > 1
      if (row.transport === "usb") usb.push(row)
      else if (wifi.length < MAX_RECEIVERS) wifi.push(row)
    }
  }
  return { schema: 1, receivers: usb.concat(wifi).slice(0, MAX_RECEIVERS),
    errors: { wifi: display(doc.errors.wifi, 200), usb: display(doc.errors.usb, 200) } }
}

// pair --list also contains pins and old routes. Retain only what the
// management UI needs, including receivers that aren't advertising today.
function parsePairedList(raw) {
  var doc = readJson(raw, MAX_LIST_BYTES)
  if (!doc || doc.schema !== 1 || !Array.isArray(doc.receivers)) return null
  return doc.receivers.slice(0, MAX_RECEIVERS).filter(function(r) { return object(r) && installId(r.id) })
    .map(function(r) { return { id: r.id, name: display(r.name, 120) || r.id,
      manual_host: display(r.manual_host, 255) || "" } })
}

function parseRecover(raw, exitCode) {
  if (exitCode === 10) return { status: "external" }
  var doc = exitCode === 0 ? readJson(raw, MAX_LIST_BYTES) : null
  if (!doc || doc.schema !== 1) return { status: "error" }
  var report = { status: "ok" }
  var keys = ["removed", "forgotten", "skipped"]
  for (var i = 0; i < keys.length; i++) {
    var key = keys[i]
    if (!Array.isArray(doc[key]) || !doc[key].every(function(name) { return !!display(name, 120) }))
      return { status: "error" }
    report[key] = doc[key].slice(0, MAX_RECEIVERS).map(function(name) { return display(name, 120) })
  }
  return report
}

function matches(a, b) {
  return !!a && !!b && a.transport === b.transport && a.key === b.key
}

function resolveSelection(selection, receivers) {
  if (!object(selection) || !selectionKey(selection.transport, selection.key) || !Array.isArray(receivers)) return null
  var found = null
  for (var i = 0; i < receivers.length; i++) {
    if (!matches(selection, receivers[i])) continue
    if (found || receivers[i].ambiguous) return null
    found = receivers[i]
  }
  return found
}

function isSameDevice(row, receivers) {
  return !!row && !!installId(row.install_id) && Array.isArray(receivers) && receivers.filter(function(peer) {
    return peer && peer.install_id === row.install_id
  }).length > 1
}

function normalizeReceiverSettings(raw) {
  raw = object(raw) ? raw : {}
  return { position: ["left", "right", "above", "below"].indexOf(raw.position) !== -1 ? raw.position : "auto",
    scale: [1, 2, "1", "2"].indexOf(raw.scale) !== -1 ? Number(raw.scale) : "auto",
    encoder: ["nvenc", "x264"].indexOf(raw.encoder) !== -1 ? raw.encoder : "auto",
    fps: [15, 24, 30, 45, 60, "15", "24", "30", "45", "60"].indexOf(raw.fps) !== -1 ? Number(raw.fps) : 30,
    bitrate: [8000000, 12000000, 18000000, "8000000", "12000000", "18000000"].indexOf(raw.bitrate) !== -1
      ? Number(raw.bitrate) : "auto",
    showCursor: raw.showCursor !== false, lastUsedMs: counter(raw.lastUsedMs) || 0 }
}

function normalizeSelection(raw) {
  return object(raw) && selectionKey(raw.transport, raw.key)
    ? { transport: raw.transport, key: raw.key, name: display(raw.name, 120) } : null
}

function normalizeSettings(raw) {
  raw = object(raw) ? raw : {}
  var selection = normalizeSelection(raw.selection)
  var entries = []
  var seen = Object.create(null)
  var saved = Array.isArray(raw.receiverSettings) ? raw.receiverSettings : []
  for (var i = 0; i < saved.length; i++) {
    var entry = saved[i]
    if (!object(entry) || !selectionKey(entry.transport, entry.key)) continue
    var id = entry.transport + "/" + entry.key
    var value = Object.assign({ transport: entry.transport, key: entry.key }, normalizeReceiverSettings(entry))
    if (seen[id] === undefined) {
      seen[id] = entries.length
      entries.push(value)
    } else if (entries[seen[id]].lastUsedMs < value.lastUsedMs) entries[seen[id]] = value
  }
  entries.sort(function(a, b) {
    return Number(matches(b, selection)) - Number(matches(a, selection)) || b.lastUsedMs - a.lastUsedMs
  })
  return { backendPath: typeof raw.backendPath === "string" && raw.backendPath !== "" ? raw.backendPath : "",
    selection: selection, receiverSettings: entries.slice(0, MAX_SAVED_RECEIVERS) }
}

function ownCopy(dest, src) {
  if (object(src)) Object.keys(src).forEach(function(key) {
    Object.defineProperty(dest, key, { value: src[key], writable: true, enumerable: true, configurable: true })
  })
  return dest
}

function mergeInlineEntry(existingEntry, patch) {
  var complete = ownCopy(ownCopy({}, existingEntry), patch)
  return ownCopy(complete, normalizeSettings(complete))
}

function findReceiverSettings(settings, transport, key) {
  return savedReceiverSettings(settings, transport, key) || normalizeReceiverSettings({})
}

function savedReceiverSettings(settings, transport, key) {
  var entries = settings.receiverSettings || []
  for (var i = 0; i < entries.length; i++) {
    var entry = entries[i]
    if (entry.transport === transport && entry.key === key) return entry
  }
  return null
}

function upsertReceiverSettings(settings, transport, key, patch) {
  if (!selectionKey(transport, key)) return settings
  var identity = { transport: transport, key: key }
  var entry = Object.assign({}, findReceiverSettings(settings, transport, key))
  SETTINGS.forEach(function(field) {
    if (object(patch) && Object.prototype.hasOwnProperty.call(patch, field)) entry[field] = patch[field]
  })
  var entries = (settings.receiverSettings || []).filter(function(saved) { return !matches(saved, identity) })
  entries.unshift(Object.assign(identity, normalizeReceiverSettings(entry)))
  return mergeInlineEntry(settings, { receiverSettings: entries })
}

function buildLaunchArgv(input) {
  var text = safety()
  if (!object(input) || (input.backend !== DEFAULT_BACKEND && !text.validateBackendPath(input.backend))
      || !text.validateBackendPath(input.sockPath) || text.utf8Length(input.sockPath) > 107) return null
  var row = sanitizeRow(input.row)
  if (!row || input.row.ambiguous) return null
  if (row.transport === "wifi" && (input.wifiMtlsSupported !== true || !row.paired || !row.encrypted || !row.install_id)) return null
  var saved = object(input.receiverSettings) ? input.receiverSettings : {}
  var prefs = normalizeReceiverSettings(saved)
  // The builder accepts only settings from the UI vocabulary, even when used outside the Controller.
  var valid = SETTINGS.every(function(key) {
    return saved[key] === undefined || saved[key] === prefs[key] || String(prefs[key]) === saved[key]
  })
  if (!valid) return null
  var argv = ["systemd-run", "--user", "--unit=" + UNIT_NAME, "--collect",
    "-p", "BindsTo=graphical-session.target", "-p", "After=graphical-session.target", "-p", "TimeoutStopSec=10",
    "--", input.backend, "--control-socket=" + input.sockPath]
  if (row.transport === "usb") {
    argv.push("--usb-only", "--transport=usb", "--usb-udid=" + row.usb.udid)
    if (row.install_id) argv.push("--expect-id=" + row.install_id)
  } else {
    argv.push("--wifi-mtls", "--transport=wifi", "--paired-id=" + row.install_id)
  }
  if (prefs.position !== "auto") argv.push("--position=" + prefs.position)
  if (prefs.scale !== "auto") argv.push("--scale=" + prefs.scale)
  argv.push("--encoder=" + prefs.encoder, "--fps=" + prefs.fps)
  if (prefs.bitrate !== "auto") argv.push("--bitrate=" + prefs.bitrate)
  if (!prefs.showCursor) argv.push("--hidden-cursor")
  return argv
}

function shouldNotifyReason(reason) {
  return WIFI_END_REASONS.indexOf(reason) !== -1
    || ["lease_expired", "receiver_withdrawn", "receiver_refused", "identity_mismatch", "error", "crashed"].indexOf(reason) !== -1
}

function noticeForEnded(reason, detail) {
  if (ENDED_REASONS.indexOf(reason) === -1 && ["crashed", "shell_was_away", "stop_unconfirmed"].indexOf(reason) === -1) return null
  var fields = object(detail) ? detail : { error: detail }
  var name = display(fields.name, 120)
  var error = display(fields.error, 200)
  var removed = fields.removed === true
  var urgent = WIFI_END_REASONS.indexOf(reason) !== -1 || ["receiver_refused", "identity_mismatch", "error", "crashed"].indexOf(reason) !== -1
  return { reason: reason, tone: urgent ? "urgent" : "dim",
    titleKey: "end." + (reason === "crashed" && removed ? "crash_removed" : reason) + ".title",
    bodyKey: "end." + reason + ".body", name: name, detail: error,
    actions: reason === "identity_mismatch" ? ["rescan", "openLogs"]
      : reason === "error" ? ["recover", "reconnect", "openLogs"]
      : reason === "stopped" ? [] : reason === "shell_was_away" ? ["reconnect"] : ["reconnect", "openLogs"] }
}

function deriveView(input) {
  var phase = input.phase
  var session = input.session
  var scan = input.scan
  var notice = input.notice
  var key = phase === "attached" ? (session ? session.state : "connecting") : phase
  var unavailable = ["missing", "broken", "incompatible", "external"].indexOf(phase) !== -1
  var connecting = ["resolving", "launching", "attaching", "starting", "connecting"].indexOf(key) !== -1
  var busy = connecting || ["probing", "checking", "recovering", "stopping"].indexOf(key) !== -1
  var live = ["streaming", "sleeping", "retrying", "stopping", "unresponsive"].indexOf(key) !== -1 || connecting
  var notFound = notice && notice.reason === "not_found"
  var selected = !!input.selection && !notFound
  var wifiEnabled = !unavailable && input.wifiAllowed !== false && !!input.backend
    && input.backend.phase === "ok" && supportsWifiMtls(input.backend.hello)
  if (selected && input.selection.transport === "wifi") {
    var row = scan && resolveSelection(input.selection, scan.receivers)
    selected = wifiEnabled && !!row && row.paired === true && row.encrypted === true
  }
  var security = phase === "attached" && session && session.state === "streaming" && session.receiver
    ? sanitizeSecurity(session.receiver) : null
  if (security && security.mode === "tls13-mtls" && input.expectedId
      && session.receiver.install_id !== input.expectedId) security = null
  var word = connecting ? "connecting" : key
  if (phase === "idle" && notFound) word = "not_found"
  else if (phase === "idle" && input.scanning) word = "scanning"
  var tone = key === "streaming" ? "accent" : ["broken", "incompatible", "unresponsive"].indexOf(key) !== -1
    ? "urgent" : key === "ended" && notice ? notice.tone : "dim"
  var glyph = { streaming: "󰍺", sleeping: "󰤄", retrying: "󰑐", ended: "󰅙",
    unresponsive: "󰀦", incompatible: "󰀦", missing: "󰀦", broken: "󰀦", external: "󰌾" }[key] || "󰍹"
  var verified = !!(security && security.mode === "tls13-mtls") || !!(session && session.receiver
    && session.receiver.install_id && input.expectedId && session.receiver.install_id === input.expectedId)
  var stats = input.stats
  var delivered = stats && stats.phone ? stats.phone.fps : null
  return { glyph: glyph, label: connecting || busy ? "…" : key === "stale" ? "!"
    : key === "retrying" && session && session.attempt != null ? String(session.attempt) : "",
    wifiMtlsEnabled: wifiEnabled, liveSecurityMode: security ? security.mode : null,
    livePeerFpShort: security && security.mode === "tls13-mtls" ? security.peer_fp_short : null,
    wordKey: "state." + word, tone: tone, heroTone: connecting ? "accent" : tone,
    progress: busy || key === "retrying", scanDot: !!input.scanning && !live,
    toggleChecked: live && phase !== "unresponsive", toggleBusy: busy, toggleEnabled: !unavailable && !busy && phase !== "stale"
      && phase !== "unresponsive" && (live || ((phase === "idle" || phase === "ended") && selected)),
    showList: !unavailable && !!(scan || input.scanning || !busy || live),
    collapseList: live && !connecting, showSettings: !unavailable && !!input.selection,
    showSession: live && phase !== "unresponsive", verified: verified, identityGlyph: verified ? "" : "󰋗",
    fps: delivered != null ? delivered : stats ? stats.fps : null,
    fpsWordKey: delivered != null ? "session.fps_delivered" : "session.fps_capture" }
}

function buildStatusJson(input) {
  var wireState = input.phase === "attached" || input.phase === "stopping" ? input.session
    : input.phase === "ended" ? input.terminalState : null
  var doc = wireState ? Object.assign({}, wireState) : {
    type: "state", state: input.phase, receiver: null, output: null
  }
  if (input.phase === "ended" && !wireState && input.notice) doc.reason = input.notice.reason
  doc.phase = input.phase
  doc.stats = input.stats || null
  doc.notice = input.notice || null
  doc.selection = input.selection || null
  doc.backend = input.backend || null
  doc.scanning = !!input.scanning
  doc.scan = input.scan ? { atMs: input.scan.atMs, count: input.scan.receivers.length, errors: input.scan.errors } : null
  return JSON.stringify(doc)
}

if (typeof module !== "undefined" && module.exports)
  module.exports = { PLUGIN_ID, UNIT_NAME, DEFAULT_BACKEND, MIN_PROTO, MAX_PROTO, MAX_LINE_BYTES, MAX_LIST_BYTES,
    MAX_RECEIVERS, MAX_SAVED_RECEIVERS, SCAN_STALE_MS, sanitizeHello, sanitizeState, sanitizeStats, sanitizeBye,
    parseLine, protocolCompatible, compatible, supportsWifiMtls, classifyCapabilities, parseList, parseRecover, resolveSelection, isSameDevice,
    parsePairingEvent, parsePairedList, ipLiteral, socketAddress,
    buildLaunchArgv, normalizeSelection, normalizeSettings, mergeInlineEntry, findReceiverSettings, savedReceiverSettings,
    upsertReceiverSettings, deriveView, buildStatusJson, shouldNotifyReason, noticeForEnded, frameChunk, classifyStopEvidence }
