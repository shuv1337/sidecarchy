pragma ComponentBehavior: Bound
import QtQuick
import qs.Commons
import "../../ui" as SidecarchyUi
import "../../lib/Model.js" as Model
import "../../lib/TextSafety.js" as TextSafety

Item {
  id: root
  width: 420
  height: 420

  property int passedCount: 0
  property var failures: []
  property var settingsPatchLog: []
  property bool prevReduceMotion: false
  property int stepIndex: 0
  property real savedScrollDown: 0

  QtObject {
    id: fakeStrings
    function t(key) { return key }
    function tn(key, count) { return key + ":" + count }
  }

  QtObject {
    id: fakeService

    property string phase: "idle"
    property var session: null
    property var stats: null
    property var scan: null
    property bool scanning: false
    property var notice: null
    property var selection: null
    property var backend: ({ phase: "ok", hello: { proto: 1, backend_version: "0.1.2", pid: 100, features: ["usb"] } })
    property var settings: Model.normalizeSettings({})
    property string expectedId: ""
    property var terminalState: null
    property double sessionStartedMs: 0
    property string pairingState: "idle"
    property var pairingQrMatrix: []
    property string pairingSenderFpShort: "ABCD-EF01"
    property double pairingExpiresMs: 0
    property var pairingCandidate: null
    property string pairingError: ""
    property bool pairingHasUri: false
    property bool pairingUriCopied: false
    property var pairedReceivers: []
    property int cancels: 0
    property int copyUriCalls: 0

    function startQrPairing() {
      pairingQrMatrix = Array.from({ length: 21 }, function() { return Array(21).fill(1) })
      pairingHasUri = true
      pairingUriCopied = false
      pairingExpiresMs = Date.now() + 120000
      pairingState = "qr"
    }
    function copyPairingUri() {
      if (pairingState !== "qr" || !pairingHasUri) return false
      copyUriCalls++
      pairingUriCopied = true
      return true
    }
    function cancelPairing() {
      cancels++
      pairingQrMatrix = []
      pairingHasUri = false
      pairingUriCopied = false
      pairingState = "idle"
    }

    property int stopUnresponsiveCalls: 0
    property int openLogsCalls: 0
    property int selectCalls: 0
    property int connectCalls: 0
    property var savedPatches: []

    readonly property var view: Model.deriveView({
      phase: phase,
      session: session,
      stats: stats,
      scan: scan,
      scanning: scanning,
      notice: notice,
      selection: selection,
      backend: backend,
      expectedId: expectedId,
      terminalState: terminalState
    })

    function stopUnresponsive() { stopUnresponsiveCalls++ }
    function openLogs() { openLogsCalls++ }
    function selectReceiver(row) {
      selectCalls++
      selection = Model.normalizeSelection(row)
    }
    function requestConnect() { connectCalls++ }
    function requestDisconnect() {}
    function requestScan() {}
    function recover() {}
    function recheck() {}
    function copyCommand() {}
    function saveReceiverSettings(transport, key, patch) {
      savedPatches = savedPatches.concat([{ transport: transport, key: key, patch: patch }])
      settings = Model.upsertReceiverSettings(settings, transport, key, patch)
    }
  }

  SidecarchyUi.ProgressLine {
    id: progressLine
    width: 240
    visible: true
    active: true
    opened: false
  }

  SidecarchyUi.SettingsBlock {
    id: settingsBlock
    width: 340
    expanded: true
    opened: true
    strings: fakeStrings
    selection: ({ transport: "usb", key: "udid:ipad-a", name: "iPad A" })
    receiverSettings: ({ position: "auto", scale: "auto", encoder: "auto", fps: 30, bitrate: "auto", showCursor: true })
    onSettingChanged: function(patch) {
      root.settingsPatchLog = root.settingsPatchLog.concat([patch])
    }
  }

  SidecarchyUi.PanelContent {
    id: panel
    y: 40
    width: 360
    height: 220
    opened: true
    service: fakeService
    view: fakeService.view
    strings: fakeStrings
  }

  function makeUsbRow(id, name, ambiguous) {
    return {
      transport: "usb",
      key: "udid:" + id,
      name: name,
      install_id: id,
      protocol_version: 3,
      wifi: null,
      usb: { udid: id, paired_name: true },
      known: true,
      ambiguous: !!ambiguous
    }
  }

  function assertEq(name, actual, expected) {
    if (actual !== expected) {
      failures = failures.concat([name + ": expected " + JSON.stringify(expected) + ", got " + JSON.stringify(actual)])
      return false
    }
    return true
  }

  function assertTrue(name, cond, detail) {
    if (!cond) {
      failures = failures.concat([name + ": " + (detail || "assertion failed")])
      return false
    }
    return true
  }

  function recordTest(name, ok) {
    if (ok) {
      passedCount++
      console.log("UI_TEST_OK " + name)
    } else {
      console.log("UI_TEST_FAIL " + name)
    }
  }

  function named(item, name) {
    if (item.objectName === name) return item
    for (let i = 0; i < item.children.length; ++i) {
      const match = named(item.children[i], name)
      if (match) return match
    }
    return null
  }

  // Step-driven test runner so Qt event-loop ticks, animations, Popup open/close,
  // and Qt.callLater(scrollCursorIntoView) execute authentically.
  Timer {
    id: runner
    interval: 60
    repeat: true
    running: true
    onTriggered: root.runStep()
  }

  function runStep() {
    if (stepIndex === 0) {
      // B1 step 1: closed panel must not animate ProgressLine even when visible && active
      prevReduceMotion = Style.reduceMotion
      Style.reduceMotion = false
      progressLine.active = true
      progressLine.opened = false
    } else if (stepIndex === 1) {
      const okClosed = assertEq("b1.closed.visible", progressLine.visible, true)
        && assertEq("b1.closed.animating", progressLine.animating, false)
      if (!okClosed) recordTest("b1_progress_line_stops_when_closed", false)
      progressLine.opened = true
    } else if (stepIndex === 2) {
      assertEq("b1.open.animating", progressLine.animating, true)
      progressLine.opened = false
    } else if (stepIndex === 3) {
      const ok = assertEq("b1.reclosed.animating", progressLine.animating, false)
      Style.reduceMotion = prevReduceMotion
      if (failures.length === 0) recordTest("b1_progress_line_stops_when_closed", ok)
    } else if (stepIndex === 4) {
      // B2 step 1: SettingsBlock Position dropdown survives imperative write + receiver switch
      const beforeFail = failures.length
      settingsPatchLog = []
      settingsBlock.opened = true
      settingsBlock.expanded = true
      settingsBlock.selection = { transport: "usb", key: "udid:ipad-a", name: "iPad A" }
      settingsBlock.receiverSettings = { position: "auto", scale: "auto", encoder: "auto", fps: 30, bitrate: "auto", showCursor: true }
      assertEq("b2.init", settingsBlock.currentPositionValue, "auto")

      settingsBlock.selectPosition("left")
      assertEq("b2.selectedLeft", settingsBlock.currentPositionValue, "left")
      assertEq("b2.patchCount", settingsPatchLog.length, 1)
      assertEq("b2.patchValue", settingsPatchLog[0].position, "left")
      settingsBlock.receiverSettings = { position: "left", scale: "auto", encoder: "auto", fps: 30, bitrate: "auto", showCursor: true }

      settingsBlock.selection = { transport: "usb", key: "udid:ipad-b", name: "iPad B" }
      settingsBlock.receiverSettings = { position: "auto", scale: "auto", encoder: "auto", fps: 30, bitrate: "auto", showCursor: true }
      assertEq("b2.switchedB", settingsBlock.currentPositionValue, "auto")

      settingsBlock.selectPosition("right")
      assertEq("b2.selectedRight", settingsBlock.currentPositionValue, "right")
      settingsBlock.selection = { transport: "usb", key: "udid:ipad-c", name: "iPad C" }
      settingsBlock.receiverSettings = { position: "auto", scale: "auto", encoder: "auto", fps: 30, bitrate: "auto", showCursor: true }
      assertEq("b2.switchedC", settingsBlock.currentPositionValue, "auto")

      settingsBlock.activateRow(1, 0)
      if (failures.length > beforeFail) recordTest("b2_settings_dropdown_sync_and_close", false)
    } else if (stepIndex === 5) {
      assertEq("b2.dropdownOpened", settingsBlock.dropdownOpen, true)
      settingsBlock.opened = false
    } else if (stepIndex === 6) {
      const ok = assertEq("b2.dropdownClosedOnPanelClose", settingsBlock.dropdownOpen, false)
      settingsBlock.opened = true
      if (ok) recordTest("b2_settings_dropdown_sync_and_close", true)
    } else if (stepIndex === 7) {
      // B3: stable cursor identity across reorders + clear when focused stop vanishes + disabled header omitted
      const beforeFail = failures.length
      fakeService.stopUnresponsiveCalls = 0
      fakeService.notice = null
      fakeService.selection = { transport: "usb", key: "udid:ipad-1", name: "iPad 1" }
      fakeService.scan = {
        schema: 1,
        atMs: Date.now(),
        receivers: [
          makeUsbRow("ipad-1", "iPad 1", false),
          makeUsbRow("ipad-2", "iPad 2", false),
          makeUsbRow("ipad-dup", "Dup iPad", true)
        ],
        errors: { wifi: null, usb: null }
      }
      fakeService.phase = "attached"
      fakeService.session = {
        type: "state",
        state: "streaming",
        since_ms: 1000,
        receiver: { transport: "usb", name: "iPad 1", address: null, udid: "ipad-1", install_id: "ipad-1", protocol_version: 3 },
        output: { name: "OD-1", width: 2732, height: 2048, scale: 2, position: { x: 2560, y: 0 } },
        encoder: { backend: "nvenc", fps_target: 30, bitrate: 18000000 },
        lease: { attached: true, grace_s: 30 },
        last_error: null,
        attempt: null,
        next_retry_ms: null
      }
      panel.opened = true

      // Unverified hero subtitle uses parameterized key (not string-glued)
      assertEq("polish.heroUnverified", panel.heroSubtitle, "hero.streaming_unverified")

      panel.setCursorTo("session", 0, 0)
      assertEq("b3.focusSession", panel.cursorActive, true)
      assertEq("b3.sessionId", panel.cursorStopId, "session")

      // Session disappears, unresponsive notice appears in its place
      fakeService.phase = "unresponsive"
      fakeService.session = null
      fakeService.notice = {
        reason: "unresponsive",
        tone: "urgent",
        titleKey: "notice.unresponsive.title",
        bodyKey: "notice.unresponsive.body",
        actions: ["stopUnresponsive", "openLogs"],
        detail: null,
        command: null
      }
      assertEq("b3.clearedOnVanish", panel.cursorActive, false)
      assertEq("b3.headerOmittedWhenDisabled",
        panel.cursorStops.some(function(s) { return s.id === "header" }), false)
      panel.activateCursor()
      assertEq("b3.noAccidentalStop", fakeService.stopUnresponsiveCalls, 0)

      // Return to idle, verify ambiguous excluded and surviving identity preserved across insert
      fakeService.phase = "idle"
      fakeService.notice = null
      assertEq("b3.ambiguousExcluded",
        panel.cursorStops.some(function(s) { return s.id === "receiver:usb:udid:ipad-dup" }), false)
      panel.setCursorTo("receivers", 1, 0)
      assertEq("b3.focusIpad2", panel.cursorStopId, "receiver:usb:udid:ipad-2")

      fakeService.notice = {
        reason: "scan_failed",
        tone: "dim",
        titleKey: "notice.scan_failed.title",
        bodyKey: "notice.scan_failed.body",
        actions: ["rescan"],
        detail: null,
        command: null
      }
      fakeService.scan = {
        schema: 1,
        atMs: Date.now(),
        receivers: [
          makeUsbRow("ipad-0", "iPad 0", false),
          makeUsbRow("ipad-1", "iPad 1", false),
          makeUsbRow("ipad-2", "iPad 2", false)
        ],
        errors: { wifi: null, usb: null }
      }
      assertEq("b3.preservedActive", panel.cursorActive, true)
      assertEq("b3.preservedId", panel.cursorStopId, "receiver:usb:udid:ipad-2")
      assertEq("b3.preservedStopId", panel.activeStop ? panel.activeStop.id : "", "receiver:usb:udid:ipad-2")
      recordTest("b3_cursor_identity_and_disabled_guards", failures.length === beforeFail)
    } else if (stepIndex === 8) {
      // B4 step 1: populate 14 receivers in a 220px tall panel and step down
      const rows = []
      for (let i = 0; i < 14; i++) rows.push(makeUsbRow("ipad-" + i, "iPad " + i, false))
      fakeService.phase = "idle"
      fakeService.session = null
      fakeService.notice = null
      fakeService.selection = { transport: "usb", key: "udid:ipad-0", name: "iPad 0" }
      fakeService.scan = { schema: 1, atMs: Date.now(), receivers: rows, errors: { wifi: null, usb: null } }
      panel.opened = false
      panel.opened = true
    } else if (stepIndex === 9) {
      assertEq("b4.initialScrollZero", panel.scrollContentY, 0)
      for (let s = 0; s < 16; s++) panel.moveCursor(0, 1)
    } else if (stepIndex === 10) {
      savedScrollDown = panel.scrollContentY
      assertTrue("b4.scrolledDown", savedScrollDown > 0, "scrollContentY was " + savedScrollDown)
      // Step back up to receiver 0 (inside scrollArea)
      for (let s = 0; s < 14; s++) panel.moveCursor(0, -1)
    } else if (stepIndex === 11) {
      const midScroll = panel.scrollContentY
      assertTrue("b4.scrolledBackUpRow", midScroll < savedScrollDown,
        "scrollContentY stayed " + midScroll + " vs " + savedScrollDown)
      // Step all the way back to header
      for (let s = 0; s < 4; s++) panel.moveCursor(0, -1)
    } else if (stepIndex === 12) {
      const ok = assertEq("b4.scrolledBackToTopOnHeader", panel.scrollContentY, 0)
      recordTest("b4_keyboard_cursor_scrolls_into_view", ok)
    } else if (stepIndex === 13) {
      const receiver = { transport: "wifi", key: "ipad", name: "Test iPad", paired: false, encrypted: true }
      fakeService.backend = { phase: "ok", hello: { proto: 2, features: ["usb", "wifi-mtls"] } }
      fakeService.scan = { receivers: [receiver], errors: {} }
      panel.setCursorTo("receivers", 0, 0)
      panel.activateCursor()
      recordTest("unpaired_row_opens_pairing", assertTrue("pair.open", panel.pairingOpen)
        && assertEq("pair.noConnect", fakeService.connectCalls, 0))
    } else if (stepIndex === 14) {
      const qr = named(panel, "pairingCode")
      const before = failures.length
      assertTrue("qr.visible", qr && qr.visible)
      if (qr && qr.available) {
        const ctx = qr.getContext("2d")
        const pixel = function(x, y) {
          const rgba = ctx.getImageData(x, y, 1, 1).data
          return [rgba[0], rgba[1], rgba[2], rgba[3]].join(",")
        }
        const unit = qr.width / 29
        assertEq("qr.integerScale", unit, Math.floor(unit))
        assertEq("qr.quietZone", pixel(0, 0), pixel(4 * unit - 1, 4 * unit))
        const dark = pixel(4 * unit, 4 * unit)
        assertTrue("qr.darkModule", pixel(0, 0) !== dark, "module and margin both " + dark)
      } else assertTrue("qr.painted", false)
      const copyBtn = named(panel, "copyPairingUriButton")
      const manualBtn = named(panel, "manualDialToggle")
      const manualHint = named(panel, "manualDialHint")
      assertTrue("copyUri.visibleInQr", copyBtn && copyBtn.visible)
      assertEq("copyUri.enabledInQr", copyBtn.enabled, true)
      assertEq("copyUri.initialText", copyBtn.text, "action.copyPairingUri")
      copyBtn.clicked()
      assertEq("copyUri.called", fakeService.copyUriCalls, 1)
      assertEq("copyUri.copiedText", copyBtn.text, "action.copied")

      assertTrue("manualHint.hiddenInitially", manualHint && !manualHint.visible)
      manualBtn.clicked()
      assertEq("manualHint.visibleWhenExpanded", manualHint.visible, true)
      assertEq("manualHint.text", manualHint.text, "pair.manualHint")

      fakeService.pairingCandidate = { name: "Test iPad", peer_fp_short: "0000-0000" }
      fakeService.pairingHasUri = false
      fakeService.pairingUriCopied = false
      fakeService.pairingState = "candidate"
      assertEq("copyUri.hiddenInCandidate", copyBtn.visible, false)
      assertEq("manualHint.hiddenInCandidate", manualHint.visible, false)

      fakeService.pairingState = "done"
      assertEq("copyUri.hiddenInDone", copyBtn.visible, false)

      fakeService.pairingState = "qr"
      fakeService.pairingHasUri = false
      assertEq("copyUri.hiddenWithoutUri", copyBtn.visible, false)

      panel.opened = false
      assertEq("pair.cancel", fakeService.cancels, 1)
      assertEq("pair.matrixCleared", fakeService.pairingQrMatrix.length, 0)
      recordTest("qr_quiet_zone_copy_uri_and_panel_close", before === failures.length)
    } else if (stepIndex === 15) {
      const before = failures.length
      panel.opened = true
      fakeService.phase = "attached"
      const receiver = { transport: "wifi", security: { mode: "tls13-mtls", peer_fp: "sha256:" + "A".repeat(43) } }
      fakeService.session = { state: "connecting", receiver: receiver }
      const badge = named(panel, "liveSecurityBadge")
      assertEq("tls.connecting", badge.visible, false)
      fakeService.session = { state: "streaming", receiver: receiver }
      assertEq("tls.streaming", badge.visible, true)
      assertEq("tls.verifiedPeer", fakeService.view.livePeerFpShort, "0000-0000")
      fakeService.phase = "attaching"
      assertEq("tls.reattaching", badge.visible, false)
      recordTest("live_security_badge", before === failures.length)
    } else {
      runner.stop()
      if (failures.length === 0) {
        console.log("UI_TESTS_PASS " + passedCount)
      } else {
        for (let i = 0; i < failures.length; i++) console.log("UI_FAILURE " + failures[i])
        console.log("UI_TESTS_FAIL " + failures.length)
      }
      Qt.quit()
    }
    stepIndex++
  }
}
