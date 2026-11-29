pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Layouts
import qs.Ui as Ui
import qs.Commons
import qs.Commons as Commons
import "../lib/TextSafety.js" as TextSafety

ColumnLayout {
  id: root

  property var selection: null
  property var receiverSettings: ({ position: "auto", scale: "auto", encoder: "auto", fps: 30, bitrate: "auto", showCursor: true })
  property bool isLive: false
  property bool expanded: false
  property bool opened: false
  property var strings: null
  property color foreground: Commons.Color.popups.text
  property string fontFamily: Style.font.family
  property int cursorRow: -1
  property int groupCursorIndex: 0

  readonly property bool dropdownOpen: positionDropdown.popupOpen
  readonly property string currentPositionValue: positionDropdown.value

  signal toggleExpanded()
  signal settingChanged(var patch)
  signal rowHovered(int row, int chipIndex)

  function t(key) {
    return strings ? strings.t(key) : key
  }

  function syncDropdownValue() {
    const wanted = String(receiverSettings && receiverSettings.position ? receiverSettings.position : "auto")
    if (positionDropdown.value !== wanted) positionDropdown.value = wanted
  }

  function rowItem(row) {
    if (row === 0) return settingsHeaderSurface
    if (row === 1) return positionRowItem
    if (row === 2) return scaleRowItem
    if (row === 3) return encoderRowItem
    if (row === 4) return fpsRowItem
    if (row === 5) return bitrateRowItem
    if (row === 6) return cursorRowItem
    return null
  }

  // For automated tests and keyboard helpers to select a dropdown option cleanly.
  function selectPosition(value) {
    positionDropdown.value = String(value)
    positionDropdown.changed(String(value))
  }

  onOpenedChanged: if (!opened) positionDropdown.close()
  onReceiverSettingsChanged: syncDropdownValue()
  onSelectionChanged: syncDropdownValue()

  readonly property var positionOptions: [
    { value: "auto", label: t("settings.auto") },
    { value: "left", label: t("settings.left") },
    { value: "right", label: t("settings.right") },
    { value: "above", label: t("settings.above") },
    { value: "below", label: t("settings.below") }
  ]

  readonly property var scaleOptions: [
    { value: "auto", label: t("settings.auto") },
    { value: "1", label: TextSafety.formatArgs(t("settings.scale_value"), [Commons.I18n.formatNumber(1)]) },
    { value: "2", label: TextSafety.formatArgs(t("settings.scale_value"), [Commons.I18n.formatNumber(2)]) }
  ]

  readonly property var encoderOptions: [
    { value: "auto", label: t("settings.auto") },
    { value: "nvenc", label: t("settings.nvenc") },
    { value: "x264", label: t("settings.x264") }
  ]

  readonly property var fpsOptions: [
    { value: "15", label: Commons.I18n.formatNumber(15) },
    { value: "24", label: Commons.I18n.formatNumber(24) },
    { value: "30", label: Commons.I18n.formatNumber(30) },
    { value: "45", label: Commons.I18n.formatNumber(45) },
    { value: "60", label: Commons.I18n.formatNumber(60) }
  ]

  readonly property var bitrateOptions: [
    { value: "auto", label: t("settings.auto") },
    { value: "8000000", label: Commons.I18n.formatNumber(8) },
    { value: "12000000", label: Commons.I18n.formatNumber(12) },
    { value: "18000000", label: Commons.I18n.formatNumber(18) }
  ]

  function optionCount(row) {
    if (row === 2) return scaleOptions.length
    if (row === 3) return encoderOptions.length
    if (row === 4) return fpsOptions.length
    if (row === 5) return bitrateOptions.length
    return 1
  }

  function selectedIndexFor(row) {
    var list = row === 2 ? scaleOptions : row === 3 ? encoderOptions : row === 4 ? fpsOptions : row === 5 ? bitrateOptions : null
    if (!list) return 0
    var current = row === 2 ? String(receiverSettings.scale)
      : row === 3 ? String(receiverSettings.encoder)
      : row === 4 ? String(receiverSettings.fps)
      : String(receiverSettings.bitrate)
    for (let i = 0; i < list.length; i++) {
      if (list[i].value === current) return i
    }
    return 0
  }

  function activateRow(row, chipIndex) {
    if (row === 0) {
      root.toggleExpanded()
    } else if (row === 1) {
      positionDropdown.toggle()
    } else if (row === 2 && chipIndex >= 0 && chipIndex < scaleOptions.length) {
      const sv = scaleOptions[chipIndex].value
      root.settingChanged({ scale: sv === "auto" ? "auto" : Number(sv) })
    } else if (row === 3 && chipIndex >= 0 && chipIndex < encoderOptions.length) {
      root.settingChanged({ encoder: encoderOptions[chipIndex].value })
    } else if (row === 4 && chipIndex >= 0 && chipIndex < fpsOptions.length) {
      root.settingChanged({ fps: Number(fpsOptions[chipIndex].value) })
    } else if (row === 5 && chipIndex >= 0 && chipIndex < bitrateOptions.length) {
      const bv = bitrateOptions[chipIndex].value
      root.settingChanged({ bitrate: bv === "auto" ? "auto" : Number(bv) })
    } else if (row === 6) {
      root.settingChanged({ showCursor: !(root.receiverSettings.showCursor !== false) })
    }
  }

  readonly property string headerLabel: {
    var name = selection && selection.name ? TextSafety.plainText(selection.name, 120) : ""
    if (!name && selection && selection.key) name = TextSafety.plainText(selection.key, 120)
    var label = name ? TextSafety.formatArgs(t("settings.for_receiver"), [name]) : t("settings.title")
    return TextSafety.hostText(label, 120)
  }

  spacing: Style.space(6)

  Ui.CursorSurface {
    id: settingsHeaderSurface
    Layout.fillWidth: true
    implicitHeight: Math.max(Style.spacing.popupRowHeight, headerRow.implicitHeight + Style.space(4))
    foreground: root.foreground
    hasCursor: root.cursorRow === 0

    RowLayout {
      id: headerRow
      anchors.left: parent.left
      anchors.right: parent.right
      anchors.verticalCenter: parent.verticalCenter
      anchors.leftMargin: Style.space(4)
      anchors.rightMargin: Style.space(4)
      spacing: Style.space(6)

      Ui.PanelSectionHeader {
        Layout.fillWidth: true
        text: root.headerLabel
        foreground: root.foreground
        fontFamily: root.fontFamily
        elide: Text.ElideRight
      }

      PlainLabel {
        text: root.expanded ? "󰅀" : (LayoutMirroring.enabled ? "󰅁" : "󰅂")
        color: Qt.darker(root.foreground, 1.4)
        font.family: root.fontFamily
        font.pixelSize: Style.font.bodySmall
      }
    }

    MouseArea {
      anchors.fill: parent
      hoverEnabled: true
      cursorShape: Qt.PointingHandCursor
      onContainsMouseChanged: if (containsMouse) root.rowHovered(0, 0)
      onClicked: root.toggleExpanded()
    }
  }

  ColumnLayout {
    Layout.fillWidth: true
    visible: root.expanded
    spacing: Style.space(8)

    RowLayout {
      id: positionRowItem
      Layout.fillWidth: true
      spacing: Style.space(8)

      PlainLabel {
        Layout.fillWidth: true
        text: root.t("settings.position")
        color: root.foreground
        font.family: root.fontFamily
        font.pixelSize: Style.font.bodySmall
      }

      Ui.Dropdown {
        id: positionDropdown
        Layout.preferredWidth: Style.space(160)
        showLabel: false
        options: root.positionOptions
        foreground: root.foreground
        fontFamily: root.fontFamily
        hasCursor: root.cursorRow === 1
        onHovered: function(isHovered) { if (isHovered) root.rowHovered(1, 0) }
        onChanged: function(v) { root.settingChanged({ position: v }) }
      }

      // Omarchy's Dropdown writes `root.value = v` inside selectCurrent(), which
      // would sever a plain property binding; Binding + onReceiverSettingsChanged
      // keeps Position synced whenever the user switches receivers.
      Binding {
        target: positionDropdown
        property: "value"
        value: String(root.receiverSettings && root.receiverSettings.position ? root.receiverSettings.position : "auto")
      }
    }

    RowLayout {
      id: scaleRowItem
      Layout.fillWidth: true
      spacing: Style.space(8)

      PlainLabel {
        Layout.fillWidth: true
        text: root.t("settings.scale")
        color: root.foreground
        font.family: root.fontFamily
        font.pixelSize: Style.font.bodySmall
      }

      Ui.ButtonGroup {
        focusable: false
        spacing: Style.space(4)
        options: root.scaleOptions
        value: String(root.receiverSettings.scale)
        foreground: root.foreground
        fontFamily: root.fontFamily
        fontSize: Style.font.caption
        cursorIndex: root.cursorRow === 2 ? root.groupCursorIndex : -1
        onHovered: function(index, isHovered) { if (isHovered) root.rowHovered(2, index) }
        onChanged: function(v) { root.settingChanged({ scale: v === "auto" ? "auto" : Number(v) }) }
      }
    }

    RowLayout {
      id: encoderRowItem
      Layout.fillWidth: true
      spacing: Style.space(8)

      PlainLabel {
        Layout.fillWidth: true
        text: root.t("settings.encoder")
        color: root.foreground
        font.family: root.fontFamily
        font.pixelSize: Style.font.bodySmall
      }

      Ui.ButtonGroup {
        focusable: false
        spacing: Style.space(4)
        options: root.encoderOptions
        value: String(root.receiverSettings.encoder || "auto")
        foreground: root.foreground
        fontFamily: root.fontFamily
        fontSize: Style.font.caption
        cursorIndex: root.cursorRow === 3 ? root.groupCursorIndex : -1
        onHovered: function(index, isHovered) { if (isHovered) root.rowHovered(3, index) }
        onChanged: function(v) { root.settingChanged({ encoder: v }) }
      }
    }

    RowLayout {
      id: fpsRowItem
      Layout.fillWidth: true
      spacing: Style.space(8)

      PlainLabel {
        Layout.fillWidth: true
        text: root.t("settings.fps")
        color: root.foreground
        font.family: root.fontFamily
        font.pixelSize: Style.font.bodySmall
      }

      Ui.ButtonGroup {
        focusable: false
        spacing: Style.space(4)
        options: root.fpsOptions
        value: String(root.receiverSettings.fps)
        foreground: root.foreground
        fontFamily: root.fontFamily
        fontSize: Style.font.caption
        cursorIndex: root.cursorRow === 4 ? root.groupCursorIndex : -1
        onHovered: function(index, isHovered) { if (isHovered) root.rowHovered(4, index) }
        onChanged: function(v) { root.settingChanged({ fps: Number(v) }) }
      }
    }

    RowLayout {
      id: bitrateRowItem
      Layout.fillWidth: true
      spacing: Style.space(8)

      PlainLabel {
        Layout.fillWidth: true
        text: root.t("settings.bitrate")
        color: root.foreground
        font.family: root.fontFamily
        font.pixelSize: Style.font.bodySmall
      }

      Ui.ButtonGroup {
        focusable: false
        spacing: Style.space(4)
        options: root.bitrateOptions
        value: String(root.receiverSettings.bitrate)
        foreground: root.foreground
        fontFamily: root.fontFamily
        fontSize: Style.font.caption
        cursorIndex: root.cursorRow === 5 ? root.groupCursorIndex : -1
        onHovered: function(index, isHovered) { if (isHovered) root.rowHovered(5, index) }
        onChanged: function(v) { root.settingChanged({ bitrate: v === "auto" ? "auto" : Number(v) }) }
      }
    }

    RowLayout {
      id: cursorRowItem
      Layout.fillWidth: true
      spacing: Style.space(8)

      PlainLabel {
        Layout.fillWidth: true
        text: root.t("settings.show_cursor")
        color: root.foreground
        font.family: root.fontFamily
        font.pixelSize: Style.font.bodySmall
      }

      Ui.ToggleSwitch {
        checked: root.receiverSettings.showCursor !== false
        foreground: root.foreground
        hasCursor: root.cursorRow === 6
        onHovered: function(isHovered) { if (isHovered) root.rowHovered(6, 0) }
        onToggled: root.settingChanged({ showCursor: !(root.receiverSettings.showCursor !== false) })
      }
    }

    PlainLabel {
      Layout.fillWidth: true
      text: root.isLive ? root.t("settings.next_connection") : root.t("settings.saved")
      color: Qt.darker(root.foreground, 1.5)
      font.family: root.fontFamily
      font.pixelSize: Style.font.caption
      wrapMode: Text.WordWrap
    }
  }
}
