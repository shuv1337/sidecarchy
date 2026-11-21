import QtQuick
import Quickshell
import Quickshell.Io

ShellRoot {
    id: root
    property string sockPath: "/tmp/opencode/qs-socket-test/sock2"
    property double t0: Date.now()
    function log(msg) { console.log("[" + (Date.now() - t0) + "ms] " + msg) }

    // Single-connection echo server (no fork): SIGTERM ends the connection.
    Process {
        id: server
        command: ["socat", "UNIX-LISTEN:" + root.sockPath + ",unlink-early", "EXEC:cat"]
        onRunningChanged: root.log("server running=" + running)
    }

    Socket {
        id: s
        path: root.sockPath
        parser: SplitParser { onRead: data => root.log("S read: " + data) }
        onConnectedChanged: root.log("S connectedChanged -> " + connected)
        onError: err => root.log("S error: " + err)
    }

    Timer { interval: 200;  running: true; onTriggered: { root.log("--- start server"); server.running = true } }
    Timer { interval: 700;  running: true; onTriggered: { root.log("--- S connected=true (server present)"); s.connected = true } }
    Timer { interval: 1100; running: true; onTriggered: { root.log("--- S state=" + s.connected + "; write p1"); s.write("p1\n"); s.flush() } }
    Timer { interval: 1500; running: true; onTriggered: { root.log("--- PEER CLOSE: stop server"); server.running = false } }
    Timer { interval: 2000; running: true; onTriggered: { root.log("--- S state after peer close=" + s.connected) } }
    Timer { interval: 2200; running: true; onTriggered: { root.log("--- S connected=true while NO server (retry that fails)"); s.connected = true } }
    Timer { interval: 2600; running: true; onTriggered: { root.log("--- S state=" + s.connected + "; start server") ; server.running = true } }
    Timer { interval: 3100; running: true; onTriggered: { root.log("--- S connected=false then true (retry after failed retry)"); s.connected = false; s.connected = true } }
    Timer { interval: 3600; running: true; onTriggered: { root.log("--- S state=" + s.connected + "; write p2"); s.write("p2\n"); s.flush() } }
    Timer { interval: 4100; running: true; onTriggered: { root.log("--- done"); server.running = false; Qt.quit() } }
}
