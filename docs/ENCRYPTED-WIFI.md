# Experimental encrypted Wi-Fi transport

The Omarchy panel, discovery and the default CLI continue to use wired USB.
This opt-in path is for a compatible TLS receiver, not the stock OpenDisplay
iPad app. It does not make the stock receiver's plaintext LAN listener safe.
Do not publish this as supported iPad Wi-Fi until the receiver counterpart and
physical-device tests are complete.

## Receiver contract

- Serve OpenDisplay protocol v3 inside TLS 1.3 with ALPN `opendisplay/3`.
  Send the OpenDisplay `hello` only after TLS has verified the sender.
- Present a server certificate with the DNS name or IP address the user will
  enter. Issue it from a dedicated private CA trusted out of band by the sender.
  Do not trust arbitrary public CAs or certificates learned from the network.
- Require a client certificate and authorize only this pairing's sender
  certificate or dedicated sender CA. Do not allow unauthenticated TLS clients.
- Do not expose a plaintext LAN listener or unencrypted auxiliary control
  channel. Keep frames, cursor and all touch/control on the authenticated
  connection. Leave any USB-only listener on its USB path.
- Provision certificates and keys out of band. Keep private keys off the
  repository and install the sender key with mode `0600`. To replace or revoke
  a pairing, replace the authorized credentials on the relevant endpoint;
  there is no trust-on-first-use or in-app enrollment in this change.

## Sender CLI

```sh
opendisplay-hypr --transport wifi --host ipad-pair.example --port 9000 \
  --wifi-ca receiver-ca.pem --wifi-client-cert sender-cert.pem \
  --wifi-client-key sender-key.pem
```

Use a DNS name or bare IP as `--host`, without a port in that argument. The
sender matches it to the certificate, requires the receiver to request client
authentication, and requires the OpenDisplay ALPN. There is no mDNS bootstrap,
system CA trust, protocol downgrade, plaintext retry, or automatic change to
USB. Every reconnect runs a new TLS handshake against the same configured
identity. A failure is logged to stderr rather than starting an unverified
session.

## Validation

The loopback receiver tests exercise bidirectional traffic, wrong CA and
name, rejected client credentials, missing client authentication and ALPN,
plaintext on reconnect, and local key-file handling. Still required before
offering Wi-Fi in the panel or production releases: a compatible receiver,
physical iPad pairing, video and touch smoke checks, and a disconnect/reconnect
test on real hardware.
