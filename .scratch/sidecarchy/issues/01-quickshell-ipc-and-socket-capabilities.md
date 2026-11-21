# Quickshell 0.3.1 IPC and socket capabilities

Type: research
Status: resolved
Blocked by: —
Map: ../map.md

## Question

What does Quickshell 0.3.1 give a plugin for talking to an out-of-process backend and for exposing its own IPC? Specifically: does `Quickshell.Io.Socket` (or equivalent) provide a Unix-socket **client** usable from QML with a `DataStreamParser`; what does `IpcHandler` expose and how is it invoked from the CLI (`qs ipc`), and does it work inside a hosted plugin under Omarchy's single shell instance; can a `Process` set `environment` per-launch and read `processId`; are there any reconnect/backoff primitives. Cite the v0.3.0 docs and v0.3.1 source.

Findings go to `research/01-quickshell-ipc.md`.

## Answer

Full findings with citations: [../research/01-quickshell-ipc.md](../research/01-quickshell-ipc.md)

- `Quickshell.Io.Socket` is a `QLocalSocket` client: `path`, `connected` (write to connect/disconnect), `parser` (inherited from `DataStream`), `write()`, `flush()`, signals `connectedChanged`/`error`. `SplitParser` (default `\n`) delivers one `read(line)` per delimiter; a trailing partial line at disconnect is dropped (`streamEnded` is never called for sockets).
- No auto-reconnect: a successful connect clears `targetConnected`, so peer-close just flips `connected=false` (object reusable). A **failed** connect (no socket file / nobody listening) emits only `error(...)` — Qt emits no `disconnected` — leaving the `Socket` stuck with a dead inner socket; `connected=true/false` and `path` changes are all no-ops until the QML object is destroyed and recreated (same on master).
- `IpcHandler { target }` registers into one process-wide registry per engine generation. Functions/signals/properties need explicit types from `string|int|bool|real|color|void`, ≤10 args; `qs ipc -p <cfg> call <target> <fn> args…` MD5-hashes the absolute `shell.qml` path, finds the instance under `$XDG_RUNTIME_DIR/quickshell/by-path/`, filters by current display unless `--any-display`, and invokes via `QMetaMethod`. Returns "Not ready to accept queries yet." during a live reload.
- Plugin-hosted handlers work under Omarchy's single instance: `PostReloadHook::componentComplete` resolves the generation via `QQmlEngine::contextForObject`, so Loader/`createObject`-created plugin objects register immediately. Proof: Omarchy's Loader-hosted `Bar.qml` registers `target: "omarchy.bar"`; README says plugins may register extra targets; `shell.qml` imposes no filter. Only constraint is global `target` uniqueness (duplicates warn and are ignored).
- `Process`: `exec({command, environment, clearEnvironment, workingDirectory})` sets env per launch; `processId` is the pid while running, else `null`; `stdinEnabled` + `write()`; `signal(int)` → `kill()`. `running=false` → SIGTERM with no escalation; destructor → SIGKILL; missing binary emits `runningChanged` but not `exited`.
- No retry/backoff primitive exists (only QtQml `Timer`; `ElapsedTimer` is a stopwatch).
- `Quickshell.env("XDG_RUNTIME_DIR")` returns string or `null`; `FileView` offers `watchChanges`/`fileChanged`, `atomicWrites`, `loadFailed`; `Quickshell.processId` gives the host pid.
