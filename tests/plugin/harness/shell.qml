pragma ComponentBehavior: Bound
import QtQuick
import Quickshell
import Quickshell.Io

ShellRoot {
  id: harness
  readonly property var service: loader.item

  QtObject {
    id: facade
    property var writes: []
    property var entry: {
      const path = Quickshell.env("SIDECARCHY_TEST_BACKEND")
      const initial = { id: "dev.shuv.sidecarchy", unknownKey: { keep: "intact" }, backendPath: path || "",
        selection: Quickshell.env("SIDECARCHY_TEST_NO_SELECTION") ? null
          : { transport: "usb", key: "udid:test-usb", name: "Test iPad" },
        receiverSettings: [
          { transport: "usb", key: "udid:test-usb", position: "left", scale: 2, encoder: "x264",
            fps: 24, bitrate: 12000000, showCursor: false }
        ] }
      const saved = Quickshell.env("SIDECARCHY_TEST_ENTRY")
      return saved ? Object.assign(initial, JSON.parse(saved)) : initial
    }
    readonly property var barConfig: ({ layout: { right: [entry] } })
    function updateEntryInline(id, value) {
      if (id !== "dev.shuv.sidecarchy") return false
      entry = JSON.parse(JSON.stringify(value))
      writes = writes.concat([entry])
      return true
    }
  }

  Item {
    Loader {
      id: loader
      active: true
      // Omarchy also loads installed services by absolute file URL. A
      // relative import outside this config folder hits QS's qrc interceptor.
      source: "file://" + Quickshell.shellDir + "/../../../Service.qml"
      onLoaded: {
        Qt.callLater(function() {
          if (harness.service) {
            harness.service.systemBinDir = ""
            harness.service.shell = facade
          }
        })
      }
    }
  }

  IpcHandler {
    target: "sidecarchy.harness"
    function reload(): void {
      loader.active = false
      Qt.callLater(function() { loader.active = true })
    }
    function writes(): string { return JSON.stringify(facade.writes) }
    function view(): string { return JSON.stringify(harness.service.view) }
    function stopUnresponsive(): void { harness.service.stopUnresponsive() }
    function recover(): void { harness.service.recover() }
    function recheck(): void { harness.service.recheck() }
    function panelOpened(): void { harness.service.panelOpened() }
    function pair(): bool { return harness.service.startQrPairing() }
    function pairState(): string { return harness.service.pairingState }
    function pairHasUri(): bool { return harness.service.pairingHasUri }
    function pairUriCopied(): bool { return harness.service.pairingUriCopied }
    function copyPairingUri(): bool { return harness.service.copyPairingUri() }
    function setSystemBinDir(dir: string): void { harness.service.systemBinDir = dir }
    function expirePairing(): void { harness.service.pairingExpiresMs = Date.now() - 1000 }
    function dial(): bool { return harness.service.dialManualPairing("100.64.0.2:9444") }
    function confirm(): void { harness.service.confirmPairing() }
    function cancel(): void { harness.service.cancelPairing() }
    function pairedCount(): int { return harness.service.pairedReceivers.length }
    function setHost(host: string): bool { return harness.service.setPairedManualHost("ipad", host) }
    function unpair(): bool { return harness.service.revokePairedReceiver("ipad") }
    function selectReceiver(index: int): bool {
      return harness.service.selectReceiver(harness.service.scan.receivers[index])
    }
    function saveReceiverSettings(): void {
      harness.service.saveReceiverSettings("usb", "udid:test-usb", { position: "above", fps: 15 })
    }
    function adoptCurrent(): void { harness.service.adoptSettings(facade.entry) }
  }
}
