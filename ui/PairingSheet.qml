pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import qs.Commons as Commons
import qs.Ui as Ui
import "../lib/Model.js" as Model
import "../lib/TextSafety.js" as TextSafety

ColumnLayout {
  id: root
  required property var service
  required property var strings
  readonly property string stage: service ? service.pairingState || "idle" : "idle"
  readonly property var matrix: service && service.pairingQrMatrix || []
  property bool manual: false
  property double now: 0
  readonly property int seconds: service && service.pairingExpiresMs
    ? Math.max(0, Math.ceil((service.pairingExpiresMs - now) / 1000)) : 0
  spacing: Commons.Style.space(8)

  function t(key) { return strings ? strings.t(key) : key }
  onVisibleChanged: {
    manual = false
    address.clear()
    if (visible) cancel.forceActiveFocus()
  }
  Keys.onEscapePressed: service.cancelPairing()

  Timer {
    running: root.visible && (root.stage === "qr" || root.stage === "candidate")
    repeat: true
    triggeredOnStart: true
    interval: 500
    onTriggered: root.now = Date.now()
  }

  PlainLabel {
    Layout.fillWidth: true
    font.bold: true
    text: root.t("action.pairWifi")
  }
  PlainLabel {
    Layout.fillWidth: true
    wrapMode: Text.Wrap
    text: root.t("pair." + (root.stage === "error" ? root.service.pairingError : root.stage))
  }
  Canvas {
    id: qr
    objectName: "pairingCode"
    visible: root.stage === "qr" && root.matrix.length > 0
    readonly property int modules: root.matrix.length + 8
    readonly property int scalePx: Math.max(1, Math.floor(Math.min(root.width, Commons.Style.space(240)) / modules))
    Layout.preferredWidth: modules * scalePx
    Layout.preferredHeight: modules * scalePx
    Layout.alignment: Qt.AlignHCenter
    smooth: false
    readonly property color fg: Commons.Color.popups.text
    readonly property color bg: Commons.Color.popups.background
    onFgChanged: requestPaint()
    onBgChanged: requestPaint()
    onVisibleChanged: requestPaint()
    Connections {
      target: root
      function onMatrixChanged() { qr.requestPaint() }
    }
    onPaint: {
      const ctx = getContext("2d")
      // Place dark modules on the lighter theme color in both light and dark themes.
      const fgLighter = fg.hslLightness > bg.hslLightness
      ctx.fillStyle = fgLighter ? fg : bg
      ctx.fillRect(0, 0, width, height)
      ctx.fillStyle = fgLighter ? bg : fg
      const rows = root.matrix
      for (let y = 0; y < rows.length; ++y) {
        for (let x = 0; x < rows.length; ++x) {
          if (rows[y][x]) ctx.fillRect((4 + x) * scalePx, (4 + y) * scalePx, scalePx, scalePx)
        }
      }
    }
  }
  PlainLabel {
    visible: root.stage === "qr"
    text: TextSafety.formatArgs(root.t("pair.sender"), [root.service && root.service.pairingSenderFpShort])
  }
  PlainLabel {
    Layout.fillWidth: true
    visible: root.stage === "candidate" || root.stage === "confirming"
    wrapMode: Text.Wrap
    font.bold: true
    text: root.service && root.service.pairingCandidate
      ? TextSafety.formatArgs(root.t("pair.peer"), [root.service.pairingCandidate.name, root.service.pairingCandidate.peer_fp_short]) : ""
  }
  PlainLabel {
    visible: root.stage === "qr" || root.stage === "candidate"
    text: TextSafety.formatArgs(root.t("pair.expires"), [Commons.I18n.formatNumber(root.seconds)])
  }
  Ui.Button {
    id: copyUri
    objectName: "copyPairingUriButton"
    visible: root.stage === "qr" && !!(root.service && root.service.pairingHasUri)
    focusable: true
    bordered: true
    enabled: root.seconds > 0
    text: root.t(root.service && root.service.pairingUriCopied ? "action.copied" : "action.copyPairingUri")
    onClicked: if (root.service) root.service.copyPairingUri()
  }
  Ui.Button {
    id: manualToggle
    objectName: "manualDialToggle"
    visible: root.stage === "qr"
    focusable: true
    text: root.t("pair.manual")
    onClicked: {
      root.manual = !root.manual
      if (root.manual) address.forceActiveFocus()
    }
  }
  PlainLabel {
    id: manualHint
    objectName: "manualDialHint"
    Layout.fillWidth: true
    visible: root.stage === "qr" && root.manual
    wrapMode: Text.Wrap
    font.pixelSize: Commons.Style.font.caption
    color: Qt.darker(Commons.Color.popups.text, 1.4)
    text: root.t("pair.manualHint")
  }
  RowLayout {
    visible: root.stage === "qr" && root.manual
    Layout.fillWidth: true
    Ui.TextField {
      id: address
      Layout.fillWidth: true
      maximumLength: 64
      placeholderText: root.t("pair.address")
      onAccepted: if (dial.enabled) dial.clicked()
    }
    Ui.Button {
      id: dial
      focusable: true
      enabled: root.seconds > 0 && !!Model.socketAddress(address.text)
      text: root.t("action.dial")
      onClicked: root.service.dialManualPairing(address.text)
    }
  }
  RowLayout {
    Ui.Button {
      visible: root.stage === "candidate"
      focusable: true
      bordered: true
      enabled: root.seconds > 0
      text: root.t("action.confirm")
      onClicked: root.service.confirmPairing()
    }
    Ui.Button {
      id: cancel
      focusable: true
      text: root.t(root.stage === "done" || root.stage === "error" ? "action.close" : "action.cancel")
      onClicked: root.service.cancelPairing()
    }
  }
}
