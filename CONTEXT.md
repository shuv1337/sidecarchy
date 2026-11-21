# Sidecarchy

The Omarchy plugin that turns an iPad running the OpenDisplay app into an extra Hyprland display, driven by the native Rust sender in this repository.

## Language

**Sidecarchy**:
The Omarchy plugin (`dev.shuv.sidecarchy`): bar widget, panel, and controller QML. The user-facing product name.
_Avoid_: opendisplay plugin, the widget

**Backend**:
The `opendisplay-hypr` Rust process that creates the virtual output, captures, encodes, and streams to a receiver. Runs outside the shell process.
_Avoid_: sender daemon, the CLI (when meaning the running process)

**Receiver**:
An iPad running the OpenDisplay app, reachable over Wi-Fi or USB, identified after `hello` by its install ID.
_Avoid_: device, iPad (when meaning the protocol peer), client

**Controller**:
The single Sidecarchy service instance that owns the backend relationship on behalf of every bar-widget instance.
_Avoid_: service (ambiguous with Omarchy's `service` kind), manager

**Managed output**:
A Hyprland virtual output the backend created and recorded in its ledger, so it can be removed on stop or swept on the next start.
_Avoid_: virtual display, monitor

**Session**:
One Backend process streaming to one Receiver, from Connect until stop. Runs as the transient user-service unit `sidecarchy-session`.
_Avoid_: connection (that is the socket), stream (that is the video)

**Lease**:
The Controller's open connection on the Backend's control socket. While held, the Session continues; once released, the Backend stops itself after a grace period unless a Controller reattaches.
_Avoid_: heartbeat, keepalive

**Control socket**:
The owner-only Unix socket a Backend exposes in controlled mode, carrying NDJSON `hello`/`state`/`stats`/`bye` events out and `status`/`stop` commands in.
_Avoid_: IPC, API, RPC

**Controlled mode**:
A Backend launched with `--control-socket`: it exposes the Control socket and is subject to the Lease. A Backend without the flag is a plain CLI run.
_Avoid_: daemon mode, plugin mode

**Session lock**:
The per-user `flock` every Session and recovery run takes first, making Sessions mutually exclusive and stale sweeps safe.
_Avoid_: pidfile, mutex

**Recover**:
The Backend operation that removes Managed outputs left behind by a Session that died without cleanup, and reconciles the ledger. Never touches a live Session.
_Avoid_: cleanup, sweep (that is the internal mechanism)

**External session**:
A Backend started by hand from the CLI rather than by the Controller. Detected and reported by Sidecarchy, never attached to or stopped.
_Avoid_: rogue process, foreign session

**Selection key**:
The stable identity Sidecarchy stores for a chosen Receiver: its install ID over Wi-Fi, its UDID over USB, or — for receivers that advertise no install ID — a pinned address marked unverified.
_Avoid_: device id (ambiguous with the transient usbmux handle), address (only the fallback)

**Install ID**:
The per-install UUID an OpenDisplay receiver advertises in mDNS TXT `id` and sends in `hello.id`. The only identity Sidecarchy verifies after connecting.
_Avoid_: device UUID, hello id

**Transport**:
The path to a receiver: Wi-Fi (plain TCP, mDNS-discovered) or USB (usbmuxd). A receiver may be reachable over both.
_Avoid_: connection type, mode
