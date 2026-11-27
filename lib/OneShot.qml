pragma ComponentBehavior: Bound
import QtQuick
import Quickshell.Io

Item {
  id: root

  property int runId: 0
  property bool busy: false
  property Invocation child: null
  property var done: null
  property int byteCap: 65536
  property bool timedOut: false
  property bool overflow: false

  function run(argv, timeoutMs, maxBytes, callback) {
    if (busy) return false
    busy = true
    runId++
    byteCap = maxBytes
    timedOut = false
    overflow = false
    done = callback
    child = processType.createObject(root, { invocation: runId })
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
    if (child.running) child.running = false // SIGTERM, not an immediate kill
  }

  function finish(id, failed) {
    if (!current(id)) return
    deadline.stop()
    missing.stop()
    escalation.stop()
    var old = child
    var result = { failedToStart: failed, timedOut: timedOut, overflow: overflow,
      exitCode: old.exitedNormally ? old.exitCode : -1, stdout: overflow ? "" : old.text }
    var callback = done
    child = null
    done = null
    busy = false
    old.destroy()
    callback(result)
  }

  function maybeFinish(proc) {
    if (current(proc.invocation) && proc.didExit && proc.streamFinished)
      finish(proc.invocation, false)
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
      root.child.signal(9)
      root.finish(root.runId, false)
    }
  }
  Timer {
    id: missing
    interval: 250
    onTriggered: {
      if (!root.child.didExit && !root.child.didStart)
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
    property bool streamFinished: false
    property int exitCode: -1
    readonly property string text: output.text

    stdout: StdioCollector {
      id: output
      waitForEnd: false
      onDataChanged: {
        if (root.current(proc.invocation) && !root.overflow && output.data.byteLength > root.byteCap) {
          const invocation = proc.invocation
          root.overflow = true
          root.interrupt()
          Qt.callLater(function() {
            // Stop buffering further output even if the child ignores SIGTERM.
            if (root.current(invocation)) root.child.stdout = null
          })
        }
      }
      onStreamFinished: {
        proc.streamFinished = true
        root.maybeFinish(proc)
      }
    }
    onStarted: didStart = true
    onRunningChanged: {
      // FailedToStart in Quickshell does not emit exited.
      if (root.current(invocation) && !running && !didExit && !didStart)
        missing.restart()
    }
    onExited: function(exitCode, exitStatus) {
      if (!root.current(invocation)) return
      proc.exitCode = exitCode
      proc.exitedNormally = exitStatus === 0
      proc.didExit = true
      root.maybeFinish(proc)
    }
  }
}
