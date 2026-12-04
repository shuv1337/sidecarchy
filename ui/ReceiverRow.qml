pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import qs.Ui as Ui
import qs.Commons
import qs.Commons as Commons
import "../lib/TextSafety.js" as TextSafety

Ui.CursorSurface {
  id: root

  property var row: null
  property bool selected: false
  property bool streaming: false
  property bool sameDevice: false
  property bool lastUsed: false
  property bool canConnect: false
  property var strings: null
  property string fontFamily: Style.font.family

  signal selectRequested()
  signal connectRequested()
  signal pairRequested()
  signal hovered(bool isHovered)

  function t(key) {
    return strings ? strings.t(key) : key
  }

  readonly property bool isUsb: !!row && row.transport === "usb"
  readonly property bool needsPair: !!row && !isUsb && !row.paired
  readonly property string transportGlyph: isUsb ? "󰕓" : "󰖩"
  readonly property string endpointText: {
    if (!row) return ""
    if (isUsb && row.usb && row.usb.udid) return TextSafety.plainText(row.usb.udid, 128)
    if (!isUsb && row.wifi && row.wifi.address) return TextSafety.plainText(row.wifi.address, 255)
    return ""
  }
  readonly property string displayName: {
    if (!row) return ""
    return TextSafety.plainText(row.name || endpointText || row.key || "", 120)
  }
  readonly property string tooltipDetail: {
    if (!endpointText) return ""
    var transportLabel = t(isUsb ? "receiver.usb" : "receiver.wifi")
    return TextSafety.formatArgs(t("receiver.tooltip"), [transportLabel, endpointText])
  }
  readonly property bool unverified: !!row && !row.install_id
  readonly property bool ambiguous: !!(row && row.ambiguous)

  current: selected
  implicitHeight: Math.max(Style.spacing.popupRowHeight, rowLayout.implicitHeight + Style.space(4))

  MouseArea {
    id: rowMouse
    anchors.fill: parent
    hoverEnabled: true
    cursorShape: root.ambiguous ? Qt.ArrowCursor : Qt.PointingHandCursor
    onContainsMouseChanged: if (!root.ambiguous) root.hovered(containsMouse)
    onClicked: {
      if (root.ambiguous || root.streaming) return
      if (root.needsPair) root.pairRequested()
      else if (root.selected) {
        if (root.canConnect) root.connectRequested()
      } else {
        root.selectRequested()
      }
    }
  }

  Ui.PanelToolTip {
    visible: rowMouse.containsMouse && root.tooltipDetail !== ""
    text: TextSafety.hostText(root.tooltipDetail, 200)
    fontFamily: root.fontFamily
  }

  RowLayout {
    id: rowLayout
    anchors.left: parent.left
    anchors.right: parent.right
    anchors.verticalCenter: parent.verticalCenter
    anchors.leftMargin: Style.spacing.rowPaddingX
    anchors.rightMargin: Style.spacing.rowPaddingX
    spacing: Style.space(6)

    PlainLabel {
      text: root.transportGlyph
      color: Qt.darker(root.foreground, 1.4)
      font.family: root.fontFamily
      font.pixelSize: Style.font.body
      Layout.alignment: Qt.AlignVCenter
    }

    PlainLabel {
      Layout.fillWidth: true
      Layout.minimumWidth: Style.space(64)
      text: root.displayName
      color: root.foreground
      font.family: root.fontFamily
      font.pixelSize: Style.font.body
      elide: Text.ElideRight
      Layout.alignment: Qt.AlignVCenter
    }

    Ui.BorderSurface {
      visible: root.lastUsed
      implicitWidth: lastUsedLabel.implicitWidth + Style.space(8)
      implicitHeight: lastUsedLabel.implicitHeight + Style.space(2)
      radius: Style.cornerRadius
      color: "transparent"
      borderSpec: Border.flat(Commons.Util.alpha(root.foreground, 0.22), 1)
      Layout.alignment: Qt.AlignVCenter

      PlainLabel {
        id: lastUsedLabel
        anchors.centerIn: parent
        text: root.t("receiver.last_used")
        color: Qt.darker(root.foreground, 1.4)
        font.family: root.fontFamily
        font.pixelSize: Style.font.caption
      }
    }

    PlainLabel {
      visible: !root.isUsb && !root.needsPair
      text: root.t("receiver.wifi_paired")
      font.pixelSize: Style.font.caption
    }

    Ui.BorderSurface {
      visible: root.sameDevice
      implicitWidth: sameLabel.implicitWidth + Style.space(8)
      implicitHeight: sameLabel.implicitHeight + Style.space(2)
      radius: Style.cornerRadius
      color: "transparent"
      borderSpec: Border.flat(Commons.Util.alpha(root.foreground, 0.22), 1)
      Layout.alignment: Qt.AlignVCenter

      PlainLabel {
        id: sameLabel
        anchors.centerIn: parent
        text: root.t("receiver.same_device")
        color: Qt.darker(root.foreground, 1.4)
        font.family: root.fontFamily
        font.pixelSize: Style.font.caption
      }
    }

    Ui.BorderSurface {
      visible: root.unverified
      implicitWidth: unverifiedLabel.implicitWidth + Style.space(8)
      implicitHeight: unverifiedLabel.implicitHeight + Style.space(2)
      radius: Style.cornerRadius
      color: "transparent"
      borderSpec: Border.flat(Commons.Util.alpha(root.foreground, 0.35), 1)
      Layout.alignment: Qt.AlignVCenter

      PlainLabel {
        id: unverifiedLabel
        anchors.centerIn: parent
        text: "󰋗 " + root.t("receiver.unverified")
        color: root.foreground
        font.family: root.fontFamily
        font.pixelSize: Style.font.caption
      }
    }

    Ui.BorderSurface {
      visible: root.ambiguous
      implicitWidth: ambiguousLabel.implicitWidth + Style.space(8)
      implicitHeight: ambiguousLabel.implicitHeight + Style.space(2)
      radius: Style.cornerRadius
      color: "transparent"
      borderSpec: Border.flat(Commons.Util.alpha(Commons.Color.urgent, 0.55), 1)
      Layout.alignment: Qt.AlignVCenter

      PlainLabel {
        id: ambiguousLabel
        anchors.centerIn: parent
        text: root.t("receiver.ambiguous")
        color: Commons.Color.urgent
        font.family: root.fontFamily
        font.pixelSize: Style.font.caption
      }
    }

    PlainLabel {
      visible: root.streaming
      text: "󰄬"
      color: Commons.Color.accent
      font.family: root.fontFamily
      font.pixelSize: Style.font.body
      Layout.alignment: Qt.AlignVCenter
    }

    Ui.Button {
      visible: !root.streaming && root.selected && !root.needsPair
      text: root.t("action.connect")
      bordered: true
      enabled: root.canConnect && !root.ambiguous
      opacity: enabled ? 1.0 : 0.45
      foreground: Commons.Color.accent
      fontFamily: root.fontFamily
      fontSize: Style.font.caption
      horizontalPadding: Style.space(7)
      verticalPadding: Style.space(2)
      Layout.alignment: Qt.AlignVCenter
      onHovered: function(isHovered) { if (isHovered && !root.ambiguous) root.hovered(true) }
      onClicked: if (!root.ambiguous) root.connectRequested()
    }

    Ui.Button {
      visible: root.needsPair || (!root.streaming && !root.selected)
      text: root.t(root.needsPair ? "action.pair" : "action.select")
      bordered: true
      enabled: !root.ambiguous
      opacity: enabled ? 1.0 : 0.45
      foreground: root.foreground
      fontFamily: root.fontFamily
      fontSize: Style.font.caption
      horizontalPadding: Style.space(7)
      verticalPadding: Style.space(2)
      Layout.alignment: Qt.AlignVCenter
      onHovered: function(isHovered) { if (isHovered && !root.ambiguous) root.hovered(true) }
      onClicked: if (!root.ambiguous) {
        if (root.needsPair) root.pairRequested()
        else root.selectRequested()
      }
    }
  }
}
