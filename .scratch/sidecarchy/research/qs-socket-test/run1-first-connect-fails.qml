import QtQuick
import Quickshell
import Quickshell.Io

ShellRoot {
    id: root
    property string sockPath: "/tmp/opencode/qs-socket-test/sock"
    property double t0: Date.now()
    function log(msg) { console.log("[" + (Date.now() - t0) + "ms] " + msg) }

    // External server we can start/stop: echo server on the unix socket.
    Process {
        id: server
        command: ["socat", "UNIX-LISTEN:" + root.sockPath + ",fork,unlink-early", "EXEC:cat"]
        onRunningChanged: root.log("server running=" + running)
    }

    // Socket A: connect attempt BEFORE any server exists.
    Socket {
        id: sockA
        path: root.sockPath
        connected: true
        parser: SplitParser { onRead: data => root.log("A read: " + data) }
        onConnectedChanged: root.log("A connectedChanged -> " + connected)
        onError: err => root.log("A error: " + err)
    }

    // Socket B: created fresh via Loader after the server exists.
    Component {
        id: sockComp
        Socket {
            path: root.sockPath
            connected: true
            parser: SplitParser { onRead: data => root.log("B read: " + data) }
            onConnectedChanged: root.log("B connectedChanged -> " + connected)
            onError: err => root.log("B error: " + err)
        }
    }
    Loader { id: loaderB; active: false; sourceComponent: sockComp }

    Component.onCompleted: root.log("start; A.connected=" + sockA.connected)

    Timer { interval: 500;  running: true; onTriggered: { root.log("--- start server");           server.running = true } }
    Timer { interval: 1000; running: true; onTriggered: { root.log("--- A: connected=false");       sockA.connected = false } }
    Timer { interval: 1300; running: true; onTriggered: { root.log("--- A: connected=true (retry)"); sockA.connected = true } }
    Timer { interval: 1800; running: true; onTriggered: { root.log("--- A state: connected=" + sockA.connected + "; A.write ping"); sockA.write("pingA\n"); sockA.flush() } }
    Timer { interval: 2200; running: true; onTriggered: { root.log("--- A: path='' then path back, connected=true"); sockA.path = ""; sockA.path = root.sockPath; sockA.connected = true } }
    Timer { interval: 2700; running: true; onTriggered: { root.log("--- A state after path toggle: connected=" + sockA.connected) } }
    Timer { interval: 3000; running: true; onTriggered: { root.log("--- create fresh Socket B");   loaderB.active = true } }
    Timer { interval: 3400; running: true; onTriggered: { root.log("--- B.write ping");           loaderB.item.write("pingB\n"); loaderB.item.flush() } }
    Timer { interval: 3900; running: true; onTriggered: { root.log("--- stop server");             server.running = false } }
    Timer { interval: 4400; running: true; onTriggered: { root.log("--- B state after server gone: connected=" + loaderB.item.connected) } }
    Timer { interval: 4600; running: true; onTriggered: { root.log("--- start server again");      server.running = true } }
    Timer { interval: 5100; running: true; onTriggered: { root.log("--- B: connected=true (reconnect after peer close)"); loaderB.item.connected = true } }
    Timer { interval: 5600; running: true; onTriggered: { root.log("--- B state: connected=" + loaderB.item.connected + "; B.write ping2"); loaderB.item.write("pingB2\n"); loaderB.item.flush() } }
    Timer { interval: 6000; running: true; onTriggered: { root.log("--- B: connected=false (client-initiated close)"); loaderB.item.connected = false } }
    Timer { interval: 6400; running: true; onTriggered: { root.log("--- B: connected=true again"); loaderB.item.connected = true } }
    Timer { interval: 6900; running: true; onTriggered: { root.log("--- B state: connected=" + loaderB.item.connected + "; B.write ping3"); loaderB.item.write("pingB3\n"); loaderB.item.flush() } }
    Timer { interval: 7400; running: true; onTriggered: { root.log("--- done; stopping server and quitting"); server.running = false; Qt.quit() } }
}
