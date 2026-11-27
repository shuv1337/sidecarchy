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
    property var backend: ({ phase: "ok", hello: { proto: 1, backend_version: "0.1.0", pid: 100, features: ["wifi", "usb"] } })
    property var settings: Model.normalizeSettings({})
    property string expectedId: ""
    property var terminalState: null
    property double sessionStartedMs: 0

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
    selection: ({ transport: "wifi", key: "ipad-a", name: "iPad A" })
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

  function makeWifiRow(id, name, ambiguous) {
    return {
      transport: "wifi",
      key: id,
      name: name,
      install_id: id,
      protocol_version: 3,
      wifi: { address: "192.0.2.10:9000", port: 9000, addresses: ["192.0.2.10"] },
      usb: null,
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
      settingsBlock.selection = { transport: "wifi", key: "ipad-a", name: "iPad A" }
      settingsBlock.receiverSettings = { position: "auto", scale: "auto", encoder: "auto", fps: 30, bitrate: "auto", showCursor: true }
      assertEq("b2.init", settingsBlock.currentPositionValue, "auto")

      settingsBlock.selectPosition("left")
      assertEq("b2.selectedLeft", settingsBlock.currentPositionValue, "left")
      assertEq("b2.patchCount", settingsPatchLog.length, 1)
      assertEq("b2.patchValue", settingsPatchLog[0].position, "left")
      settingsBlock.receiverSettings = { position: "left", scale: "auto", encoder: "auto", fps: 30, bitrate: "auto", showCursor: true }

      settingsBlock.selection = { transport: "wifi", key: "ipad-b", name: "iPad B" }
      settingsBlock.receiverSettings = { position: "auto", scale: "auto", encoder: "auto", fps: 30, bitrate: "auto", showCursor: true }
      assertEq("b2.switchedB", settingsBlock.currentPositionValue, "auto")

      settingsBlock.selectPosition("right")
      assertEq("b2.selectedRight", settingsBlock.currentPositionValue, "right")
      settingsBlock.selection = { transport: "wifi", key: "ipad-c", name: "iPad C" }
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
      fakeService.selection = { transport: "wifi", key: "ipad-1", name: "iPad 1" }
      fakeService.scan = {
        schema: 1,
        atMs: Date.now(),
        receivers: [
          makeWifiRow("ipad-1", "iPad 1", false),
          makeWifiRow("ipad-2", "iPad 2", false),
          makeWifiRow("ipad-dup", "Dup iPad", true)
        ],
        errors: { wifi: null, usb: null }
      }
      fakeService.phase = "attached"
      fakeService.session = {
        type: "state",
        state: "streaming",
        since_ms: 1000,
        receiver: { transport: "wifi", name: "iPad 1", address: "192.0.2.10:9000", udid: null, install_id: "ipad-1", protocol_version: 3 },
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
        panel.cursorStops.some(function(s) { return s.id === "receiver:wifi:ipad-dup" }), false)
      panel.setCursorTo("receivers", 1, 0)
      assertEq("b3.focusIpad2", panel.cursorStopId, "receiver:wifi:ipad-2")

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
          makeWifiRow("ipad-0", "iPad 0", false),
          makeWifiRow("ipad-1", "iPad 1", false),
          makeWifiRow("ipad-2", "iPad 2", false)
        ],
        errors: { wifi: null, usb: null }
      }
      assertEq("b3.preservedActive", panel.cursorActive, true)
      assertEq("b3.preservedId", panel.cursorStopId, "receiver:wifi:ipad-2")
      assertEq("b3.preservedStopId", panel.activeStop ? panel.activeStop.id : "", "receiver:wifi:ipad-2")
      recordTest("b3_cursor_identity_and_disabled_guards", failures.length === beforeFail)
    } else if (stepIndex === 8) {
      // B4 step 1: populate 14 receivers in a 220px tall panel and step down
      const rows = []
      for (let i = 0; i < 14; i++) rows.push(makeWifiRow("ipad-" + i, "iPad " + i, false))
      fakeService.phase = "idle"
      fakeService.session = null
      fakeService.notice = null
      fakeService.selection = { transport: "wifi", key: "ipad-0", name: "iPad 0" }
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
