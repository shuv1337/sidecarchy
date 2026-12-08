# Sidecarchy

The Omarchy plugin that turns an iPad running the companion [Sidecarchy](https://github.com/shuv1337/sidecarchy-ipad) iPad app (USB-C or encrypted mTLS Wi-Fi) or the OpenDisplay iPad app (USB-C) into an extra Hyprland display, driven by the native Rust sender in this repository.

## Language

**Sidecarchy**:
The Omarchy plugin (`dev.shuv.sidecarchy`): bar widget, panel, and controller QML. The user-facing product name.
_Avoid_: opendisplay plugin, the widget

**Backend**:
The `opendisplay-hypr` Rust process that creates the virtual output, captures, encodes, and streams to a receiver. Runs outside the shell process.
_Avoid_: sender daemon, the CLI (when meaning the running process)

**Receiver**:
An iPad running the Sidecarchy or OpenDisplay app, reachable over USB-C or paired encrypted mTLS Wi-Fi and identified after `hello` by its install ID.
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
The stable identity Sidecarchy stores for a chosen Receiver: its USB UDID (`udid:...`) or paired Wi-Fi receiver ID. Legacy unencrypted Wi-Fi selections require explicit pairing or USB selection.
_Avoid_: device id (ambiguous with the transient usbmux handle), address

**Install ID**:
The per-install UUID a receiver sends in `hello.id`. The identity Sidecarchy verifies after connecting (and binds to the pinned client certificate over mTLS Wi-Fi).
_Avoid_: device UUID, hello id

**Transport**:
The path to a receiver: wired USB-C through `usbmuxd` (default) or encrypted, mutually authenticated TLS 1.3 Wi-Fi (`--wifi-mtls`). Unencrypted Wi-Fi remains disabled and reconnect never switches transports.
_Avoid_: connection type, mode
