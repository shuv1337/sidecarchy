pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import qs.Ui as Ui
import qs.Commons
import qs.Commons as Commons
import "../lib/Model.js" as Model
import "../lib/TextSafety.js" as TextSafety

Ui.PanelKeyCatcher {
  id: root

  property var service: null
  property var view: ({})
  property var strings: null
  property var bar: null
  property bool opened: false

  signal switchPanelRequested(int direction)

  readonly property color foreground: bar ? bar.foreground : Commons.Color.popups.text
  readonly property string fontFamily: bar && bar.fontFamily ? bar.fontFamily : Style.font.family
  readonly property string phase: service ? service.phase : "idle"
  readonly property var notice: service ? service.notice : null
  readonly property var scan: service ? service.scan : null
  readonly property bool scanning: !!(service && service.scanning)
  readonly property var selection: service ? service.selection : null
  readonly property var session: service ? service.session : null
  readonly property var settings: service && service.settings ? service.settings : Model.normalizeSettings({})
  readonly property var receivers: scan && Array.isArray(scan.receivers) ? scan.receivers : []
  readonly property bool isLive: !!(view && (view.showSession || view.toggleChecked))
  readonly property bool pairingOpen: !!(opened && service && service.pairingState && service.pairingState !== "idle")
  readonly property var managedPairs: {
    if (!view.wifiMtlsEnabled || !service || !Array.isArray(service.pairedReceivers)) return []
    return service.pairedReceivers.filter(function(peer) {
      return (settingsExpanded && selection && selection.transport === "wifi" && selection.key === peer.id)
        || !Model.resolveSelection({ transport: "wifi", key: peer.id }, receivers)
    })
  }
  onPairingOpenChanged: {
    scrollArea.contentY = 0
    if (!pairingOpen && opened) forceActiveFocus()
  }
  readonly property real scrollContentY: scrollArea.contentY

  property bool listExpandedWhileLive: false
  property bool settingsExpanded: false
  property bool cursorActive: false
  property int cursorIndex: 0
  property int cursorSubIndex: 0
  property string cursorStopId: ""
  property int scanAgeSeconds: -1
  property double retryReceivedMs: 0
  property int retryCountdownSeconds: 1

  readonly property bool receiversCollapsed: !!(view && view.collapseList) && !listExpandedWhileLive
  readonly property bool showSkeleton: scanning && receivers.length === 0
  readonly property bool hasNoticeOpenLogs: !!(notice && Array.isArray(notice.actions) && notice.actions.indexOf("openLogs") !== -1)
  readonly property bool showFooterLogs: !(view && view.showList) && !hasNoticeOpenLogs

  readonly property var selectedReceiverSettings: selection
    ? Model.findReceiverSettings(settings, selection.transport, selection.key)
    : Model.findReceiverSettings(settings, "", "")

  readonly property string lastUsedIdentity: {
    var entries = settings && Array.isArray(settings.receiverSettings) ? settings.receiverSettings : []
    var best = null
    var bestMs = 0
    for (let i = 0; i < entries.length; i++) {
      if (entries[i] && entries[i].lastUsedMs > bestMs) {
        bestMs = entries[i].lastUsedMs
        best = entries[i].transport + "/" + entries[i].key
      }
    }
    return best || ""
  }

  function t(key) {
    return strings ? strings.t(key) : key
  }

  function tn(key, count) {
    return strings ? strings.tn(key, count) : key
  }

  function refreshScanAge() {
    if (!scan || !scan.atMs) {
      scanAgeSeconds = -1
      return
    }
    scanAgeSeconds = Math.max(0, Math.floor((Date.now() - scan.atMs) / 1000))
  }

  function refreshRetryCountdown() {
    if (!session || session.state !== "retrying") {
      retryCountdownSeconds = 1
      return
    }
    const baseMs = session.next_retry_ms != null ? session.next_retry_ms : 1000
    const elapsed = Math.max(0, Date.now() - retryReceivedMs)
    retryCountdownSeconds = Math.max(1, Math.ceil((baseMs - elapsed) / 1000))
  }

  readonly property string scanAgeText: {
    if (!scan || scanAgeSeconds < 0) return t("receiver.never_scanned")
    if (scanAgeSeconds < 2) return t("receiver.scanned_now")
    return TextSafety.formatArgs(tn("receiver.scan_age", scanAgeSeconds), [Commons.I18n.formatNumber(scanAgeSeconds)])
  }

  readonly property string heroSubtitle: TextSafety.hostText(rawHeroSubtitle, 200)

  readonly property string rawHeroSubtitle: {
    var rxName = session && session.receiver && session.receiver.name
      ? TextSafety.plainText(session.receiver.name, 120)
      : (selection && selection.name ? TextSafety.plainText(selection.name, 120) : t("receiver.generic"))
    if (phase === "attached" && session) {
      if (session.state === "streaming") {
        const kind = session.receiver ? session.receiver.transport : ""
        const transport = kind === "usb" ? t("receiver.usb") : kind === "wifi" ? t("receiver.wifi") : ""
        const tail = session.output
          ? TextSafety.formatArgs(t("session.output_geometry"), [
              Commons.I18n.formatNumber(session.output.width),
              Commons.I18n.formatNumber(session.output.height),
              Commons.I18n.formatNumber(session.output.scale)
            ])
          : t("state.streaming")
        const key = (view && !view.verified) ? "hero.streaming_unverified" : "hero.streaming"
        return TextSafety.formatArgs(t(transport ? key : key + "_unknown_transport"), [rxName, transport, tail])
      }
      if (session.state === "sleeping")
        return TextSafety.formatArgs(t("hero.sleeping"), [rxName])
      if (session.state === "retrying") {
        const attempt = Commons.I18n.formatNumber(session.attempt != null ? session.attempt : 1)
        const secs = Math.max(1, retryCountdownSeconds)
        const waitText = TextSafety.formatArgs(tn("hero.seconds", secs), [Commons.I18n.formatNumber(secs)])
        return TextSafety.formatArgs(t("hero.retrying"), [rxName, attempt, waitText])
      }
      if (session.state === "connecting" || session.state === "starting")
        return TextSafety.formatArgs(t("hero.connecting"), [rxName])
    }
    if (phase === "resolving" || phase === "launching" || phase === "attaching")
      return TextSafety.formatArgs(t("hero.connecting"), [rxName])
    if (phase === "stopping") return t("hero.stopping")
    if (phase === "missing") return t("hero.missing")
    if (phase === "broken") return t("hero.broken")
    if (phase === "incompatible")
      return t(notice && notice.reason === "legacy_session" ? "hero.legacy_session" : "hero.incompatible")
    if (phase === "external") return t("hero.external")
    if (phase === "unresponsive") return t("hero.unresponsive")
    if (phase === "stale") return t("hero.stale")
    if (phase === "probing") return t("hero.probing")
    if (phase === "checking") return t("hero.checking")
    if (phase === "recovering") return t("hero.recovering")
    if (phase === "ended" && notice)
      return TextSafety.formatArgs(t(notice.titleKey), [rxName])
    if (notice && notice.reason === "not_found")
      return t("hero.not_found")
    if (scanning) return t("hero.scanning")
    if (selection && selection.name)
      return TextSafety.formatArgs(t("hero.selected"), [TextSafety.plainText(selection.name, 120)])
    return t("hero.idle")
  }

  readonly property color heroIconColor: {
    var tone = view && view.heroTone ? view.heroTone : "dim"
    if (tone === "accent") return Commons.Color.accent
    if (tone === "urgent") return Commons.Color.urgent
    return Qt.darker(foreground, 1.5)
  }

  readonly property var receiversHeaderActions: {
    var list = []
    if (view && view.wifiMtlsEnabled) list.push("pairWifi")
    if (!receiversCollapsed) list.push("rescan")
    if (view && view.collapseList) list.push(receiversCollapsed ? "show" : "hide")
    return list
  }

  readonly property var cursorStops: {
    var stops = []
    if (view && view.toggleEnabled)
      stops.push({ id: "header", section: "header", row: 0, subCount: 1 })
    if (notice && Array.isArray(notice.actions) && notice.actions.length > 0)
      stops.push({ id: "notice:" + String(notice.reason || ""), section: "notice", row: 0, subCount: notice.actions.length })
    if (view && view.showSession)
      stops.push({ id: "session", section: "session", row: 0, subCount: 1 })
    if (view && view.showList) {
      if (receiversHeaderActions.length > 0)
        stops.push({ id: "receiversHeader", section: "receiversHeader", row: 0, subCount: receiversHeaderActions.length })
      if (!receiversCollapsed) {
        for (let i = 0; i < receivers.length; i++) {
          const r = receivers[i]
          if (r && !r.ambiguous)
            stops.push({ id: "receiver:" + r.transport + ":" + r.key, section: "receivers", row: i, subCount: 1 })
        }
      }
    }
    if (view && view.showSettings && selection) {
      stops.push({ id: "settingsHeader", section: "settings", row: 0, subCount: 1 })
      if (settingsExpanded) {
        stops.push({ id: "settings:position", section: "settings", row: 1, subCount: 1 })
        stops.push({ id: "settings:scale", section: "settings", row: 2, subCount: settingsBlock.optionCount(2) })
        stops.push({ id: "settings:encoder", section: "settings", row: 3, subCount: settingsBlock.optionCount(3) })
        stops.push({ id: "settings:fps", section: "settings", row: 4, subCount: settingsBlock.optionCount(4) })
        stops.push({ id: "settings:bitrate", section: "settings", row: 5, subCount: settingsBlock.optionCount(5) })
        stops.push({ id: "settings:showCursor", section: "settings", row: 6, subCount: 1 })
      }
    }
    if (showFooterLogs)
      stops.push({ id: "footerLogs", section: "footer", row: 0, subCount: 1 })
    for (let i = 0; i < managedPairs.length; i++)
      stops.push({ id: "trust:" + managedPairs[i].id, section: "trust", row: i, subCount: 3 })
    return stops
  }

  readonly property var activeStop: (cursorActive && cursorIndex >= 0 && cursorIndex < cursorStops.length)
    ? cursorStops[cursorIndex] : null

  function isCursor(section, row) {
    return !!activeStop && activeStop.section === section && activeStop.row === row
  }

  function setCursorTo(section, row, subIndex) {
    for (let i = 0; i < cursorStops.length; i++) {
      if (cursorStops[i].section === section && cursorStops[i].row === row) {
        cursorActive = true
        cursorIndex = i
        cursorStopId = cursorStops[i].id
        cursorSubIndex = Math.max(0, Math.min(subIndex || 0, cursorStops[i].subCount - 1))
        return
      }
    }
  }

  function syncCursorToStops() {
    if (cursorStops.length === 0) {
      cursorActive = false
      cursorIndex = 0
      cursorSubIndex = 0
      cursorStopId = ""
      return
    }
    if (!cursorActive) {
      cursorIndex = 0
      cursorSubIndex = 0
      cursorStopId = cursorStops[0].id
      return
    }
    if (cursorStopId !== "") {
      for (let i = 0; i < cursorStops.length; i++) {
        if (cursorStops[i].id === cursorStopId) {
          cursorIndex = i
          if (cursorSubIndex >= cursorStops[i].subCount)
            cursorSubIndex = Math.max(0, cursorStops[i].subCount - 1)
          if (cursorSubIndex < 0) cursorSubIndex = 0
          return
        }
      }
    }
    // Focused stop disappeared; clear cursor so Enter cannot fire a different control.
    cursorActive = false
    cursorIndex = 0
    cursorSubIndex = 0
    cursorStopId = ""
  }

  function cursorTargetItem() {
    if (!activeStop) return null
    if (activeStop.section === "notice") return conditionNotice
    if (activeStop.section === "session") return sessionBlock
    if (activeStop.section === "receiversHeader") return receiversHeaderRow
    if (activeStop.section === "receivers") return receiverRepeater.itemAt(activeStop.row)
    if (activeStop.section === "settings") return settingsBlock.rowItem(activeStop.row)
    if (activeStop.section === "footer") return footerLogsRow
    if (activeStop.section === "trust") return trustRepeater.itemAt(activeStop.row)
    return null
  }

  function scrollCursorIntoView() {
    if (!cursorActive || !activeStop) return
    if (activeStop.section === "header") {
      if (scrollArea.contentY !== 0) scrollArea.contentY = 0
      return
    }
    const target = cursorTargetItem()
    if (!target || scrollArea.contentHeight <= scrollArea.height) return
    const pos = target.mapToItem(bodyColumn, 0, 0)
    const top = pos.y
    const bottom = top + target.height
    const maxY = Math.max(0, scrollArea.contentHeight - scrollArea.height)
    let nextY = scrollArea.contentY
    if (top < nextY) nextY = top
    else if (bottom > nextY + scrollArea.height) nextY = bottom - scrollArea.height
    nextY = Math.max(0, Math.min(maxY, nextY))
    if (nextY !== scrollArea.contentY) scrollArea.contentY = nextY
  }

  function scheduleScrollIntoView() {
    if (cursorActive) Qt.callLater(scrollCursorIntoView)
  }

  function moveCursor(dx, dy) {
    if (cursorStops.length === 0) return
    if (!cursorActive) {
      cursorActive = true
      cursorIndex = 0
      cursorStopId = cursorStops[0].id
      cursorSubIndex = (cursorStops[0].section === "settings" && cursorStops[0].row >= 2 && cursorStops[0].row <= 5)
        ? settingsBlock.selectedIndexFor(cursorStops[0].row) : 0
      return
    }
    if (dy !== 0) {
      const next = Math.max(0, Math.min(cursorStops.length - 1, cursorIndex + dy))
      cursorIndex = next
      const stop = cursorStops[next]
      cursorStopId = stop.id
      if (stop.section === "settings" && stop.row >= 2 && stop.row <= 5)
        cursorSubIndex = settingsBlock.selectedIndexFor(stop.row)
      else
        cursorSubIndex = 0
      return
    }
    if (dx !== 0 && activeStop && activeStop.subCount > 1) {
      cursorSubIndex = Math.max(0, Math.min(activeStop.subCount - 1, cursorSubIndex + dx))
    }
  }

  function handleNoticeAction(action) {
    if (!service) return
    if (action === "recover") service.recover()
    else if (action === "reconnect") service.requestConnect()
    else if (action === "rescan") service.requestScan()
    else if (action === "stopUnresponsive") service.stopUnresponsive()
    else if (action === "recheck") service.recheck()
    else if (action === "copyCommand" && notice && notice.command) service.copyCommand(notice.command)
    else if (action === "openLogs") service.openLogs()
  }

  function handleToggle() {
    if (!service || !view || !view.toggleEnabled || view.toggleBusy) return
    if (view.toggleChecked) service.requestDisconnect()
    else service.requestConnect()
  }

  function handleReceiversHeaderAction(action) {
    if (action === "rescan" && service) service.requestScan()
    else if (action === "pairWifi" && service) service.startQrPairing()
    else if (action === "show") listExpandedWhileLive = true
    else if (action === "hide") listExpandedWhileLive = false
  }

  function activateCursor() {
    if (!activeStop) return
    if (activeStop.section === "header") {
      handleToggle()
    } else if (activeStop.section === "notice" && notice && notice.actions) {
      const act = notice.actions[cursorSubIndex]
      if (act) handleNoticeAction(act)
    } else if (activeStop.section === "session" || activeStop.section === "footer") {
      if (service) service.openLogs()
    } else if (activeStop.section === "receiversHeader") {
      const hAct = receiversHeaderActions[cursorSubIndex]
      if (hAct) handleReceiversHeaderAction(hAct)
    } else if (activeStop.section === "receivers") {
      const row = receivers[activeStop.row]
      if (!row || row.ambiguous || !service) return
      const isSelected = !!selection && selection.transport === row.transport && selection.key === row.key
      if (row.transport === "wifi" && !row.paired) service.startQrPairing()
      else if (isSelected) {
        if (!isLive && view && view.toggleEnabled) service.requestConnect()
      } else {
        service.selectReceiver(row)
      }
    } else if (activeStop.section === "settings") {
      settingsBlock.activateRow(activeStop.row, cursorSubIndex)
    } else if (activeStop.section === "trust") {
      const editor = cursorTargetItem()
      if (editor) editor.activate(cursorSubIndex)
    }
  }

  onCursorStopsChanged: syncCursorToStops()
  onCursorActiveChanged: scheduleScrollIntoView()
  onCursorIndexChanged: scheduleScrollIntoView()
  onCursorStopIdChanged: scheduleScrollIntoView()
  onScanChanged: refreshScanAge()
  onSessionChanged: {
    retryReceivedMs = Date.now()
    refreshRetryCountdown()
  }
  onOpenedChanged: {
    if (opened) {
      cursorActive = false
      cursorIndex = 0
      cursorSubIndex = 0
      cursorStopId = ""
      refreshScanAge()
      refreshRetryCountdown()
    } else {
      listExpandedWhileLive = false
      if (service && service.pairingState && service.pairingState !== "idle") service.cancelPairing()
    }
  }
  Component.onCompleted: {
    refreshScanAge()
    retryReceivedMs = Date.now()
    refreshRetryCountdown()
  }
  Component.onDestruction: if (pairingOpen && service) service.cancelPairing()

  blocked: settingsBlock.dropdownOpen || pairingOpen
  onMoveRequested: function(dx, dy) { root.moveCursor(dx, dy) }
  // Enter emits both returnRequested and activateRequested in PanelKeyCatcher;
  // handle ONLY activateRequested so Enter never triggers an action twice.
  onActivateRequested: function() { if (root.cursorActive) root.activateCursor() }
  onTabRequested: function(direction) { root.switchPanelRequested(direction) }

  Connections {
    target: settingsBlock
    function onDropdownOpenChanged() {
      if (!settingsBlock.dropdownOpen && root.opened) {
        Qt.callLater(function() {
          if (root.opened) root.forceActiveFocus()
        })
      }
    }
  }

  Timer {
    id: scanAgeTimer
    interval: 5000
    repeat: true
    running: root.opened && !!(root.view && root.view.showList) && !root.receiversCollapsed && !!root.scan
    onTriggered: root.refreshScanAge()
  }

  Timer {
    id: retryTimer
    interval: 1000
    repeat: true
    running: root.opened && root.phase === "attached" && !!root.session && root.session.state === "retrying"
    onRunningChanged: if (running) root.refreshRetryCountdown()
    onTriggered: root.refreshRetryCountdown()
  }

  readonly property real bodyCap: Style.space(480)
  implicitHeight: (pairingOpen ? 0 : headerColumn.implicitHeight)
    + (scrollArea.contentHeight > 0 ? Style.space(10) + Math.min(scrollArea.contentHeight, bodyCap) : 0)

  Column {
    id: headerColumn
    visible: !root.pairingOpen
    anchors.top: parent.top
    anchors.left: parent.left
    anchors.right: parent.right
    spacing: Style.space(8)

    Ui.PanelHero {
      id: hero
      width: parent.width
      foreground: root.foreground
      fontFamily: root.fontFamily
      title: root.view && root.view.wordKey ? root.t(root.view.wordKey) : root.t("panel.title")
      meta: root.heroSubtitle
      iconComponent: Component {
        PlainLabel {
          text: root.view && root.view.glyph ? root.view.glyph : "󰍹"
          color: root.heroIconColor
          font.family: root.fontFamily
          font.pixelSize: Style.font.display
        }
      }
      trailingControl: Component {
        Ui.ToggleSwitch {
          checked: !!(root.view && root.view.toggleChecked)
          busy: !!(root.view && root.view.toggleBusy)
          interactive: !!(root.view && root.view.toggleEnabled)
          opacity: interactive ? 1.0 : 0.4
          hasCursor: root.isCursor("header", 0)
          foreground: root.foreground
          onHovered: function(isHovered) { if (isHovered && interactive) root.setCursorTo("header", 0, 0) }
          onToggled: root.handleToggle()
        }
      }
    }

    ProgressLine {
      id: progressLine
      width: parent.width
      opened: root.opened
      active: root.opened && !!(root.view && root.view.progress)
      foreground: root.foreground
    }
  }

  Flickable {
    id: scrollArea
    anchors.top: root.pairingOpen ? parent.top : headerColumn.bottom
    anchors.topMargin: bodyColumn.implicitHeight > 0 ? Style.space(10) : 0
    anchors.left: parent.left
    anchors.right: parent.right
    anchors.bottom: parent.bottom
    clip: true
    contentWidth: width
    contentHeight: root.pairingOpen ? sheet.implicitHeight : bodyColumn.implicitHeight
    boundsBehavior: Flickable.StopAtBounds
    interactive: contentHeight > height

    ScrollBar.vertical: ScrollBar { policy: ScrollBar.AsNeeded }

    PairingSheet {
      id: sheet
      visible: root.pairingOpen
      width: scrollArea.width
      service: root.service
      strings: root.strings
    }

    Column {
      id: bodyColumn
      visible: !root.pairingOpen
      width: scrollArea.width
      spacing: Style.space(10)

      ConditionNotice {
        id: conditionNotice
        width: parent.width
        notice: root.notice
        backend: root.service ? root.service.backend : null
        strings: root.strings
        foreground: root.foreground
        fontFamily: root.fontFamily
        focusedActionIndex: root.isCursor("notice", 0) ? root.cursorSubIndex : -1
        onActionHovered: function(index, isHovered) { if (isHovered) root.setCursorTo("notice", 0, index) }
        onActionTriggered: function(action) { root.handleNoticeAction(action) }
      }

      Ui.PanelSeparator {
        visible: !!(root.view && root.view.showSession)
        foreground: root.foreground
      }

      SessionBlock {
        id: sessionBlock
        width: parent.width
        visible: !!(root.view && root.view.showSession)
        service: root.service
        view: root.view
        strings: root.strings
        opened: root.opened
        foreground: root.foreground
        fontFamily: root.fontFamily
        logsHasCursor: root.isCursor("session", 0)
        onLogsHovered: function(isHovered) { if (isHovered) root.setCursorTo("session", 0, 0) }
        onOpenLogsRequested: if (root.service) root.service.openLogs()
      }

      Ui.PanelSeparator {
        visible: !!(root.view && root.view.showList)
        foreground: root.foreground
      }

      Column {
        width: parent.width
        visible: !!(root.view && root.view.showList)
        spacing: Style.space(6)

        RowLayout {
          id: receiversHeaderRow
          width: parent.width
          spacing: Style.space(6)

          Ui.PanelSectionHeader {
            text: root.receiversCollapsed
              ? TextSafety.formatArgs(root.tn("receiver.collapsed", root.receivers.length), [Commons.I18n.formatNumber(root.receivers.length)])
              : root.t("receiver.title")
            foreground: root.foreground
            fontFamily: root.fontFamily
          }

          PlainLabel {
            visible: !root.receiversCollapsed && !root.showSkeleton
            text: root.scanAgeText
            color: Qt.darker(root.foreground, 1.5)
            font.family: root.fontFamily
            font.pixelSize: Style.font.caption
            elide: Text.ElideRight
            Layout.fillWidth: true
          }

          Item {
            visible: root.receiversCollapsed || root.showSkeleton
            Layout.fillWidth: true
          }

          Repeater {
            model: root.receiversHeaderActions

            delegate: Ui.Button {
              required property var modelData
              required property int index

              readonly property string actionId: String(modelData)
              text: root.t("action." + actionId)
              iconText: actionId === "rescan" ? "󰍉" : ""
              iconSize: Style.font.iconSmall
              fontFamily: root.fontFamily
              fontSize: Style.font.bodySmall
              horizontalPadding: Style.space(6)
              verticalPadding: Style.space(2)
              foreground: Commons.Color.accent
              hasCursor: root.isCursor("receiversHeader", 0) && root.cursorSubIndex === index
              onHovered: function(isHovered) { if (isHovered) root.setCursorTo("receiversHeader", 0, index) }
              onClicked: root.handleReceiversHeaderAction(actionId)
            }
          }
        }

        Column {
          width: parent.width
          visible: !root.receiversCollapsed
          spacing: Style.space(4)

          PlainLabel {
            width: parent.width
            visible: !!(root.scan && root.scan.errors && root.scan.errors.usb)
            text: TextSafety.formatArgs(root.t("receiver.transport_failed"), [root.t("receiver.usb")])
            color: Qt.darker(root.foreground, 1.4)
            font.family: root.fontFamily
            font.pixelSize: Style.font.caption
            wrapMode: Text.WordWrap
          }

          Repeater {
            model: root.showSkeleton ? 3 : 0

            delegate: Item {
              required property int index
              width: bodyColumn.width
              height: Style.spacing.popupRowHeight

              RowLayout {
                anchors.fill: parent
                anchors.leftMargin: Style.spacing.rowPaddingX
                anchors.rightMargin: Style.spacing.rowPaddingX
                spacing: Style.space(8)

                Rectangle {
                  Layout.preferredWidth: Style.space(16)
                  Layout.preferredHeight: Style.space(10)
                  color: Commons.Util.alpha(root.foreground, 0.06)
                }
                Rectangle {
                  Layout.fillWidth: true
                  Layout.preferredHeight: Style.space(10)
                  color: Commons.Util.alpha(root.foreground, 0.08)
                }
                Rectangle {
                  Layout.preferredWidth: Style.space(52)
                  Layout.preferredHeight: Style.space(10)
                  color: Commons.Util.alpha(root.foreground, 0.05)
                }
              }
            }
          }

          Repeater {
            id: receiverRepeater
            model: root.receivers

            delegate: ReceiverRow {
              required property var modelData
              required property int index

              readonly property bool rowSelected: !!(root.selection
                && root.selection.transport === modelData.transport
                && root.selection.key === modelData.key)

              width: bodyColumn.width
              row: modelData
              selected: rowSelected
               streaming: root.phase === "attached" && !!root.session && root.session.state === "streaming"
                 && !!root.session.receiver && root.session.receiver.transport === modelData.transport
                 && (modelData.transport === "usb" ? root.session.receiver.udid === modelData.usb.udid
                   : modelData.paired && root.session.receiver.install_id === modelData.install_id)
              sameDevice: Model.isSameDevice(modelData, root.receivers)
              lastUsed: root.lastUsedIdentity === (modelData.transport + "/" + modelData.key)
              canConnect: !!(root.view && root.view.toggleEnabled && !root.isLive)
              hasCursor: root.isCursor("receivers", index)
              foreground: root.foreground
              fontFamily: root.fontFamily
              strings: root.strings
              onHovered: function(isHovered) { if (isHovered && !modelData.ambiguous) root.setCursorTo("receivers", index, 0) }
              onSelectRequested: if (root.service && !modelData.ambiguous) root.service.selectReceiver(modelData)
               onConnectRequested: if (root.service && !modelData.ambiguous) root.service.requestConnect()
              onPairRequested: if (root.service) root.service.startQrPairing()
            }
          }

          PlainLabel {
            width: parent.width
            visible: !root.showSkeleton && root.receivers.length === 0
            text: root.t("receiver.empty")
            color: Qt.darker(root.foreground, 1.5)
            font.family: root.fontFamily
            font.pixelSize: Style.font.bodySmall
            wrapMode: Text.WordWrap
          }

          PlainLabel {
            width: parent.width
            visible: !!(root.notice && root.notice.reason === "not_found"
              && root.selection && root.selection.transport === "usb")
            text: TextSafety.formatArgs(root.t("receiver.not_found_detail"), [
              TextSafety.plainText(root.selection && root.selection.name ? root.selection.name : root.t("receiver.generic"), 120)
            ])
            color: Qt.darker(root.foreground, 1.5)
            font.family: root.fontFamily
            font.pixelSize: Style.font.caption
            wrapMode: Text.Wrap
          }
        }
      }

      Ui.PanelSeparator {
        visible: !!(root.view && root.view.showSettings && root.selection)
        foreground: root.foreground
      }

      SettingsBlock {
        id: settingsBlock
        width: parent.width
        visible: !!(root.view && root.view.showSettings && root.selection)
        selection: root.selection
        receiverSettings: root.selectedReceiverSettings
        isLive: root.isLive
        expanded: root.settingsExpanded
        opened: root.opened
        strings: root.strings
        foreground: root.foreground
        fontFamily: root.fontFamily
        cursorRow: root.activeStop && root.activeStop.section === "settings" ? root.activeStop.row : -1
        groupCursorIndex: root.cursorSubIndex
        onToggleExpanded: root.settingsExpanded = !root.settingsExpanded
        onRowHovered: function(row, chipIndex) { root.setCursorTo("settings", row, chipIndex) }
        onSettingChanged: function(patch) {
          if (root.service && root.selection)
            root.service.saveReceiverSettings(root.selection.transport, root.selection.key, patch)
        }
      }

      // Keep offline pairings manageable even if mDNS never finds the iPad.
      Repeater {
        id: trustRepeater
        model: root.managedPairs
        delegate: Column {
          id: trust
          required property int index
          required property var modelData
          function activate(subIndex) {
            if (subIndex === 0) hostField.forceActiveFocus()
            else if (subIndex === 1 && saveHost.enabled) saveHost.clicked()
            else if (subIndex === 2) root.service.revokePairedReceiver(modelData.id)
          }
          width: bodyColumn.width
          spacing: Style.space(4)
          PlainLabel {
            width: parent.width
            wrapMode: Text.Wrap
            text: TextSafety.formatArgs(root.t("pair.manage"), [trust.modelData.name])
          }
          Ui.TextField {
            id: hostField
            width: parent.width
            maximumLength: 255
            text: trust.modelData.manual_host
            placeholderText: root.t("pair.host")
            hasCursor: root.isCursor("trust", trust.index) && root.cursorSubIndex === 0
            onActiveFocusChanged: if (activeFocus) root.setCursorTo("trust", trust.index, 0)
            Keys.onEscapePressed: root.forceActiveFocus()
            onAccepted: {
              if (saveHost.enabled) saveHost.clicked()
              root.forceActiveFocus()
            }
          }
          Row {
            spacing: Style.space(6)
            Ui.Button {
              id: saveHost
              focusable: true
              bordered: true
              enabled: hostField.text !== trust.modelData.manual_host
                && (!hostField.text || !!Model.ipLiteral(hostField.text) || !!Model.socketAddress(hostField.text))
              text: root.t(hostField.text ? "action.saveHost" : "action.clearHost")
              hasCursor: root.isCursor("trust", trust.index) && root.cursorSubIndex === 1
              onHovered: function(hot) { if (hot) root.setCursorTo("trust", trust.index, 1) }
              onClicked: root.service.setPairedManualHost(trust.modelData.id, hostField.text || "clear")
            }
            Ui.Button {
              focusable: true
              text: root.t("action.unpair")
              hasCursor: root.isCursor("trust", trust.index) && root.cursorSubIndex === 2
              onHovered: function(hot) { if (hot) root.setCursorTo("trust", trust.index, 2) }
              onClicked: root.service.revokePairedReceiver(trust.modelData.id)
            }
          }
        }
      }

      RowLayout {
        id: footerLogsRow
        width: parent.width
        visible: root.showFooterLogs

        Item { Layout.fillWidth: true }

        Ui.Button {
          text: root.t("action.openLogs")
          bordered: true
          foreground: root.foreground
          fontFamily: root.fontFamily
          fontSize: Style.font.bodySmall
          horizontalPadding: Style.space(9)
          verticalPadding: Style.space(3)
          hasCursor: root.isCursor("footer", 0)
          onHovered: function(isHovered) { if (isHovered) root.setCursorTo("footer", 0, 0) }
          onClicked: if (root.service) root.service.openLogs()
        }
      }
    }
  }
}
