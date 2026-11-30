pragma ComponentBehavior: Bound
import QtQuick
import qs.Ui as Ui
import qs.Commons
import qs.Commons as Commons
import "ui" as SidecarchyUi
import "ui/PanelLayout.js" as PanelLayout
import "lib/Model.js" as Model
import "lib/TextSafety.js" as TextSafety

Ui.Panel {
  id: root

  moduleName: Model.PLUGIN_ID
  manageIpc: false
  ipcTarget: ""

  readonly property var service: (bar && bar.shell && typeof bar.shell.serviceFor === "function")
    ? bar.shell.serviceFor(Model.PLUGIN_ID) : null

  readonly property var fallbackView: Model.deriveView({
    phase: "idle",
    session: null,
    stats: null,
    scan: null,
    scanning: false,
    notice: null,
    selection: null,
    backend: null,
    expectedId: "",
    terminalState: null
  })

  readonly property var view: (service && service.view) ? service.view : fallbackView

  implicitWidth: button.implicitWidth
  implicitHeight: button.implicitHeight

  function syncToService() {
    if (!service) return
    if (settings && typeof service.adoptSettings === "function") service.adoptSettings(settings)
    if (service.language !== Commons.I18n.language) service.language = Commons.I18n.language
  }

  function buildTooltip() {
    var word = view && view.wordKey ? translations.t(view.wordKey) : translations.t("panel.title")
    var rx = null
    if (service && service.session && service.session.receiver && service.session.receiver.name)
      rx = service.session.receiver.name
    else if (service && service.selection && service.selection.name)
      rx = service.selection.name
    if (rx) return TextSafety.formatArgs(translations.t("tooltip.receiver"), [word, TextSafety.plainText(rx, 120)])
    return TextSafety.formatArgs(translations.t("tooltip.state"), [word])
  }

  onServiceChanged: syncToService()
  onSettingsChanged: syncToService()
  onOpenedChanged: {
    if (opened && service && typeof service.panelOpened === "function") service.panelOpened()
  }
  Component.onCompleted: syncToService()

  Connections {
    target: Commons.I18n
    function onLanguageChanged() { root.syncToService() }
  }

  Commons.Translations {
    id: translations
    directory: Qt.resolvedUrl("i18n")
  }

  Ui.BarIconButton {
    id: button
    anchors.fill: parent
    bar: root.bar
    text: root.view.glyph
    labelText: root.view.label
    fixedWidth: vertical ? -1
      : (labelText !== "" ? Math.max(slotSize, Math.round(slotSize + labelText.length * Style.space(8) + Style.space(4))) : slotSize)
    foreground: root.barForeground
    dimmed: root.view.tone === "dim"
    active: root.view.tone === "accent" || root.view.tone === "urgent"
    activeColor: root.view.tone === "urgent"
      ? ((root.bar && root.bar.urgent) ? root.bar.urgent : Commons.Color.urgent)
      : Commons.Color.accent
    tooltipText: TextSafety.hostText(root.buildTooltip(), 200)
    onPressed: function(mouseButton) {
      if (mouseButton === Qt.LeftButton) root.toggle()
      else if (mouseButton === Qt.RightButton && root.service) {
        if (root.service.toggleSession() === "no-selection") root.open()
      }
    }

    Rectangle {
      id: scanDot
      visible: !!(root.view && root.view.scanDot)
      width: Style.space(4)
      height: width
      radius: width / 2
      color: Commons.Color.accent
      anchors.top: parent.top
      anchors.right: parent.right
      anchors.topMargin: Style.space(4)
      anchors.rightMargin: Style.space(4)
      opacity: 1.0

      SequentialAnimation on opacity {
        running: scanDot.visible && root.visible && !Style.reduceMotion
        loops: Animation.Infinite
        NumberAnimation { to: 0.25; duration: Style.duration(180); easing.type: Easing.OutCubic }
        NumberAnimation { to: 1.0; duration: Style.duration(180); easing.type: Easing.OutCubic }
        onRunningChanged: if (!running) scanDot.opacity = 1.0
      }
    }
  }

  Loader {
    id: panelLoader
    active: root.bar !== null
    sourceComponent: Component {
      Ui.KeyboardPanel {
        id: panel
        anchorItem: button
        owner: root
        bar: root.bar
        open: root.opened
        focusTarget: panel.loadedContent
        contentWidth: panel.fittedContentWidth(Style.space(PanelLayout.preferredWidth))
        contentHeight: panel.fittedContentHeight(panel.loadedContentHeight)

        content: SidecarchyUi.PanelContent {
          service: root.service
          view: root.view
          strings: translations
          bar: root.bar
          opened: root.opened
          onCloseRequested: root.close()
          onSwitchPanelRequested: function(direction) { root.switchPanel(direction) }
        }
      }
    }
  }
}
