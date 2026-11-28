pragma ComponentBehavior: Bound
import QtQuick
import Quickshell.Io
import "TextSafety.js" as TextSafety

Item {
  id: root

  property int runId: 0
  property bool busy: false
  property Invocation child: null
  property var done: null
  property int byteCap: 65536
  property bool timedOut: false
  property bool overflow: false

  function run(argv, timeoutMs, maxBytes, callback, stdinText) {
    if (busy) return false
    busy = true
    runId++
    byteCap = maxBytes
    timedOut = false
    overflow = false
    done = callback
    const payload = typeof stdinText === "string" ? stdinText : ""
    const wantsStdin = payload.length > 0
    child = processType.createObject(root, {
      invocation: runId,
      stdinPayload: payload,
      stdinEnabled: wantsStdin
    })
    deadline.interval = timeoutMs
    deadline.restart()
    child.exec(argv)
    return true
  }

  function current(id) {
    return busy && id === runId
  }

  function interrupt() {
    deadline.stop()
    escalation.restart()
    if (child && child.running) child.running = false // SIGTERM, not an immediate kill
  }

  function finish(id, failed) {
    if (!current(id)) return
    deadline.stop()
    missing.stop()
    escalation.stop()
    var old = child
    var result = { failedToStart: failed, timedOut: timedOut, overflow: overflow,
      exitCode: old.exitedNormally ? old.exitCode : -1, stdout: overflow ? "" : old.chunks }
    var callback = done
    child = null
    done = null
    busy = false
    old.destroy()
    callback(result)
  }

  Component.onDestruction: {
    deadline.stop()
    missing.stop()
    escalation.stop()
    done = null
    busy = false
    if (child) {
      if (child.running) child.signal(9)
      child.destroy()
      child = null
    }
  }

  Timer {
    id: deadline
    onTriggered: {
      root.timedOut = true
      root.interrupt()
    }
  }
  Timer {
    id: escalation
    interval: 250
    onTriggered: {
      if (root.child) root.child.signal(9)
      root.finish(root.runId, false)
    }
  }
  Timer {
    id: missing
    interval: 250
    onTriggered: {
      if (root.child && !root.child.didExit && !root.child.didStart)
        root.finish(root.runId, true)
    }
  }

  Component {
    id: processType
    Invocation {}
  }

  component Invocation: Process {
    id: proc
    property int invocation: 0
    property bool didStart: false
    property bool didExit: false
    property bool exitedNormally: false
    property int exitCode: -1
    property int byteCount: 0
    property string chunks: ""
    property string stdinPayload: ""

    stdout: SplitParser {
      splitMarker: ""
      onRead: function(data) {
        if (!root.current(proc.invocation) || root.overflow) return
        proc.byteCount += TextSafety.utf8Length(data)
        if (proc.byteCount > root.byteCap) {
          const invocation = proc.invocation
          proc.chunks = ""
          root.overflow = true
          root.interrupt()
          Qt.callLater(function() {
            // Stop buffering further output even if the child ignores SIGTERM.
            if (root.current(invocation) && root.child) root.child.stdout = null
          })
          return
        }
        proc.chunks += data
      }
    }
    onStarted: {
      didStart = true
      if (stdinEnabled && stdinPayload.length > 0) {
        write(stdinPayload)
        stdinEnabled = false
      }
    }
    onRunningChanged: {
      // FailedToStart in Quickshell does not emit exited.
      if (root.current(invocation) && !running && !didExit && !didStart)
        missing.restart()
    }
    onExited: function(exitCode, exitStatus) {
      if (!root.current(invocation)) return
      const id = proc.invocation
      proc.exitCode = exitCode
      proc.exitedNormally = exitStatus === 0
      proc.didExit = true
      Qt.callLater(function() {
        root.finish(id, false)
      })
    }
  }
}
