pragma ComponentBehavior: Bound
import QtQuick
import Quickshell
import Quickshell.Io
import "lib" as Lib
import "lib/Model.js" as Model
import "lib/TextSafety.js" as TextSafety

Item {
  id: root

  property var shell: null
  property string language: "en"
  property string systemBinDir: "/usr/bin"
  property string runtimeDirOverride: ""
  readonly property string runtimeDir: runtimeDirOverride || Quickshell.env("XDG_RUNTIME_DIR") || ""
  readonly property string socketPath: runtimeDir ? runtimeDir + "/sidecarchy/control.sock" : ""
  readonly property string unitName: Model.UNIT_NAME

  property string phase: "probing"
  property var backend: null
  property var inlineEntry: ({})
  readonly property var settings: Model.normalizeSettings(inlineEntry)
  readonly property var selection: settings.selection
  readonly property string backendCommand: settings.backendPath || Model.DEFAULT_BACKEND
  property var session: null
  property var terminalState: null
  property var stats: null
  property var scan: null
  property bool scanning: false
  property var notice: null
  property string expectedId: ""
  property bool liveWifiSupported: false
  readonly property bool wifiAvailable: probedBackend === backendCommand && !!backend && backend.phase === "ok"
    && Model.supportsWifiMtls(backend.hello) && phase !== "incompatible" && phase !== "external"
    && (!handshake || liveWifiSupported)
  property string pairingState: "idle"
  property string pairingTxId: ""
  property var pairingQrMatrix: []
  property string pairingSenderFpShort: ""
  property double pairingExpiresMs: 0
  property var pairingCandidate: null
  property string pairingError: ""
  readonly property bool pairingHasUri: pairingState === "qr" && pairingSecret.uri.length > 0
  readonly property bool pairingUriCopied: pairingState === "qr" && pairingSecret.copied
  property var pairedReceivers: []
  property double sessionStartedMs: 0
  readonly property var view: Model.deriveView(snapshot())
  readonly property string installCommand: "cd ~/.config/omarchy/plugins/dev.shuv.sidecarchy/packaging/arch && makepkg -Csic"
  readonly property string upgradeCommand: "omarchy plugin update dev.shuv.sidecarchy && cd ~/.config/omarchy/plugins/dev.shuv.sidecarchy/packaging/arch && makepkg -Csic"

  // The controller is the sole writer; widgets can adopt, but do not persist.
  property bool initialized: false
  property bool completed: false
  property int lifecycle: 0
  property bool disposing: false
  property var pendingSelection: null
  property var pendingUnitCheck: null
  property var launchedRow: null
  property string managedBackend: ""
  property string probedBackend: ""
  property var rejectedUnit: null
  property bool hadHello: false
  property bool handshake: false
  property int sessionPid: 0
  property int socketGeneration: 0
  property Socket currentPeer: null
  property var liveUnit: null
  property int failures: 0
  property double lastStatsMs: 0
  property double lastWireMs: 0
  property double statusProbeSentMs: 0
  property bool statsStatusProbed: false
  property bool scanQueued: false
  property bool resolveQueued: false
  property bool scanOnProbe: false
  property bool stoppingViaUnit: false
  property bool confirmingStop: false
  property bool hasControllerMarker: false
  property bool markerLoaded: false
  property bool markerReadFailed: false
  property var pendingMarkerUpdate: null
  property var startupMarker: null

  function sysBin(name) {
    return systemBinDir ? systemBinDir + "/" + name : name
  }

  function toggleSession() {
    return sessionExists() ? requestDisconnect() : requestConnect()
  }

  function snapshot() {
    return { phase: phase, session: session, stats: stats, scan: scan, scanning: scanning,
      notice: notice, selection: selection, backend: backend, wifiAllowed: wifiAvailable,
      expectedId: expectedId, terminalState: terminalState }
  }

  function entryFromShell() {
    var layout = shell && shell.barConfig ? shell.barConfig.layout : null
    if (!layout) return null
    var sections = Object.keys(layout)
    for (let s = 0; s < sections.length; s++) {
      const items = layout[sections[s]]
      if (!Array.isArray(items)) continue
      for (let i = 0; i < items.length; i++) {
        if (items[i] && items[i].id === Model.PLUGIN_ID) return items[i]
      }
    }
    return null
  }

  function initialize() {
    if (!completed || !shell || initialized) return
    initialized = true
    var entry = entryFromShell()
    if (entry) adoptSettings(entry)
    probe(true)
  }
  onShellChanged: initialize()
  Component.onCompleted: {
    completed = true
    initialize()
  }
  Component.onDestruction: {
    disposing = true
    rejectionDeadline.stop()
    cancelPairing()
    uriClipboardTimeout.stop()
    if (uriClipboard.running) uriClipboard.signal(15)
    uriClipboard.stdinEnabled = false
    // Do not send stop: destroying the Socket relinquishes the backend Lease.
  }

  function adoptSettings(value) {
    if (!value || typeof value !== "object" || Array.isArray(value)) return
    // This is a complete shell entry, not a local patch. Absence is deletion.
    var next = Model.mergeInlineEntry({}, value)
    if (JSON.stringify(next) !== JSON.stringify(inlineEntry)) inlineEntry = next
  }

  function persist(next) {
    if (JSON.stringify(next) === JSON.stringify(inlineEntry)) return
    inlineEntry = next
    if (shell && typeof shell.updateEntryInline === "function")
      shell.updateEntryInline(Model.PLUGIN_ID, next)
  }

  function selectReceiver(row) {
    var selected = scan ? Model.resolveSelection(row, scan.receivers) : null
    if (!selected || (selected.transport === "wifi" && (!wifiAvailable || !selected.paired))) return false
    var next = Model.mergeInlineEntry(inlineEntry, { selection: Model.normalizeSelection(selected) })
    if (selection && selection.transport === "wifi" && selected.transport === "usb"
        && selected.install_id === selection.key
        && !Model.savedReceiverSettings(settings, "usb", selected.key)) {
      const saved = Model.savedReceiverSettings(settings, "wifi", selection.key)
      if (saved) next = Model.upsertReceiverSettings(next, "usb", selected.key, saved)
    }
    persist(next)
    if (notice && notice.reason === "not_found") notice = null
    return true
  }

  function saveReceiverSettings(transport, key, patch) {
    // lastUsedMs is owned by the controller and only set once attached.
    if (!patch || typeof patch !== "object") return
    var edited = {}
    var fields = ["position", "scale", "encoder", "fps", "bitrate", "showCursor"]
    fields.forEach(function(field) {
      if (Object.prototype.hasOwnProperty.call(patch, field)) edited[field] = patch[field]
    })
    persist(Model.upsertReceiverSettings(inlineEntry, transport, key, edited))
  }

  function panelOpened() {
    if (!initialized) return
    scanOnProbe = !scan || Date.now() - scan.atMs > Model.SCAN_STALE_MS
    if (!probe(false) && !caps.busy) maybePanelScan()
  }

  function recheck() {
    if (!initialized) return
    if (phase === "unresponsive") {
      if (probe(false)) checkUnit(function(status) {
        if (phase !== "unresponsive") return
        if (status === "active") startAttach()
        else if (status === "inactive") unitGone()
      })
    } else probe(false)
  }

  function sessionExists() {
    return ["launching", "attaching", "attached", "unresponsive", "stopping"].indexOf(phase) !== -1
  }

  function transitionBusy() {
    return ["probing", "checking", "recovering", "resolving", "launching", "attaching", "stopping"].indexOf(phase) !== -1
  }

  function condition(reason, tone, actions, detail, command) {
    return { reason: reason, tone: tone, titleKey: "notice." + reason + ".title",
      bodyKey: "notice." + reason + ".body", actions: actions,
      detail: detail || null, command: command || null }
  }

  function reportBackendProblem(problem) {
    phase = problem
    var cmd = problem === "missing" ? installCommand : problem === "incompatible" ? upgradeCommand : ""
    notice = condition(problem, problem === "missing" ? "dim" : "urgent",
      cmd ? ["recheck", "copyCommand", "openLogs"] : ["recheck", "openLogs"], null, cmd)
    scanOnProbe = false
  }

  function reportRejectedUnit() {
    phase = "incompatible"
    notice = condition("legacy_session", "urgent", ["recheck", "openLogs"])
    scanOnProbe = false
  }

  function unavailableSelection(wanted) {
    var unavailable = condition("not_found", "dim", ["rescan"], wanted.name || translate("receiver.generic"))
    if (wanted.transport !== "usb" && !wifiAvailable) {
      unavailable.titleKey = "notice.wifi_disabled.title"
      unavailable.bodyKey = "notice.wifi_disabled.body"
    }
    return unavailable
  }

  function probe(initial) {
    if (caps.busy || (!initial && transitionBusy())) return false
    var live = sessionExists()
    var previousEnd = phase === "ended" ? notice : null
    // Live file upgrades must not make Disconnect disappear or drop the Lease.
    var token = live ? lifecycle : ++lifecycle
    if (!live) phase = "probing"
    var command = backendCommand
    var handle = function(result) {
      if (token !== lifecycle) return
      var classification = Model.classifyCapabilities(result)
      backend = classification
      probedBackend = command
      if (live) {
        maybePanelScan()
        return
      }
      if (classification.phase !== "ok") {
        reportBackendProblem(classification.phase)
        return
      }
      phase = "checking"
      var continueCheck = function() {
        if (token !== lifecycle || disposing) return
        checkUnit(function(status) {
          managedBackend = command
          if (status === "active") {
            startAttach()
          } else if (status === "inactive") {
            clearRejectedUnit(command)
            autoRecover("startup", previousEnd)
          } else unitUnavailable()
        })
      }
      if (!markerLoaded && runtimeDir && TextSafety.validateBackendPath(runtimeDir)) {
        readStartupMarker(command, continueCheck)
      } else {
        continueCheck()
      }
    }
    if (command !== Model.DEFAULT_BACKEND && !TextSafety.validateBackendPath(command)) {
      handle({ exitCode: -1 })
      notice = condition("invalid_backend_path", "urgent", ["recheck", "openLogs"])
    } else caps.run([command, "--capabilities", "--json"], 5000, Model.MAX_LINE_BYTES, handle)
    return true
  }

  function readStartupMarker(command, next) {
    if (markerReader.busy) {
      next()
      return
    }
    markerLoaded = true
    markerReader.run([command, "marker", "read", "--runtime-dir=" + runtimeDir], 2000, 4096, function(result) {
      if (disposing) return
      // Only exit 14 identifies invalid contents. Older helpers also use 1 for I/O errors.
      const invalid = result.exitCode === 14 || result.overflow
      if (result.timedOut || (result.exitCode !== 0 && !invalid)) {
        markerReadFailed = true
        console.warn("Sidecarchy could not read its controller marker, using memory only")
        next()
        return
      }
      const raw = result.stdout.trim()
      const stored = invalid ? null : Model.readJson(raw, 2048)
      hasControllerMarker = raw.length > 0 || invalid
      if (stored && stored.schema === 1) {
        const rejected = stored.rejected
        if (rejected && Model.numeric(rejected.pid, 1, 999999999, true) && Model.counter(rejected.startUsec))
          rejectedUnit = { pid: rejected.pid, startUsec: rejected.startUsec }
        if (Model.u32(stored.pid) && Model.numeric(stored.startedMs, 1, Date.now(), true)) {
          startupMarker = { schema: 1, pid: stored.pid, startedMs: stored.startedMs,
            expectedId: Model.installId(stored.expectedId) || "" }
          if (rejected !== undefined && !rejectedUnit) writeControllerMarker(command, startupMarker)
        }
      }
      if (hasControllerMarker && !startupMarker && !rejectedUnit) clearControllerMarker(command)
      next()
    })
  }

  function checkUnit(callback) {
    pendingUnitCheck = { token: lifecycle, callback: callback }
    runPendingUnitCheck()
  }

  function runPendingUnitCheck() {
    if (unit.busy || !pendingUnitCheck || disposing) return
    var request = pendingUnitCheck
    pendingUnitCheck = null
    if (request.token !== lifecycle) return
    unit.run([sysBin("systemctl"), "--user", "is-active", unitName], 2000, 4096, function(result) {
      try {
        if (request.token !== lifecycle) return
        const text = result.stdout.trim()
        if ((result.exitCode === 0 || result.exitCode === 3)
            && ["active", "reloading", "activating", "deactivating", "refreshing"].indexOf(text) !== -1)
          request.callback("active")
        else if ((result.exitCode === 3 || result.exitCode === 4)
                 && ["inactive", "failed", "unknown"].indexOf(text) !== -1)
          request.callback("inactive")
        else request.callback("unknown")
      } finally {
        runPendingUnitCheck()
      }
    })
  }

  function unitUnavailable() {
    phase = "broken"
    notice = condition("unit_check_failed", "urgent", ["recheck", "openLogs"])
    scanOnProbe = false
  }

  function maybePanelScan() {
    if (!scanOnProbe || phase === "probing" || phase === "checking" || phase === "recovering") return
    scanOnProbe = false
    if (!scan || Date.now() - scan.atMs > Model.SCAN_STALE_MS) requestScan()
  }

  function requestScan() {
    if (caps.busy || !backend || backend.phase !== "ok" || phase === "external" || phase === "incompatible"
        || probedBackend !== backendCommand) return
    if (listing.busy || scanning) {
      scanQueued = true
      return
    }
    startScan(false)
  }

  function startScan(forConnect) {
    var command = forConnect ? managedBackend : backendCommand
    if (caps.busy || !backend || backend.phase !== "ok" || probedBackend !== command || phase === "incompatible") {
      if (forConnect) resolveAndLaunch(null)
      return
    }
    if (command !== Model.DEFAULT_BACKEND && !TextSafety.validateBackendPath(command)) return
    scanning = true
    const wifi = wifiAvailable
    if (wifi) refreshPairedReceivers()
    listing.run([command, "--list", "--json", wifi ? "--wifi-mtls" : "--usb-only"], 8000, Model.MAX_LIST_BYTES, function(result) {
      var parsed = result.exitCode === 0 && !result.overflow && !result.timedOut ? Model.parseList(result.stdout) : null
      if (parsed) {
        if (!wifi || !wifiAvailable) {
          parsed.receivers = parsed.receivers.filter(function(row) { return row.transport === "usb" })
          parsed.errors.wifi = null
        }
        parsed.atMs = Date.now()
        scan = parsed
        if (!selection && parsed.receivers.length && parsed.receivers[0].transport === "usb" && !forConnect)
          selectReceiver(parsed.receivers[0])
        if (notice && (notice.reason === "scan_failed" || (notice.reason === "not_found"
            && Model.resolveSelection(selection, parsed.receivers)))) notice = null
      }
      scanning = false
      if (forConnect) {
        scanQueued = false
        resolveAndLaunch(parsed)
      } else if (resolveQueued) {
        resolveQueued = false
        scanQueued = false
        startScan(true)
      } else if (scanQueued) {
        scanQueued = false
        startScan(false)
      } else if (!parsed && (phase === "idle" || phase === "ended")
          && (!notice || notice.titleKey !== "notice.wifi_disabled.title")) {
        notice = condition("scan_failed", "dim", ["rescan", "openLogs"])
      }
    })
  }

  function requestConnect() {
    if (["missing", "broken", "incompatible", "external", "unresponsive"].indexOf(phase) !== -1) return phase
    if (phase !== "idle" && phase !== "ended") return "busy"
    // An older explicit systemctl stop may still be returning after bye.
    if (caps.busy || stopper.busy || stopEvidence.busy) return "busy"
    if (backend && backend.phase !== "ok") {
      reportBackendProblem(backend.phase)
      return phase
    }
    if (!selection) return "no-selection"
    if (backendCommand !== Model.DEFAULT_BACKEND && !TextSafety.validateBackendPath(backendCommand)) {
      notice = condition("invalid_backend_path", "urgent", ["recheck", "openLogs"])
      phase = "broken"
      return "broken"
    }
    if (probedBackend !== backendCommand) {
      probe(false)
      return "busy"
    }
    if (!socketPath || !TextSafety.validateBackendPath(socketPath) || TextSafety.utf8Length(socketPath) > 107) {
      notice = condition("invalid_runtime", "urgent", ["openLogs"])
      phase = "broken"
      return "broken"
    }
    ++lifecycle
    pendingSelection = selection
    terminalState = null
    managedBackend = backendCommand
    phase = "resolving"
    notice = null
    checkUnit(function(status) {
      if (status === "active") startAttach()
      else if (status === "inactive") runRecover("connect")
      else unitUnavailable()
    })
    return "ok"
  }

  function resolveAndLaunch(parsed) {
    if (phase !== "resolving") return
    var wanted = pendingSelection
    pendingSelection = null
    // Selecting another row while discovery is running cannot launch the older selection.
    if (!selection || selection.transport !== wanted.transport || selection.key !== wanted.key) {
      phase = "idle"
      return
    }
    var row = parsed ? Model.resolveSelection(wanted, parsed.receivers) : null
    if (!row) {
      phase = "idle"
      notice = parsed || wanted.transport !== "usb" ? unavailableSelection(wanted)
        : condition("scan_failed", "dim", ["rescan", "openLogs"])
      return
    }
    var argv = Model.buildLaunchArgv({ backend: managedBackend, sockPath: socketPath, row: row, wifiMtlsSupported: wifiAvailable,
      receiverSettings: Model.findReceiverSettings(settings, row.transport, row.key) })
    if (!argv) {
      phase = "idle"
      notice = condition("launch_failed", "urgent", ["recheck", "openLogs"])
      return
    }
    argv[0] = sysBin(argv[0])
    launchedRow = row
    expectedId = row.install_id || ""
    phase = "launching"
    launcher.run(argv, 8000, 4096, function(result) {
      if (phase !== "launching") return
      if (result.exitCode === 10) external()
      else if (result.exitCode === 0 && !result.timedOut && !result.overflow) startAttach()
      else checkUnit(function(status) {
        if (status === "active") startAttach()
        else if (status === "inactive") autoRecover("launch")
        else unitUnavailable()
      })
    })
  }

  function startAttach() {
    pendingSelection = null
    phase = "attaching"
    notice = null
    failures = 0
    dropSocket()
    nextAttempt.interval = 1
    nextAttempt.restart()
  }

  function dropSocket() {
    ++socketGeneration
    handshake = false
    liveUnit = null
    handshakeDeadline.stop()
    rejectionDeadline.stop()
    nextAttempt.stop()
    currentPeer = null
    socketLoader.active = false
  }

  function newSocket() {
    if (phase !== "attaching") return
    dropSocket()
    var generation = socketGeneration
    // Match the control peer to the managed unit, not just the socket path.
    // A terminal launch can take the backend lock during our fresh scan.
    unitIdentity.run([sysBin("systemctl"), "--user", "show", "--property=MainPID",
      "--property=ExecMainStartTimestampMonotonic", unitName], 2000, 4096, function(result) {
      if (!isGeneration(generation) || phase !== "attaching") return
      // A unit can exit between is-active and show. Confirm once without connecting.
      if (rejectedUnit && result.exitCode === 0 && !result.timedOut && !result.overflow
          && /^(MainPID|ExecMainStartTimestampMonotonic)=0$/m.test(result.stdout)) {
        checkUnit(function(status) {
          if (status === "inactive") {
            clearRejectedUnit(managedBackend)
            autoRecover("startup")
          } else unitUnavailable()
        })
        return
      }
      const pid = /^MainPID=([1-9][0-9]{0,8})$/m.exec(result.stdout)
      const start = /^ExecMainStartTimestampMonotonic=([1-9][0-9]*)$/m.exec(result.stdout)
      if (result.exitCode !== 0 || result.timedOut || result.overflow || !pid || !start || !Model.counter(Number(start[1]))) {
        if (rejectedUnit) unitUnavailable()
        else socketLost(generation)
        return
      }
      liveUnit = { pid: Number(pid[1]), startUsec: Number(start[1]) }
      // A connection alone renews the lease. Compare the process before loading the Socket.
      if (rejectedUnit && rejectedUnit.pid === liveUnit.pid && rejectedUnit.startUsec === liveUnit.startUsec) {
        reportRejectedUnit()
        return
      }
      clearRejectedUnit(managedBackend)
      maybePanelScan()
      Qt.callLater(function() {
        if (!root.isGeneration(generation) || root.phase !== "attaching") return
        handshakeDeadline.restart()
        socketLoader.active = true
      })
    })
  }

  function isGeneration(generation) {
    return !disposing && generation === socketGeneration
  }

  function socketLost(generation) {
    if (!isGeneration(generation) || (phase !== "attached" && phase !== "attaching"
        && phase !== "stopping" && phase !== "unresponsive")) return
    // Do not unload a Socket during its own C++ error/readyRead signal.
    Qt.callLater(function() {
      if (!root.isGeneration(generation) || !root.sessionExists()) return
      root.dropSocket()
      // The phase's unit watcher owns exit confirmation in these states.
      if (root.phase === "stopping" || root.phase === "unresponsive") return
      root.phase = "attaching"
      root.failures++
      root.checkAttachUnit()
    })
  }

  function checkAttachUnit() {
    checkUnit(function(status) {
      if (phase !== "attaching") return
      if (status === "inactive") unitGone()
      else if (failures >= 10) unresponsive()
      else {
        nextAttempt.interval = Math.min(2000, 250 * Math.pow(2, failures - 1))
        nextAttempt.restart()
      }
    })
  }

  function unresponsive() {
    phase = "unresponsive"
    notice = condition("unresponsive", "urgent", ["stopUnresponsive", "openLogs"])
  }

  function socketLine(generation, line) {
    if (!isGeneration(generation) || !sessionExists()) return
    var doc = Model.parseLine(line)
    if (!doc) return
    if (!handshake) {
      if (doc.type !== "hello") return
      if (doc.pid !== liveUnit.pid) {
        socketLost(generation)
        return
      }
      if (!Model.compatible(doc) || (launchedRow && launchedRow.transport === "wifi" && !Model.supportsWifiMtls(doc))) {
        rejectPeer()
        return
      }
      liveWifiSupported = wifiAvailable && Model.supportsWifiMtls(doc)
      handshake = true
      session = null // Each new socket must supply its own verified state.
      handshakeDeadline.stop()
      if (sessionPid !== doc.pid) {
        session = null
        stats = null
        if (!launchedRow) expectedId = ""
        sessionStartedMs = Date.now()
        if (startupMarker && startupMarker.pid === doc.pid) {
          sessionStartedMs = startupMarker.startedMs
          if (startupMarker.expectedId) expectedId = startupMarker.expectedId
        }
        sessionPid = doc.pid
      }
      // Keep unrelated recovery evidence until the first state confirms the transport.
      if (!startupMarker || startupMarker.pid === sessionPid) markAttached()
      hadHello = true
      terminalState = null
      failures = 0
      lastWireMs = Date.now()
      lastStatsMs = lastWireMs
      statusProbeSentMs = 0
      statsStatusProbed = false
      phase = "attached"
      notice = null
      if (launchedRow) {
        persist(Model.upsertReceiverSettings(inlineEntry, launchedRow.transport, launchedRow.key, { lastUsedMs: Date.now() }))
        launchedRow = null
      }
      return
    }
    if (doc.type === "state" || doc.type === "stats") {
      lastWireMs = Date.now()
      statusProbeSentMs = 0
    }
    if (doc.type === "state") {
      if (doc.receiver && doc.receiver.transport === "wifi" && !liveWifiSupported) {
        rejectPeer()
        return
      }
      if (startupMarker) markAttached()
      if (!expectsStats(session) && expectsStats(doc)) {
        // No stats were due before this state. Start its own full window.
        lastStatsMs = lastWireMs
        statsStatusProbed = false
      }
      session = doc
    } else if (doc.type === "stats") {
      stats = doc
      lastStatsMs = lastWireMs
      statsStatusProbed = false
    } else if (doc.type === "bye") {
      const name = session && session.receiver ? session.receiver.name : null
      const ended = Model.noticeForEnded(doc.reason, { name: name || (selection ? selection.name : null), error: doc.last_error })
      terminalState = session && session.state === "ended" && session.reason === doc.reason ? session : null
      // Mark this generation finished before the following peer-close callback.
      ++socketGeneration
      Qt.callLater(root.dropSocket)
      finishSession(ended, true, doc.reason !== "error")
    }
    if (phase === "unresponsive" && notice && notice.reason === "unresponsive"
        && (doc.type === "stats" || (doc.type === "state" && !expectsStats(session)))) {
      phase = "attached"
      notice = null
    }
  }

  function expectsStats(wire) {
    return !!wire && ["streaming", "sleeping", "retrying"].indexOf(wire.state) !== -1
  }

  function markAttached() {
    startupMarker = null
    writeControllerMarker(managedBackend || backendCommand, {
      schema: 1, pid: sessionPid, startedMs: sessionStartedMs, expectedId: expectedId
    })
  }

  function rejectPeer() {
    // Invalidate immediately, but unload outside readyRead.
    const generation = ++socketGeneration
    Qt.callLater(function() {
      if (!root.isGeneration(generation)) return
      root.rejectedUnit = root.liveUnit
      handshakeDeadline.stop()
      root.handshake = false
      root.resetSession(false)
      root.phase = "checking"
      const marker = Object.assign({ schema: 1 }, root.startupMarker, { rejected: root.rejectedUnit })
      // Bound the whole wait, including time queued behind a hello write.
      rejectionDeadline.restart()
      root.writeControllerMarker(root.managedBackend || root.backendCommand, marker, function() {
        if (root.isGeneration(generation)) root.releaseRejectedPeer()
      })
    })
  }

  function releaseRejectedPeer() {
    rejectionDeadline.stop()
    dropSocket()
    reportRejectedUnit()
  }

  function clearRejectedUnit(command) {
    if (!rejectedUnit) return
    // Preserve an unrelated session's evidence for normal startup recovery.
    const pid = rejectedUnit.pid
    rejectedUnit = null
    if (startupMarker && startupMarker.pid !== pid)
      writeControllerMarker(command || managedBackend || backendCommand, startupMarker)
    else clearControllerMarker(command)
  }

  function watchdogExpired(now) {
    return expectsStats(session) ? now - lastStatsMs >= 10000
      : statusProbeSentMs > 0 && now - statusProbeSentMs >= 5000
  }

  function pollWatchdog() {
    if (!handshake) return
    var now = Date.now()
    if (watchdogExpired(now)) {
      // Only idle polls yield to a pending explicit transition.
      if (!unit.busy) checkUnit(function(status) {
        if (phase !== "attached" || !watchdogExpired(Date.now())) return
        if (status === "inactive") unitGone()
        else unresponsive()
      })
    } else if (expectsStats(session)) {
      // A state reply proves the socket responds, but does not replace stats.
      if (!statsStatusProbed && now - lastStatsMs >= 5000 && sendSocket("status")) {
        statusProbeSentMs = now
        statsStatusProbed = true
      }
    } else if (!statusProbeSentMs && now - lastWireMs >= 5000 && sendSocket("status")) {
      statusProbeSentMs = now
    }
  }

  function sendSocket(type) {
    var socket = currentPeer
    if (!handshake || !socket || !socket.connected) return false
    socket.write(JSON.stringify({ type: type }) + "\n")
    socket.flush()
    return true
  }

  function requestDisconnect() {
    if (phase === "unresponsive") return "unresponsive"
    if (phase === "external") return "external"
    if (transitionBusy()) return "busy"
    if (phase !== "attached") return "not-running"
    ++lifecycle
    clearStopAttempt()
    phase = "stopping"
    notice = null
    if (sendSocket("stop")) stopDeadline.restart()
    else stopByUnit()
    return "ok"
  }

  function stopUnresponsive() {
    if (phase !== "unresponsive") return
    ++lifecycle
    clearStopAttempt()
    phase = "stopping"
    notice = null
    stopByUnit()
  }

  function stopByUnit() {
    if (phase !== "stopping" || stoppingViaUnit) return
    stoppingViaUnit = true
    var token = lifecycle
    stopper.run([sysBin("systemctl"), "--user", "stop", unitName], 15000, 4096, function() {
      if (lifecycle !== token || phase !== "stopping") return
      checkStopped()
    })
  }

  function checkStopped() {
    checkUnit(function(status) {
      if (phase !== "stopping") return
      if (status === "inactive") confirmInactiveStop()
      else {
        clearStopAttempt()
        phase = "unresponsive"
        notice = condition("stop_failed", "urgent", ["stopUnresponsive", "openLogs"])
      }
    })
  }

  function confirmInactiveStop() {
    if (confirmingStop) return
    confirmingStop = true
    stopDeadline.stop()
    // systemctl stop's exit code only tells us whether its job completed.
    // The transient unit may already have been collected when we ask again.
    var token = lifecycle
    stopEvidence.run([sysBin("systemctl"), "--user", "show", "--property=Result", "--property=ExecMainCode",
      "--property=ExecMainStatus", unitName], 2000, 4096, function(result) {
      if (token !== lifecycle || phase !== "stopping") return
      var evidence = Model.classifyStopEvidence(result)
      autoRecover(evidence === "crashed" ? "crash" : evidence === "stopped" ? "stop" : "stop_unconfirmed")
    })
  }

  function unitGone() {
    autoRecover(hadHello ? "crash" : launchedRow ? "launch" : "startup")
  }

  function autoRecover(origin, previousEnd) {
    dropSocket()
    clearStopAttempt()
    phase = "recovering"
    runRecover(origin, previousEnd)
  }

  function recover() {
    if (!initialized || recovery.busy || sessionExists() || transitionBusy()
        || rejectedUnit || !backend || backend.phase !== "ok") return
    ++lifecycle
    phase = "checking"
    checkUnit(function(status) {
      if (status === "active") {
        managedBackend = backendCommand
        startAttach()
      } else if (status === "inactive") autoRecover("manual")
      else unitUnavailable()
    })
  }

  function runRecover(origin, previousEnd) {
    var stopRecovery = origin === "stop" || origin === "stop_unconfirmed"
    var command = stopRecovery || ["connect", "crash", "launch"].indexOf(origin) !== -1
      ? managedBackend : backendCommand
    if (!command || (command !== Model.DEFAULT_BACKEND && !TextSafety.validateBackendPath(command))) {
      unitUnavailable()
      return
    }
    var token = lifecycle
    recovery.run([command, "--recover", "--json"], 8000, Model.MAX_LIST_BYTES, function(result) {
      if (token !== lifecycle) return
      var report = Model.parseRecover(result.stdout, result.overflow || result.timedOut ? -1 : result.exitCode)
      if (report.status === "external") {
        external()
        return
      }
      var ok = report.status === "ok"
      var removed = ok && report.removed.length > 0
      var skipped = ok && report.skipped.length > 0
      if (origin === "connect" && ok && !skipped) {
        clearControllerMarker()
        if (scanning) resolveQueued = true
        else startScan(true)
        return
      }
      if (origin === "crash" || (origin === "startup" && removed) || (origin === "stop" && removed)) {
        const name = session && session.receiver ? session.receiver.name : null
        const ended = Model.noticeForEnded("crashed", { name: name || (selection ? selection.name : null), removed: removed })
        if (skipped || !ok) ended.actions = ["recover", "openLogs"]
        finishSession(ended, true, ok && !skipped)
        if (skipped || !ok) phase = "stale"
      } else if (!ok || skipped) {
        resetSession(false)
        phase = "stale"
        notice = condition(skipped ? "stale" : "recover_failed", skipped ? "dim" : "urgent", ["recover", "openLogs"],
          skipped ? report.skipped[0] : null)
      } else if (stopRecovery) {
        finishSession(Model.noticeForEnded(origin === "stop" ? "stopped" : "stop_unconfirmed", null), false, true)
      } else if (origin === "startup" && startupMarker) {
        finishSession(Model.noticeForEnded("shell_was_away", null), false, true)
      } else if (origin === "launch") {
        finishSession(condition("launch_failed", "urgent", ["recheck", "openLogs"]), false, true)
      } else if (previousEnd) {
        if (previousEnd.reason === "error") terminalState = null
        resetSession(true)
        phase = "ended"
        notice = previousEnd
      } else {
        resetSession(true)
        phase = "idle"
        notice = selection && selection.transport !== "usb" && !wifiAvailable ? unavailableSelection(selection)
          : origin === "manual" ? condition("recovered", "dim", []) : null
      }
      maybePanelScan()
    })
  }

  function external() {
    dropSocket()
    resetSession(false)
    phase = "external"
    notice = condition("external", "dim", ["recheck", "openLogs"])
    scanOnProbe = false
  }

  function finishSession(ended, allowNotify, clean) {
    ++lifecycle
    resetSession(clean)
    notice = ended
    phase = "ended"
    if (allowNotify && Model.shouldNotifyReason(ended.reason)) notifyEnded(ended)
  }

  function clearStopAttempt() {
    stopDeadline.stop()
    stoppingViaUnit = false
    confirmingStop = false
  }

  function writeControllerMarker(command, doc, next) {
    if (markerReadFailed || !runtimeDir || !TextSafety.validateBackendPath(runtimeDir)
        || (command !== Model.DEFAULT_BACKEND && !TextSafety.validateBackendPath(command))) {
      if (next) next()
      return
    }
    // A state frame can reject the unit while its hello marker is still being written.
    if (markerWriter.busy) {
      pendingMarkerUpdate = function() { root.writeControllerMarker(command, doc, next) }
      return
    }
    if (doc) hasControllerMarker = true
    const action = doc ? "write" : "clear"
    markerWriter.run([command, "marker", action, "--runtime-dir=" + runtimeDir], 2000, 4096, function(result) {
      if (result.exitCode !== 0 || result.timedOut || result.overflow)
        console.warn("Sidecarchy could not " + action + " its controller marker")
      else hasControllerMarker = !!doc
      if (next) next()
      if (pendingMarkerUpdate) {
        const update = pendingMarkerUpdate
        pendingMarkerUpdate = null
        update()
      }
    }, doc ? JSON.stringify(doc) + "\n" : "")
  }

  function clearControllerMarker(command) {
    startupMarker = null
    if (hasControllerMarker) writeControllerMarker(command || managedBackend || backendCommand, null)
  }

  function resetSession(clean) {
    hadHello = false
    session = null
    stats = null
    expectedId = ""
    sessionStartedMs = 0
    sessionPid = 0
    pendingSelection = null
    launchedRow = null
    clearStopAttempt()
    if (clean) clearControllerMarker()
  }

  function catalog(raw) {
    try {
      const parsed = JSON.parse(raw)
      return parsed && typeof parsed === "object" && !Array.isArray(parsed) ? parsed : {}
    } catch (e) {
      return {}
    }
  }

  readonly property string localeCode: /^[A-Za-z]{2,3}(?:-[A-Za-z0-9]{2,8})*$/.test(language) ? language : "en"
  readonly property string baseCode: localeCode.split("-")[0]
  readonly property var englishStrings: catalog(englishFile.text())
  readonly property var baseStrings: baseFile.path ? catalog(baseFile.text()) : ({})
  readonly property var localStrings: localFile.path ? catalog(localFile.text()) : ({})

  function translate(key, args) {
    var text = localStrings[key] || baseStrings[key] || englishStrings[key]
    if (typeof text !== "string") text = key
    return text.replace(/%([1-9])/g, function(all, num) {
      return args && args[Number(num) - 1] != null ? String(args[Number(num) - 1]) : all
    })
  }

  function notifyEnded(ended) {
    var name = ended.name || translate("receiver.generic")
    var title = TextSafety.hostText(translate(ended.titleKey, [name]), 200)
    var body = TextSafety.neutralizeMarkup(translate(ended.bodyKey, [name]), 200)
    Quickshell.execDetached([sysBin("notify-send"), "--app-name=Sidecarchy", "--urgency=" +
      (ended.tone === "urgent" ? "critical" : "normal"), "--", title, body])
  }

  function openLogs() {
    Quickshell.execDetached([sysBin("xdg-terminal-exec"), "journalctl", "--user", "-u", unitName, "-f"])
  }

  function copyCommand(cmd) {
    if (cmd === installCommand || cmd === upgradeCommand)
      Quickshell.execDetached([sysBin("wl-copy"), "--", cmd])
  }

  function clearPairingDetails() {
    pairingCopiedTimer.stop()
    uriClipboardTimeout.stop()
    pairingSecret.uri = ""
    pairingSecret.pendingCopy = ""
    pairingSecret.copied = false
    if (uriClipboard.running) uriClipboard.signal(15)
    uriClipboard.stdinEnabled = false
    pairingTxId = ""
    pairingQrMatrix = []
    pairingSenderFpShort = ""
    pairingExpiresMs = 0
    pairingCandidate = null
  }

  function startQrPairing() {
    if (!wifiAvailable || !pairChild.start(backendCommand)) return false
    clearPairingDetails()
    pairingError = ""
    pairingState = "starting"
    return true
  }

  function cancelPairing() {
    if (pairChild) pairChild.cancel()
    clearPairingDetails()
    pairingError = ""
    pairingState = "idle"
  }

  function copyPairingUri() {
    if (pairingState !== "qr" || !pairingHasUri || Date.now() >= pairingExpiresMs) return false
    if (uriClipboard.running) return false
    pairingSecret.pendingCopy = pairingSecret.uri
    uriClipboard.stdinEnabled = true
    uriClipboardTimeout.restart()
    uriClipboard.exec([sysBin("wl-copy"), "--sensitive", "--type", "text/plain"])
    return true
  }

  function confirmPairing() {
    if (pairingState === "candidate" && Date.now() < pairingExpiresMs && pairChild.confirm(pairingTxId))
      pairingState = "confirming"
  }

  function dialManualPairing(address) {
    return pairingState === "qr" && Date.now() < pairingExpiresMs && pairChild.dialManual(pairingTxId, address)
  }

  function refreshPairedReceivers() {
    if (!wifiAvailable) return
    const command = backendCommand
    pairedList.run([command, "pair", "--list", "--json"], 3000, Model.MAX_LIST_BYTES, function(result) {
      if (command !== backendCommand || !wifiAvailable) return
      pairedReceivers = result.exitCode === 0 && !result.overflow && !result.timedOut
        ? Model.parsePairedList(result.stdout) || [] : []
    })
  }

  function editTrust(receiverId, args) {
    if (!wifiAvailable || !Model.normalizeSelection({ transport: "wifi", key: receiverId })
        || !pairedReceivers.some(function(r) { return r.id === receiverId })) return false
    return trustEdit.run([backendCommand, "pair"].concat(args, ["--json"]), 15000, Model.MAX_LINE_BYTES, function(result) {
      const reply = result.exitCode === 0 && !result.overflow && !result.timedOut ? catalog(result.stdout) : {}
      if (reply.status !== "ok") notice = condition("trust_failed", "urgent", ["rescan"])
      else if (reply.stopped_active === false) notice = condition("revoke_stop_failed", "urgent", ["openLogs"])
      requestScan()
    })
  }

  function revokePairedReceiver(receiverId) {
    return editTrust(receiverId, ["--revoke", receiverId])
  }

  function setPairedManualHost(receiverId, host) {
    if (host !== "clear" && !Model.ipLiteral(host) && !Model.socketAddress(host)) return false
    return editTrust(receiverId, ["--set-host", receiverId, host])
  }

  onWifiAvailableChanged: if (!wifiAvailable) {
    if (pairingState !== "idle" || pairingSecret.uri !== "") cancelPairing()
    pairedReceivers = []
  }

  QtObject {
    id: pairingSecret
    property string uri: ""
    property string pendingCopy: ""
    property bool copied: false
  }

  Timer {
    id: pairingCopiedTimer
    interval: 2500
    onTriggered: pairingSecret.copied = false
  }

  Timer {
    id: uriClipboardTimeout
    interval: 3000
    onTriggered: {
      pairingSecret.pendingCopy = ""
      if (uriClipboard.running) uriClipboard.signal(15)
      uriClipboard.stdinEnabled = false
    }
  }

  Process {
    id: uriClipboard
    stdinEnabled: true
    onStarted: {
      const payload = pairingSecret.pendingCopy
      pairingSecret.pendingCopy = ""
      if (!payload) {
        signal(15)
        stdinEnabled = false
        return
      }
      if (stdinEnabled) write(payload)
      stdinEnabled = false
    }
    onRunningChanged: {
      if (!running) {
        uriClipboardTimeout.stop()
        pairingSecret.pendingCopy = ""
        stdinEnabled = false
      }
    }
    onExited: function(exitCode, exitStatus) {
      uriClipboardTimeout.stop()
      pairingSecret.pendingCopy = ""
      stdinEnabled = false
      if (exitCode === 0 && exitStatus === 0 && root.pairingState === "qr" && root.pairingHasUri) {
        pairingSecret.copied = true
        pairingCopiedTimer.restart()
      } else {
        pairingCopiedTimer.stop()
        pairingSecret.copied = false
      }
    }
  }

  Lib.OneShot { id: pairedList }
  Lib.OneShot { id: trustEdit }
  Lib.PairingSession {
    id: pairChild
    onReady: function(event) {
      if (root.pairingState !== "starting") return
      pairingCopiedTimer.stop()
      uriClipboardTimeout.stop()
      pairingSecret.uri = event.qr_uri || ""
      pairingSecret.pendingCopy = ""
      pairingSecret.copied = false
      root.pairingTxId = event.tx_id
      root.pairingQrMatrix = event.qr_matrix
      root.pairingSenderFpShort = event.sender_fp_short
      root.pairingExpiresMs = Date.now() + event.expires_in_s * 1000
      root.pairingState = "qr"
    }
    onCandidate: function(event) {
      if (root.pairingState !== "qr") return
      pairingCopiedTimer.stop()
      uriClipboardTimeout.stop()
      pairingSecret.uri = ""
      pairingSecret.pendingCopy = ""
      pairingSecret.copied = false
      if (uriClipboard.running) uriClipboard.signal(15)
      uriClipboard.stdinEnabled = false
      root.pairingQrMatrix = []
      root.pairingCandidate = event
      root.pairingState = "candidate"
    }
    onTerminal: function(event) {
      const success = root.pairingState === "confirming" && event.status === "paired"
      root.clearPairingDetails()
      root.pairingError = success ? "" : event.status === "paired" ? "error" : event.status
      root.pairingState = success ? "done" : "error"
      if (success) root.requestScan()
    }
    onFailed: {
      root.clearPairingDetails()
      root.pairingError = "error"
      root.pairingState = "error"
    }
  }

  Lib.OneShot { id: caps }
  Lib.OneShot { id: listing }
  Lib.OneShot { id: unit }
  Lib.OneShot { id: unitIdentity }
  Lib.OneShot { id: recovery }
  Lib.OneShot { id: launcher }
  Lib.OneShot { id: stopper }
  Lib.OneShot { id: stopEvidence }
  Lib.OneShot { id: markerReader }
  Lib.OneShot { id: markerWriter }

  FileView {
    id: englishFile
    path: Qt.resolvedUrl("i18n/en.json")
    blockLoading: true
  }
  FileView {
    id: baseFile
    path: root.baseCode !== root.localeCode && root.baseCode !== "en" ? Qt.resolvedUrl("i18n/" + root.baseCode + ".json") : ""
    blockLoading: true
    printErrors: false
  }
  FileView {
    id: localFile
    path: root.localeCode !== "en" ? Qt.resolvedUrl("i18n/" + root.localeCode + ".json") : ""
    blockLoading: true
    printErrors: false
  }

  Loader {
    id: socketLoader
    active: false
    sourceComponent: Component {
      Socket {
        id: peer
        property int generation: 0
        property var frame: ({ text: "", bytes: 0, skipping: false })
        path: root.socketPath
        // The backend emits pure printable ASCII JSON (\uXXXX for non-ASCII),
        // so splitMarker: "" never splits multi-byte UTF-8 while bounding each
        // line before newline via Model.frameChunk.
        parser: SplitParser {
          splitMarker: ""
          onRead: function(chunk) {
            Model.frameChunk(peer.frame, chunk, function(line) {
              root.socketLine(peer.generation, line)
              return root.isGeneration(peer.generation)
            })
          }
        }
        onError: {
          // Before the first connect, connected may never change. After
          // connect, the state change (not PeerClosedError) owns teardown.
          if (!connected) root.socketLost(generation)
        }
        onConnectionStateChanged: {
          if (!connected) root.socketLost(generation)
        }
        Component.onCompleted: {
          generation = root.socketGeneration
          root.currentPeer = peer
          connected = true
        }
      }
    }
  }

  Timer {
    id: nextAttempt
    interval: 1
    onTriggered: root.newSocket()
  }
  Timer {
    id: rejectionDeadline
    interval: 2000
    onTriggered: {
      if (root.disposing) return
      console.warn("Sidecarchy could not write its rejection marker before the deadline")
      root.releaseRejectedPeer()
    }
  }
  Timer {
    id: handshakeDeadline
    interval: 3000
    onTriggered: root.socketLost(root.socketGeneration)
  }
  Timer {
    id: stopDeadline
    interval: 10000
    onTriggered: root.stopByUnit()
  }
  Timer {
    interval: 2000
    repeat: true
    running: root.phase === "unresponsive"
    onTriggered: {
      if (!unit.busy) root.checkUnit(function(status) {
        if (root.phase === "unresponsive" && status === "inactive") root.unitGone()
      })
    }
  }
  Timer {
    interval: 500
    repeat: true
    running: root.phase === "attached" || root.phase === "stopping"
    onTriggered: {
      if (root.phase === "stopping") {
        if (!unit.busy && !root.stoppingViaUnit && !root.confirmingStop) root.checkUnit(function(status) {
          if (status === "inactive" && root.phase === "stopping" && !root.stoppingViaUnit)
            root.confirmInactiveStop()
        })
      } else root.pollWatchdog()
    }
  }

  IpcHandler {
    target: "dev.shuv.sidecarchy"
    function toggle(): string { return root.toggleSession() }
    function connect(): string { return root.requestConnect() }
    function disconnect(): string { return root.requestDisconnect() }
    function status(): string { return Model.buildStatusJson(root.snapshot()) }
    function rescan(): void { root.requestScan() }
  }
}
