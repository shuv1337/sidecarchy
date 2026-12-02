pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import qs.Ui as Ui
import qs.Commons
import qs.Commons as Commons
import "../lib/Model.js" as Model
import "../lib/TextSafety.js" as TextSafety

Ui.BorderSurface {
  id: root

  property var notice: null
  property var backend: null
  property var strings: null
  property color foreground: Commons.Color.popups.text
  property string fontFamily: Style.font.family
  property int focusedActionIndex: -1

  signal actionTriggered(string action)
  signal actionHovered(int index, bool isHovered)

  readonly property bool urgent: !!notice && notice.tone === "urgent"
  readonly property var actions: notice && Array.isArray(notice.actions) ? notice.actions : []
  readonly property string glyph: {
    if (!notice) return "󰀦"
    if (notice.reason === "external") return "󰌾"
    if (notice.reason === "recovered") return "󰄬"
    if (notice.titleKey && notice.titleKey.indexOf("end.") === 0) return "󰅙"
    return "󰀦"
  }

  function t(key) {
    return strings ? strings.t(key) : key
  }

  readonly property string bodyArg: {
    if (!notice) return ""
    if (notice.reason === "stale" || notice.reason === "not_found")
      return TextSafety.plainText(notice.detail || "", 120)
    return TextSafety.plainText(notice.name || t("receiver.generic"), 120)
  }

  readonly property string titleText: notice
    ? TextSafety.formatArgs(t(notice.titleKey), [bodyArg]) : ""

  readonly property string bodyText: notice
    ? TextSafety.formatArgs(t(notice.bodyKey), [bodyArg]) : ""

  readonly property string versionLine: {
    if (!notice || notice.reason !== "incompatible" || !backend || !backend.hello
        || Model.protocolCompatible(backend.hello)) return ""
    var needed = Model.MIN_PROTO === Model.MAX_PROTO
      ? Commons.I18n.formatNumber(Model.MIN_PROTO)
      : Commons.I18n.formatNumber(Model.MIN_PROTO) + "–" + Commons.I18n.formatNumber(Model.MAX_PROTO)
    return TextSafety.formatArgs(t("notice.incompatible.versions"), [
      TextSafety.plainText(backend.hello.backend_version || "", 64),
      Commons.I18n.formatNumber(backend.hello.proto),
      needed
    ])
  }

  readonly property string detailLine: {
    if (!notice || !notice.detail) return ""
    if (notice.reason === "stale" || notice.reason === "not_found") return ""
    return TextSafety.plainText(notice.detail, 200)
  }

  readonly property string commandText: notice && notice.command
    ? TextSafety.plainText(notice.command, 260) : ""

  visible: !!notice
  implicitHeight: visible ? contentRow.implicitHeight + Style.space(20) : 0
  radius: Style.cornerRadius
  color: Style.normalFillFor(foreground, Commons.Color.accent, Commons.Color.urgent)
  borderSpec: urgent
    ? Border.flat(Commons.Util.alpha(Commons.Color.urgent, 0.55), Style.normalBorderWidth)
    : Border.controlSpec("normal", foreground, Commons.Color.accent)

  RowLayout {
    id: contentRow
    anchors.left: parent.left
    anchors.right: parent.right
    anchors.verticalCenter: parent.verticalCenter
    anchors.leftMargin: Style.space(10)
    anchors.rightMargin: Style.space(10)
    spacing: Style.space(10)

    PlainLabel {
      Layout.alignment: Qt.AlignTop
      Layout.topMargin: Style.space(1)
      text: root.glyph
      color: root.urgent ? Commons.Color.urgent : Qt.darker(root.foreground, 1.4)
      font.family: root.fontFamily
      font.pixelSize: Style.font.heading
    }

    ColumnLayout {
      Layout.fillWidth: true
      spacing: Style.space(4)

      PlainLabel {
        Layout.fillWidth: true
        text: root.titleText
        color: root.foreground
        font.family: root.fontFamily
        font.pixelSize: Style.font.body
        font.bold: true
        wrapMode: Text.Wrap
      }

      PlainLabel {
        Layout.fillWidth: true
        visible: text !== ""
        text: root.bodyText
        color: Qt.darker(root.foreground, 1.4)
        font.family: root.fontFamily
        font.pixelSize: Style.font.bodySmall
        wrapMode: Text.Wrap
      }

      PlainLabel {
        Layout.fillWidth: true
        visible: text !== ""
        text: root.versionLine
        color: root.urgent ? Commons.Color.urgent : Qt.darker(root.foreground, 1.4)
        font.family: root.fontFamily
        font.pixelSize: Style.font.bodySmall
        wrapMode: Text.Wrap
      }

      PlainLabel {
        Layout.fillWidth: true
        visible: text !== ""
        text: root.detailLine
        color: root.urgent ? Commons.Color.urgent : Qt.darker(root.foreground, 1.5)
        font.family: root.fontFamily
        font.pixelSize: Style.font.caption
        wrapMode: Text.Wrap
      }

      Ui.BorderSurface {
        Layout.fillWidth: true
        Layout.topMargin: Style.space(2)
        visible: root.commandText !== ""
        implicitHeight: commandLabel.implicitHeight + Style.space(10)
        radius: Style.cornerRadius
        color: Commons.Util.alpha(Commons.Color.background, 0.55)
        borderSpec: Border.controlSpec("normal", root.foreground, Commons.Color.accent)

        PlainLabel {
          id: commandLabel
          anchors.left: parent.left
          anchors.right: parent.right
          anchors.verticalCenter: parent.verticalCenter
          anchors.leftMargin: Style.space(8)
          anchors.rightMargin: Style.space(8)
          text: root.commandText
          color: root.foreground
          font.family: root.fontFamily
          font.pixelSize: Style.font.caption
          wrapMode: Text.Wrap
        }
      }

      Flow {
        Layout.fillWidth: true
        Layout.topMargin: Style.space(4)
        visible: root.actions.length > 0
        spacing: Style.space(6)

        Repeater {
          model: root.actions

          delegate: Ui.Button {
            id: actionBtn
            required property var modelData
            required property int index

            readonly property string actionId: String(modelData)
            readonly property bool isDanger: actionId === "stopUnresponsive"
            readonly property bool isPrimary: index === 0 && (actionId === "recover" || actionId === "reconnect"
              || actionId === "rescan" || actionId === "recheck")

            text: root.t("action." + actionId)
            bordered: true
            fontFamily: root.fontFamily
            fontSize: Style.font.bodySmall
            horizontalPadding: Style.space(9)
            verticalPadding: Style.space(3)
            foreground: isDanger ? Commons.Color.urgent : (isPrimary ? Commons.Color.accent : root.foreground)
            accent: isDanger ? Commons.Color.urgent : Commons.Color.accent
            hasCursor: root.focusedActionIndex === index
            onHovered: function(isHovered) { root.actionHovered(index, isHovered) }
            onClicked: root.actionTriggered(actionId)
          }
        }
      }
    }
  }
}
