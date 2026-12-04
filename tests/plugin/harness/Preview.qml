pragma ComponentBehavior: Bound
import QtQuick
import Quickshell
import qs.Commons as Commons
import qs.Ui as Ui
import "../../../ui" as SidecarchyUi
import "../../../ui/PanelLayout.js" as PanelLayout
import "../../../lib/Model.js" as Model

Ui.BorderSurface {
  id: card

  implicitWidth: Commons.Style.space(PanelLayout.preferredWidth)
  implicitHeight: panel.implicitHeight + contentTopInset + contentBottomInset
  color: Commons.Color.popups.background
  borderSpec: Commons.Border.surfaceSpec("popups", "border", Commons.Color.popups.border, Commons.Style.space(2))
  padding: Commons.Style.spacing.popupPadding
  radius: Commons.Style.cornerRadius

  Component.onCompleted: {
    Commons.Style.fontFamily = "JetBrainsMono Nerd Font"
    Commons.Style.reduceMotion = true
  }

  Commons.Translations {
    id: translations
    directory: Qt.resolvedUrl("../../../i18n")
  }

  QtObject {
    id: fixture
    readonly property string mode: Quickshell.env("SIDECARCHY_PREVIEW_STATE") || "streaming"
    readonly property string phase: mode === "missing" ? "missing" : (mode === "streaming" ? "attached" : "idle")
    readonly property string expectedId: "preview-ipad"
    readonly property string udid: "00008103-PREVIEW00000001"
    readonly property string secondaryUdid: "00008103-PREVIEW00000002"
    readonly property var selection: mode === "missing" ? null
      : ({ transport: "usb", key: "udid:" + udid, name: "iPad Pro" })
    readonly property var receiver: ({
      transport: "usb", name: "iPad Pro", install_id: expectedId,
      address: null, udid: udid, protocol_version: 3
    })
    readonly property var secondaryReceiver: ({
      transport: "usb", name: "iPad Air", install_id: "preview-ipad-air",
      address: null, udid: secondaryUdid, protocol_version: 3
    })
    readonly property var scan: mode === "missing" ? null : ({
      atMs: Date.now() - 8000,
      receivers: mode === "streaming"
        ? [Object.assign({ key: "udid:" + udid, known: true, wifi: null,
            usb: { udid: udid, paired_name: true } }, receiver)]
        : [
            Object.assign({ key: "udid:" + udid, known: true, wifi: null,
              usb: { udid: udid, paired_name: true } }, receiver),
            Object.assign({ key: "udid:" + secondaryUdid, known: false, wifi: null,
              usb: { udid: secondaryUdid, paired_name: true } }, secondaryReceiver)
          ]
    })
    readonly property var settings: ({
      selection: selection,
      backendPath: "",
      receiverSettings: [
        {
          transport: "usb",
          key: "udid:" + udid,
          position: "right",
          scale: 2,
          encoder: "auto",
          fps: 60,
          bitrate: 18000000,
          showCursor: true,
          lastUsedMs: Date.now() - 60000
        }
      ]
    })
    readonly property var session: mode === "streaming" ? ({
      state: "streaming",
      receiver: receiver,
      output: { name: "OD-demo", width: 2732, height: 2048, scale: 2, position: { x: 2560, y: 0 } },
      encoder: { backend: "nvenc", fps_target: 30, bitrate: 18000000 }
    }) : null
    readonly property var stats: mode === "streaming" ? ({ fps: 30, phone: { fps: 29.8 } }) : null
    readonly property var notice: mode === "missing" ? ({
      reason: "missing",
      tone: "dim",
      titleKey: "notice.missing.title",
      bodyKey: "notice.missing.body",
      actions: ["recheck", "copyCommand", "openLogs"],
      detail: null,
      command: "git clone --branch v0.1.2 --depth 1 https://github.com/shuv1337/sidecarchy && cd sidecarchy/packaging/arch && makepkg -Csi"
    }) : null
    property double sessionStartedMs: 0
    readonly property var view: Model.deriveView({
      phase: phase, expectedId: expectedId, selection: selection, session: session,
      stats: stats, scan: scan, notice: notice
    })
  }

  SidecarchyUi.PanelContent {
    id: panel
    anchors.fill: parent
    anchors.leftMargin: card.contentLeftInset
    anchors.topMargin: card.contentTopInset
    anchors.rightMargin: card.contentRightInset
    anchors.bottomMargin: card.contentBottomInset
    opened: true
    settingsExpanded: fixture.mode === "settings"
    service: fixture
    view: fixture.view
    strings: translations
  }

  Timer {
    interval: 100
    repeat: true
    running: true
    onTriggered: {
      if (translations.t("state.streaming") !== "Streaming" || !Commons.Color.colorsFile.text()) return
      fixture.sessionStartedMs = Date.now() - 204100
      if (card.grabToImage(function(result) {
        if (result.saveToFile(Quickshell.env("SIDECARCHY_PREVIEW_OUTPUT")))
          console.log("PREVIEW_SAVED " + Math.round(card.width) + " " + Math.round(card.height))
        Qt.quit()
      })) stop()
    }
  }
}
