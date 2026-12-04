pragma ComponentBehavior: Bound
import QtQuick
import Quickshell.Io
import "Model.js" as Model
import "TextSafety.js" as TextSafety

Process {
  id: child
  property string txId: ""
  property var frame: ({ text: "", bytes: 0, skipping: false })
  property bool accepting: false
  signal ready(var event)
  signal candidate(var event)
  signal terminal(var event)
  signal failed()

  stdinEnabled: true

  function start(backend) {
    if (running || accepting) return false
    terminate.stop()
    txId = ""
    frame = { text: "", bytes: 0, skipping: false }
    stdinEnabled = true
    accepting = true
    exec([backend, "pair", "--qr", "--json"])
    startup.restart()
    return true
  }

  function confirm(id) {
    if (!accepting || !txId || id !== txId) return false
    write(JSON.stringify({ type: "confirm", tx_id: id }) + "\n")
    return true
  }

  function dialManual(id, address) {
    if (!accepting || !txId || id !== txId || !Model.socketAddress(address)) return false
    write(JSON.stringify({ type: "dial_manual", tx_id: id, address: address }) + "\n")
    return true
  }

  function cancel(id) {
    if (id && id !== txId) return
    if (running && accepting && txId && stdinEnabled)
      write(JSON.stringify({ type: "cancel", tx_id: txId }) + "\n")
    accepting = false
    txId = ""
    frame = { text: "", bytes: 0, skipping: false }
    stdinEnabled = false
    // EOF invalidates an approval immediately. Allow the buffered cancel
    // command to drain before signalling a helper that hasn't exited.
    if (running) terminate.restart()
  }

  property Timer terminate: Timer {
    interval: 200
    onTriggered: if (child.running) child.signal(15)
  }

  stdout: SplitParser {
    splitMarker: ""
    onRead: function(chunk) {
      if (!child.accepting) return
      Model.frameChunk(child.frame, chunk, function(line) {
        const e = Model.parsePairingEvent(line)
        if (!e) return
        if (e.type === "ready" && !child.txId) {
          child.txId = e.tx_id
          child.startup.stop()
          child.ready(e)
        } else if (e.tx_id === child.txId) {
          if (e.type === "candidate") child.candidate(e)
          if (e.type === "terminal") {
            child.accepting = false
            child.stdinEnabled = false
            child.terminal(e)
            return false
          }
        }
      })
    }
  }

  // FailedToStart doesn't emit exited. Also bound a helper that never emits ready.
  property Timer startup: Timer {
    interval: 5000
    onTriggered: if (child.accepting && !child.txId) {
      child.cancel()
      child.failed()
    }
  }
  onExited: {
    if (accepting) {
      cancel()
      failed()
    }
  }
  Component.onDestruction: {
    cancel()
    if (running) signal(15)
  }
}
