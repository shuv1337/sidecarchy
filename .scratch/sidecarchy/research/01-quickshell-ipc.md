# Quickshell 0.3.1 IPC and socket capabilities

Resolves: `../issues/01-quickshell-ipc-and-socket-capabilities.md`
Researched: 2026-09-08 (PDT). Docs are the published v0.3.0 pages; source citations are pinned to tag `v0.3.1`. Omarchy citations are pinned to commit `1489450`.

Source shorthands used below:

- **docs/Io** = https://quickshell.org/docs/v0.3.0/types/Quickshell.Io/
- **socket.cpp** = https://raw.githubusercontent.com/quickshell-mirror/quickshell/v0.3.1/src/io/socket.cpp
- **socket.hpp** = https://raw.githubusercontent.com/quickshell-mirror/quickshell/v0.3.1/src/io/socket.hpp
- **datastream.hpp** = https://raw.githubusercontent.com/quickshell-mirror/quickshell/v0.3.1/src/io/datastream.hpp
- **datastream.cpp** = https://raw.githubusercontent.com/quickshell-mirror/quickshell/v0.3.1/src/io/datastream.cpp
- **ipchandler.cpp** = https://raw.githubusercontent.com/quickshell-mirror/quickshell/v0.3.1/src/io/ipchandler.cpp
- **ipchandler.hpp** = https://raw.githubusercontent.com/quickshell-mirror/quickshell/v0.3.1/src/io/ipchandler.hpp
- **ipc.cpp** = https://raw.githubusercontent.com/quickshell-mirror/quickshell/v0.3.1/src/io/ipc.cpp
- **ipccomm.cpp** = https://raw.githubusercontent.com/quickshell-mirror/quickshell/v0.3.1/src/io/ipccomm.cpp
- **process.cpp** = https://raw.githubusercontent.com/quickshell-mirror/quickshell/v0.3.1/src/io/process.cpp
- **processcore.cpp** = https://raw.githubusercontent.com/quickshell-mirror/quickshell/v0.3.1/src/io/processcore.cpp
- **reload.cpp** = https://raw.githubusercontent.com/quickshell-mirror/quickshell/v0.3.1/src/core/reload.cpp
- **generation.cpp** = https://raw.githubusercontent.com/quickshell-mirror/quickshell/v0.3.1/src/core/generation.cpp
- **command.cpp** = https://raw.githubusercontent.com/quickshell-mirror/quickshell/v0.3.1/src/launch/command.cpp
- **parsecommand.cpp** = https://raw.githubusercontent.com/quickshell-mirror/quickshell/v0.3.1/src/launch/parsecommand.cpp
- **paths.cpp** = https://raw.githubusercontent.com/quickshell-mirror/quickshell/v0.3.1/src/core/paths.cpp
- **qlocalsocket_unix.cpp** (Qt 6.9) = https://raw.githubusercontent.com/qt/qtbase/6.9/src/network/socket/qlocalsocket_unix.cpp
- **qabstractsocket.cpp** (Qt 6.9) = https://raw.githubusercontent.com/qt/qtbase/6.9/src/network/socket/qabstractsocket.cpp
- **omarchy shell.qml** = https://raw.githubusercontent.com/omacom/omarchy/148945000fa5bea240864fde9ab551df49f16da6/shell/shell.qml
- **omarchy README** = https://raw.githubusercontent.com/omacom/omarchy/148945000fa5bea240864fde9ab551df49f16da6/shell/README.md
- **omarchy Bar.qml** = https://raw.githubusercontent.com/omacom/omarchy/148945000fa5bea240864fde9ab551df49f16da6/shell/plugins/bar/Bar.qml

---

## 1. `Quickshell.Io.Socket` — Unix-socket client

### 1.1 It is a client (and also the server-side per-connection object)

