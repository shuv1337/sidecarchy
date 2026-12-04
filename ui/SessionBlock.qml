pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import qs.Ui as Ui
import qs.Commons
import qs.Commons as Commons
import "../lib/TextSafety.js" as TextSafety

ColumnLayout {
  id: root

  property var service: null
  property var view: ({})
  property var strings: null
  property bool opened: false
  property color foreground: Commons.Color.popups.text
  property string fontFamily: Style.font.family
  property bool logsHasCursor: false

  signal openLogsRequested()
  signal logsHovered(bool isHovered)

  readonly property var session: service ? service.session : null
  readonly property double startedMs: service ? service.sessionStartedMs : 0
  property int elapsedSeconds: 0

  function t(key) {
    return strings ? strings.t(key) : key
  }

  function refreshElapsed() {
    elapsedSeconds = startedMs > 0 ? Math.max(0, Math.floor((Date.now() - startedMs) / 1000)) : 0
  }

  function padTwo(n) {
    var zero = Commons.I18n.formatNumber(0)
    var num = Commons.I18n.formatNumber(n)
    return n < 10 ? zero + num : num
  }

  function formatDuration(total) {
    var sec = Math.max(0, Math.floor(total))
    var hrs = Math.floor(sec / 3600)
    var mins = Math.floor((sec % 3600) / 60)
    var rem = sec % 60
    if (hrs > 0) return Commons.I18n.formatNumber(hrs) + ":" + padTwo(mins) + ":" + padTwo(rem)
    return Commons.I18n.formatNumber(mins) + ":" + padTwo(rem)
  }

  readonly property string stateText: {
    if (session && session.state === "retrying" && session.attempt != null)
      return TextSafety.formatArgs(t("session.retrying_attempt"), [Commons.I18n.formatNumber(session.attempt)])
    return view && view.wordKey ? t(view.wordKey) : t("session.unknown")
  }

  readonly property string receiverText: {
    var rx = session ? session.receiver : null
    if (!rx) {
      const sel = service ? service.selection : null
      return sel && sel.name ? TextSafety.plainText(sel.name, 120) : t("session.unknown")
    }
    var parts = []
    var name = TextSafety.plainText(rx.name || "", 120)
    if (name) parts.push(name)
    if (rx.transport === "wifi") parts.push(t("receiver.wifi"))
    else if (rx.transport === "usb") parts.push(t("receiver.usb"))
    if (rx.address) parts.push(TextSafety.plainText(rx.address, 120))
    if (view && view.verified) parts.push(t("session.verified"))
    else parts.push((view && view.identityGlyph ? view.identityGlyph + " " : "") + t("session.unverified"))
    return parts.join(" ·\u00a0")
  }

  readonly property string outputText: {
    if (session && session.state === "sleeping") return t("session.output_removed")
    var out = session ? session.output : null
    if (!out) return t("session.unknown")
    var geom = TextSafety.formatArgs(t("session.output_geometry"), [
      Commons.I18n.formatNumber(out.width),
      Commons.I18n.formatNumber(out.height),
      Commons.I18n.formatNumber(out.scale)
    ])
    var pos = TextSafety.formatArgs(t("session.output_position"), [
      Commons.I18n.formatNumber(out.position.x),
      Commons.I18n.formatNumber(out.position.y)
    ])
    return [TextSafety.plainText(out.name, 120), geom, pos].join(" ·\u00a0")
  }

  readonly property string encoderText: {
    if (session && (session.state === "sleeping" || session.state === "retrying"))
      return t("session.paused")
    var enc = session ? session.encoder : null
    var parts = []
    if (enc && enc.backend) parts.push(TextSafety.plainText(enc.backend, 64))
    if (enc && enc.fps_target != null)
      parts.push(TextSafety.formatArgs(t("session.fps_target"), [Commons.I18n.formatNumber(enc.fps_target)]))
    if (enc && enc.bitrate != null) {
      const mbps = enc.bitrate / 1000000
      parts.push(TextSafety.formatArgs(t("session.bitrate"), [Commons.I18n.formatNumber(mbps, mbps % 1 === 0 ? 0 : 1)]))
    }
    const summary = parts.join(" ·\u00a0")
    if (view && view.fps != null && view.fpsWordKey) {
      const decimals = view.fpsWordKey === "session.fps_delivered" ? 1 : 0
      const measured = TextSafety.formatArgs(t(view.fpsWordKey), [Commons.I18n.formatNumber(view.fps, decimals)])
      return summary ? summary + "\n" + measured : measured
    }
    return summary || t("session.unknown")
  }

  readonly property string sinceText: startedMs > 0 ? formatDuration(elapsedSeconds) : t("session.unknown")

  onStartedMsChanged: refreshElapsed()
  onOpenedChanged: if (opened) refreshElapsed()
  Component.onCompleted: refreshElapsed()

  Timer {
    id: elapsedTimer
    interval: 1000
    repeat: true
    running: root.visible && root.opened && root.startedMs > 0
    onRunningChanged: if (running) root.refreshElapsed()
    onTriggered: root.refreshElapsed()
  }

  spacing: Style.space(6)

  RowLayout {
    Layout.fillWidth: true
    spacing: Style.space(8)

    Ui.PanelSectionHeader {
      text: root.t("session.title")
      foreground: root.foreground
      fontFamily: root.fontFamily
    }

    Item { Layout.fillWidth: true }

    Ui.Button {
      text: root.t("action.openLogs")
      fontFamily: root.fontFamily
      fontSize: Style.font.bodySmall
      horizontalPadding: Style.space(6)
      verticalPadding: Style.space(2)
      foreground: Commons.Color.accent
      hasCursor: root.logsHasCursor
      onHovered: function(isHovered) { root.logsHovered(isHovered) }
      onClicked: root.openLogsRequested()
    }
  }

  GridLayout {
    Layout.fillWidth: true
    columns: 2
    columnSpacing: Style.space(12)
    rowSpacing: Style.space(3)

    PlainLabel {
      objectName: "liveSecurityBadge"
      Layout.columnSpan: 2
      visible: !!(root.view && root.view.liveSecurityMode)
      color: root.foreground
      text: !visible ? "" : root.view.liveSecurityMode === "tls13-mtls"
        ? TextSafety.formatArgs(root.t("session.tls"), [root.view.livePeerFpShort]) : root.t("session.usb")
    }

    PlainLabel {
      text: root.t("session.state")
      color: Qt.darker(root.foreground, 1.4)
      font.family: root.fontFamily
      font.pixelSize: Style.font.bodySmall
      Layout.alignment: Qt.AlignTop
    }
    PlainLabel {
      Layout.fillWidth: true
      text: root.stateText
      color: root.foreground
      font.family: root.fontFamily
      font.pixelSize: Style.font.bodySmall
      wrapMode: Text.WordWrap
    }

    PlainLabel {
      text: root.t("session.receiver")
      color: Qt.darker(root.foreground, 1.4)
      font.family: root.fontFamily
      font.pixelSize: Style.font.bodySmall
      Layout.alignment: Qt.AlignTop
    }
    PlainLabel {
      Layout.fillWidth: true
      text: root.receiverText
      color: root.foreground
      font.family: root.fontFamily
      font.pixelSize: Style.font.bodySmall
      wrapMode: Text.Wrap
    }

    PlainLabel {
      text: root.t("session.output")
      color: Qt.darker(root.foreground, 1.4)
      font.family: root.fontFamily
      font.pixelSize: Style.font.bodySmall
      Layout.alignment: Qt.AlignTop
    }
    PlainLabel {
      Layout.fillWidth: true
      text: root.outputText
      color: root.foreground
      font.family: root.fontFamily
      font.pixelSize: Style.font.bodySmall
      wrapMode: Text.Wrap
    }

    PlainLabel {
      text: root.t("session.encoder")
      color: Qt.darker(root.foreground, 1.4)
      font.family: root.fontFamily
      font.pixelSize: Style.font.bodySmall
      Layout.alignment: Qt.AlignTop
    }
    PlainLabel {
      Layout.fillWidth: true
      text: root.encoderText
      color: root.foreground
      font.family: root.fontFamily
      font.pixelSize: Style.font.bodySmall
      wrapMode: Text.Wrap
    }

    PlainLabel {
      text: root.t("session.since")
      color: Qt.darker(root.foreground, 1.4)
      font.family: root.fontFamily
      font.pixelSize: Style.font.bodySmall
      Layout.alignment: Qt.AlignTop
    }
    PlainLabel {
      Layout.fillWidth: true
      text: root.sinceText
      color: root.foreground
      font.family: root.fontFamily
      font.pixelSize: Style.font.bodySmall
    }
  }
}