- QML API: `path: string`, `connected: bool` (read/write, "Writing to this property will set the target connection state … setting it to true will begin connecting the socket if path is not empty"), `write(data: string)`, `flush()`, signal `error(error)`. — [docs Socket](https://quickshell.org/docs/v0.3.0/types/Quickshell.Io/Socket/)
- `Socket` inherits `DataStream`, which contributes the `parser: DataStreamParser` property ("If the parser is null no data will be read"). — [docs DataStream](https://quickshell.org/docs/v0.3.0/types/Quickshell.Io/DataStream/), datastream.hpp `Q_PROPERTY(DataStreamParser* parser READ reader WRITE setReader NOTIFY readerChanged)`
- Implementation is a `QLocalSocket` connecting to `path` via `setServerName(mPath); connectToServer(QIODevice::ReadWrite)`. — socket.cpp `Socket::connectPathSocket()`
- The docs' one-liner "Unix socket listener" is misleading; the same class is used as an outbound client (`connectPathSocket`) and as the object `SocketServer.handler` must instantiate for inbound connections. — socket.cpp `SocketServer::onNewConnection()` calls `instance->setSocket(connection)`; [docs SocketServer](https://quickshell.org/docs/v0.3.0/types/Quickshell.Io/SocketServer/)
- `write()` does `socket->write(data.toUtf8())` only if a QLocalSocket exists; `flush()` calls `socket->flush()`. Docs: "Remember to call flush after your last write." — socket.cpp, docs Socket

### 1.2 Line delivery via `SplitParser`

- `DataStream::onBytesAvailable()` is wired to `QLocalSocket::readyRead`, does `ioDevice()->readAll()` and hands bytes to `parser->parseBytes(buf, buffer)`. — socket.cpp `Socket::setSocket()`, datastream.cpp
- `SplitParser` emits `read(data: string)` once per `splitMarker`-delimited chunk; `splitMarker` defaults to `"\n"`, may be multi-character; empty marker emits arbitrary read-sized chunks. Buffered partials carry across reads. — [docs SplitParser](https://quickshell.org/docs/v0.3.0/types/Quickshell.Io/SplitParser/), datastream.cpp `SplitParser::parseBytes`
- Attaching a parser after bytes were buffered replays the buffer into the new parser. — datastream.cpp `DataStream::setReader`
- `SplitParser::streamEnded()` flushes any trailing unterminated bytes as one final `read`. This is called by `Process` on exit, but **`Socket` never calls `streamEnded`** — a socket disconnect just clears the buffer (`this->buffer.clear()` in `onSocketDisconnected`). A trailing partial line at disconnect is dropped. — datastream.cpp, socket.cpp, process.cpp `Process::onFinished`
- `StdioCollector` is the alternative parser (accumulates everything; `waitForEnd` default true). — datastream.hpp

### 1.3 Connection state signals

- QML-visible: `connectedChanged` (NOTIFY is `connectionStateChanged`, mapped to the `connected` property), `pathChanged`, and `error(QLocalSocket::LocalSocketError)`. — socket.hpp
- `onSocketConnected`: clears buffer, `connected=true`, **`targetConnected=false`**, emits `connectionStateChanged`. — socket.cpp
- `onSocketDisconnected`: `connected=false`, deletes the QLocalSocket (`socket=nullptr`), clears buffer, emits `connectionStateChanged`, then `if (targetConnected) connectPathSocket()`. — socket.cpp
- `onSocketError`: logs a warning under category `quickshell.io.socket` and emits `error(error)`. Nothing else. — socket.cpp

### 1.4 Reconnect behaviour (there is effectively none)

- Because `onSocketConnected` sets `targetConnected=false`, a socket that has been connected once will **not** auto-reconnect after the peer goes away. The only auto-retry path (`if (targetConnected) connectPathSocket()` in `onSocketDisconnected`) fires only when `disconnected` arrives while `targetConnected` is still true, i.e. when the connection had never succeeded. — socket.cpp
- After a clean peer close (server exits while connected): Qt emits `errorOccurred(PeerClosedError)` and `disconnected()`; Quickshell then runs `onSocketDisconnected`, the `QLocalSocket` is deleted, `connected` becomes false and `connectedChanged` fires. The `Socket` object is now clean; setting `connected = true` again calls `connectPathSocket()` because `socket == nullptr`. — socket.cpp `setConnected`; qlocalsocket_unix.cpp `init()` forwards `unixSocket.disconnected` → `q->disconnected`
- After a **failed** connect (socket file absent → `ServerNotFoundError`; file present but nobody listening → `ConnectionRefusedError`): Qt's `setErrorAndEmit()` emits `errorOccurred`, sets state Unconnected, emits `stateChanged`, and calls `close()` — it does **not** emit `disconnected()`. — qlocalsocket_unix.cpp `QLocalSocketPrivate::setErrorAndEmit`, `_q_connectToSocket`
  - Consequence in Quickshell: `onSocketDisconnected` never runs, so `this->socket` stays non-null (a dead `QLocalSocket`), `connected` stays false, `targetConnected` stays true. Only `error(...)` is emitted to QML.
  - Setting `connected = true` again is a no-op because `setConnected` only connects when `socket == nullptr`. — socket.cpp `Socket::setConnected`
  - Setting `connected = false` calls `socket->disconnectFromServer()` → `QAbstractSocket::disconnectFromHost()` which returns immediately in `UnconnectedState` without emitting anything, so `disconnecting` stays true and `socket` still non-null. — socket.cpp; qabstractsocket.cpp `QAbstractSocket::disconnectFromHost`
  - Changing `path` is allowed (`connected` is false) but does not reconnect either, since `setPath` only connects when `socket == nullptr`. — socket.cpp `Socket::setPath`
  - Net: **a `Socket` instance that fails its first connect is stuck until the QML object is destroyed and recreated** (e.g. via `Loader`/`Component.createObject`). The master-branch `socket.cpp` has the same `targetConnected`/`socket == nullptr` logic as of this research (checked https://raw.githubusercontent.com/quickshell-mirror/quickshell/master/src/io/socket.cpp).
- The `error` signal's argument is the raw `QLocalSocket::LocalSocketError` enum (docs render it as "unknown" type); values include `ConnectionRefusedError`, `PeerClosedError`, `ServerNotFoundError`. — socket.hpp, qlocalsocket_unix.cpp

### 1.5 `SocketServer` (for completeness)

- Properties `path`, `active`, `handler: Component` (must create a `Socket`). Enabling removes any existing file at `path` first (`QFile::remove`) with a warning, then `QLocalServer::listen(path)`. Disabling deletes all connection sockets and unlinks the socket file. — socket.cpp `enableServer/disableServer`, docs SocketServer
- `SocketServer` is a `Reloadable`; it only activates post-reload (`postReload && activeTarget && !path.isEmpty() && handler`). — socket.cpp `isActivatable`

---

## 2. `IpcHandler` and `qs ipc`

### 2.1 Registration model

- "Each IpcHandler is registered into a per-instance map by its unique `target`." `target: string` is "Required and must be unique. May be changed at runtime." `enabled: bool` defaults true. — [docs IpcHandler](https://quickshell.org/docs/v0.3.0/types/Quickshell.Io/IpcHandler/)
- The registry is an `EngineGenerationExt` created lazily per `EngineGeneration` (`IpcHandlerRegistry::forGeneration`). One running `qs` process has one live generation between reloads, so the map is process-wide, not per-file or per-component. — ipchandler.cpp `IpcHandlerRegistry::forGeneration`, generation.cpp `EngineGeneration::currentGeneration()`
- Duplicate targets: the second handler is recorded in `knownHandlers` but not used; it gets a QML warning "Handler was registered but will not be used because another handler is registered for target …". When the first is deregistered the next known handler takes over. — ipchandler.cpp `registerHandler/deregisterHandler`
- Handlers discover their members in `onPostReload()` (from `PostReloadHook`): every QML `function` (a `QMetaMethod::Slot`) whose argument and return types are all IPC-supported is added to `functionMap`; every QML `signal` with 0–1 supported args is connected to a listener; every readable property with a notify signal and supported type goes into `propertyMap`. Unsupported members produce a QML warning and are skipped. — ipchandler.cpp `IpcHandler::onPostReload`
- Enabled handler with empty `target` logs "This IPC handler is enabled but no target is set." — ipchandler.cpp

### 2.2 Type restrictions

- Supported types (args, returns, properties): `void`, `string`, `int`, `bool`, `real` (double), `color`. Anything else is rejected at registration. A `var`/untyped return is treated as `void`. — ipc.cpp `IpcValueSlot::typeName`, ipchandler.cpp `IpcFunction::resolve`
- Max 10 arguments per function ("Due to technical limitations, IPC functions can only have 10 arguments"). — ipchandler.cpp
- "Argument and return types must be explicitly specified or they will not be registered." — docs IpcHandler
- String→value parsing at call time: `int` via `toInt`, `bool` accepts `"true"/"false"` or any integer (0=false), `real` via `toDouble`, `color` via `QColor::fromString` with optional `#`. — ipc.cpp `IpcValueSlot::setString`
- Signals: 0 or 1 argument of a supported type; observed with `qs ipc wait` (one) / `qs ipc listen` (many). — ipchandler.cpp `IpcSignal::resolve`, docs IpcHandler
- Properties are readable only (`qs ipc prop get`); no `prop set` subcommand exists in the CLI. — parsecommand.cpp (only `get` under `prop`)

### 2.3 How `qs ipc -p <path> call <target> <fn> args…` reaches the handler

- CLI grammar: `qs ipc [-p PATH | -c NAME | -i ID | --pid PID] [--any-display] [-n] {show | call TARGET FUNCTION [ARGS…] | wait TARGET SIGNAL | listen TARGET SIGNAL | prop get TARGET PROPERTY}`. `qs msg` is a deprecated alias of `ipc call`. — parsecommand.cpp
- Instance selection with `-p`: `locateConfigFile` resolves the path (a directory becomes `<dir>/shell.qml`) to an absolute file path, MD5-hashes it, and looks in `$XDG_RUNTIME_DIR/quickshell/by-path/<md5>` for live instance locks. Instances are filtered by display connection (`wayland/$WAYLAND_DISPLAY` or `x11/$DISPLAY`) unless `--any-display`; oldest instance wins unless `-n/--newest`. — command.cpp `selectInstance`, `getDisplayConnection`; paths.cpp `QsPaths::baseRunDir` (`$XDG_RUNTIME_DIR` fallback `/run/user/<uid>`, subdir `quickshell`)
- The client connects to that instance's IPC socket (`IpcClient::connect(instanceId, …)`) and sends `StringCallCommand{target, function, arguments}`. — command.cpp `ipcCommand`
- Server side: `StringCallCommand::exec` takes `EngineGeneration::currentGeneration()`, gets its `IpcHandlerRegistry`, `findHandler(target)` → `findFunction(function)` → argument count check → per-arg `setString` parse → `QMetaMethod::invoke` on the handler object → returns `Completed{isVoid, returnValue}`. Non-void return values are printed to stdout; errors ("Target not found.", "Function not found.", arg-parse failures with the function signature) go to stderr with exit code -1. — ipccomm.cpp
- `currentGeneration()` returns null unless exactly one generation exists; during a live reload (old + new generation both alive) the CLI gets "Not ready to accept queries yet." — generation.cpp, ipccomm.cpp

### 2.4 Reachability from a plugin hosted in Omarchy's single shell instance

- Omarchy runs one Quickshell process: "Hyprland autostart launches the shell directly with `quickshell -p $OMARCHY_PATH/shell`", and "The shell exposes a single `shell` IPC target plus whatever extra targets individual plugins register (e.g. the bar's `bar` target …, the image picker's `image-selector` target)". Direct invocation form: `quickshell ipc -p $OMARCHY_PATH/shell call shell ping`. — omarchy README §"IPC contract"
- Concrete plugin-registered handler: the built-in bar plugin (loaded by the host through a `Loader`, not declared in `shell.qml`) declares `IpcHandler { target: "omarchy.bar"; function syncHidden(): void {…} }`. (The README's "`bar` target" wording is stale; the pinned source uses `omarchy.bar`.) — omarchy Bar.qml lines ~1185–1194; omarchy shell.qml `defaultBarLoader`/`pluginBarLoader`
- Host-declared handlers in `shell.qml`: `target: "image-selector"` (`open`, `preload`, `cancel`, `ping`) and `target: "shell"` (`ping`, `applyTheme`, `rescanPlugins`, `reloadConfig`, `toggleBarTransparency`, `setPluginEnabled`, `enablePlugin`, `putBarWidget`, `moveBarWidget`, `setBarWidget`, `listPlugins`, `listShellConfig`, `debugBarGeometry`, `summon`, `hide`, `toggle`, `togglePanelAt`, `call`). All arguments are `string`. — omarchy shell.qml
- Why dynamically-loaded handlers register: `PostReloadHook::componentComplete()` calls `EngineGeneration::findObjectGeneration(this)`, which walks `QQmlEngine::contextForObject(obj)` up the parent chain — any object created by the shell's engine (via `Loader`, `Qt.createComponent(url).createObject(...)`, even with a null parent) resolves to the single generation. If `reloadComplete` is already true, `postReload()` runs immediately, so the handler registers as soon as the plugin object completes. — reload.cpp `PostReloadHook::componentComplete`, generation.cpp `findObjectGeneration`
- Third-party plugins are loaded through the same mechanism (`Qt.createComponent(url, …)` / `createObject(null)` for services; `Loader { source: entryPointUrl }` for panels/bars). — omarchy shell.qml `ensureService`, `pluginBarLoader`
- **No Omarchy-side restriction on `IpcHandler`**: nothing in `shell.qml` or the README filters, namespaces, or blocks handlers declared by plugins; the only constraint is Quickshell's global uniqueness of `target`. The README notes plugins "run as unsandboxed code inside `omarchy-shell`". — omarchy shell.qml (full read), omarchy README §"Installing a third-party plugin"
- `omarchy-shell <target> <fn> …` is a wrapper that "forwards IPC calls to the running shell. It does not start the shell." — omarchy README

---

## 3. `Process`

- Properties: `command: list<string>`, `environment` (JS object; `QVariantHash` in C++), `clearEnvironment: bool`, `workingDirectory`, `stdinEnabled: bool` (default false), `stdout`/`stderr: DataStreamParser`, `running: bool`, `processId: variant` (readonly; "The process ID of the running process or `null` if running is false"). Functions: `exec(context)`, `signal(int)`, `startDetached()`, `write(string)`. Signals: `started()`, `exited(exitCode, exitStatus)`. — [docs Process](https://quickshell.org/docs/v0.3.0/types/Quickshell.Io/Process/); process.hpp `Q_PROPERTY(QVariantHash environment …)`
- **Per-launch environment**: `exec(context)` accepts either an argument list or `{command, environment, clearEnvironment, workingDirectory}`; it is "equivalent to running: `process.running = false; process.command = …; process.environment = …; process.clearEnvironment = …; process.workingDirectory = …; process.running = true;`". Environment changes made while running "will affect the next started process". — docs Process; process.cpp `Process::exec(const ProcessContext&)`
- Environment semantics: starts from the process's initial environment (`qs::Common::INITIAL_ENVIRONMENT`) unless `clearEnvironment`; string values insert, `null` removes (or, with `clearEnvironment`, `null` passes the system value through). — processcore.cpp `setupProcessEnvironment`, docs Process
- `processId`: `QVariant::fromValue(process->processId())` when a `QProcess` exists, else `null`; `processIdChanged` is emitted on `started` and on finish. — process.cpp `Process::processId`, `onStarted`, `onFinished`
- `stdinEnabled`/`write()`: if `stdinEnabled` is false the write channel is closed at start; setting it false while running closes it; "`write()` will do nothing, even if set back to true". `write(data)` does `process->write(data.toUtf8())` when a process exists. — process.cpp `startProcessIfReady`, `setStdinEnabled`, `write`; docs Process
- `signal(sig)`: `kill(process->processId(), signal)` if running, else no-op. — process.cpp `Process::signal`
- **Termination (confirming known behaviour)**: `running = false` → `process->terminate()` (SIGTERM) with **no escalation**; docs: "Setting it to false will send SIGTERM. To immediately kill the process, use `signal()` with SIGKILL." Destructor `~Process()` → `process->kill()` (SIGKILL) if a process with non-zero pid exists, after reparenting so the QProcess is deleted once `finished` arrives. — process.cpp `setRunning`, `~Process`; docs Process `running`
- "The process will be killed when quickshell dies." Use `startDetached()` / `Quickshell.execDetached()` to avoid that (no tracking, `running` stays false). — docs Process
- `Process` is a `PostReloadHook`; it only starts once `isPostReload` is set (immediately for objects created after the initial reload). Restart loop idiom from docs: `onRunningChanged: if (!running) running = true`. `onFinished` calls `startProcessIfReady()` so `running=false; running=true` in one tick restarts after exit. — process.cpp, docs Process
- `FailedToStart` (binary missing) logs a warning, drops the `QProcess`, and emits `runningChanged` but **not** `exited`. — process.cpp `onErrorOccurred`
- `command[0]` may be prefixed `file://` or `root://` (the latter resolves relative to the shell root). Commands are not run through a shell. — process.cpp `startProcessIfReady`, docs Process

---

## 4. Timer / backoff primitives

- The v0.3.0 type index for `Quickshell` and `Quickshell.Io` lists no retry/backoff helper. Closest items are QtQml's plain `Timer` and Quickshell's `ElapsedTimer` (a stopwatch, not a scheduler) and `SystemClock`. — [Quickshell types index](https://quickshell.org/docs/v0.3.0/types/Quickshell/), [docs/Io index](https://quickshell.org/docs/v0.3.0/types/Quickshell.Io/)
- No `Retry`, `Backoff`, or reconnect option on `Socket`/`Process`. — socket.hpp, process.hpp (full property lists above)

---

## 5. Reading `$XDG_RUNTIME_DIR` and files

- `Quickshell.env(variable: string): variant` — "Returns the string value of an environment variable or null if it is not set." Omarchy itself uses it for `HOME` and `OMARCHY_PATH`. — [docs Quickshell singleton](https://quickshell.org/docs/v0.3.0/types/Quickshell/Quickshell/); omarchy shell.qml `property string omarchyPath: Quickshell.env("OMARCHY_PATH")`
- Quickshell's own runtime dir is `$XDG_RUNTIME_DIR/quickshell` (fallback `/run/user/<uid>/quickshell`), with `by-pid/` and `by-path/<md5-of-config-path>/` instance lock dirs. — paths.cpp
- `FileView` (`Quickshell.Io`): async small-file reader/writer with `path`, `text()`/`data()`, `blockLoading`, `preload`, `watchChanges` + `fileChanged` (`onFileChanged: reload()` idiom), `atomicWrites` (temp+rename), `setText()`/`setData()`, `printErrors`, signals `loaded`, `loadFailed(FileViewError)`, `saved`, `saveFailed`. Optional `JsonAdapter`. Omarchy uses it with `watchChanges: true`, `atomicWrites: true`, `printErrors: false` for `shell.json`. — [docs FileView](https://quickshell.org/docs/v0.3.0/types/Quickshell.Io/FileView/); omarchy shell.qml `userConfigFile`
- Other path helpers on the `Quickshell` singleton: `shellDir`, `stateDir`/`statePath()`, `dataDir`/`dataPath()`, `cacheDir`/`cachePath()`, `processId`, `execDetached()`. — docs Quickshell singleton

---

## Implications for Sidecarchy (facts only)

1. A QML `Socket { path; connected: true; parser: SplitParser { onRead } }` gives a working Unix-socket client with newline-framed reads; but a first-connect failure leaves that `Socket` object permanently inert (no `disconnected`, `connected=true` is a no-op, `connected=false` is a no-op). Only recreating the QML object (Loader/`createObject`) yields a fresh connect attempt. Peer-close after a successful connect does leave the object reusable.
2. There is no built-in reconnect/backoff; the only signals to drive one are `error(...)`, `connectedChanged`, and `Process.exited/runningChanged`, plus a plain `Timer`.
3. A trailing unterminated line at socket disconnect is discarded (`streamEnded` is not invoked for `Socket`).
4. An `IpcHandler` declared in any QML object created by the Omarchy shell's engine — including third-party plugin services and panels — registers into the single process-wide registry and is reachable via `qs ipc -p "$OMARCHY_PATH/shell" call <target> <fn> …` (or the `omarchy-shell` wrapper). Omarchy imposes no filtering; the only constraints are Quickshell's: globally unique `target`, ≤10 args, types limited to `string/int/bool/real/color/void`, explicit type annotations, and "Not ready" responses during a live reload window.
5. `qs ipc` only finds instances on the same `WAYLAND_DISPLAY`/`DISPLAY` unless `--any-display`, and resolves `-p` by MD5 of the absolute `shell.qml` path — so the path must match how the shell was launched (symlink-resolved or not, exactly as given).
6. `Process.exec({command, environment, …})` sets environment per launch; `processId` is available while running and is `null` otherwise; `running=false` is SIGTERM-only, destruction is SIGKILL, and a missing binary emits `runningChanged` without `exited`.
7. `Quickshell.env("XDG_RUNTIME_DIR")` returns the string or `null`; `FileView` with `watchChanges` can observe socket-adjacent marker files, and `Quickshell.processId` gives the host PID.
