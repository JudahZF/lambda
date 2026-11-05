# Remote control: pairing and certificate pins

Lambda remote control uses TLS and binary WebSocket messages. It does not carry
audio. The applications listen on all IPv4 interfaces. `ServerConfig::bind` selects
the listener address, and `ServerConfig::advertise` enables DNS-SD. Tests use
loopback with advertisement disabled, except the ignored discovery test.
`ServerConfig::pairing` permits new pairing only when the operator can read a code. The default TCP port is
**5190**; the host settings keep the port (`--port` on both apps). Each binary
message contains exactly one CBOR item. The server caps both a frame and a
reassembled message at **1 MiB**.

## Operators

1. Start the engine with its persistent data directory. `Server::start` creates
   one self-signed certificate and private key on first use. It reuses them on
   later starts. Keep this directory when you upgrade or move the engine.
2. On the remote client, select the engine address and connect without a code
   (in the desktop: the Connect screen, or `lambda --remote HOST[:PORT]`). On
   first use, `RemoteLink::connect(address, None, name, client_directory)`
   returns `RemoteError::PairingRequired`. The engine receives a pairing
   prompt.
3. Show the prompt through `Server::try_pairing` or
   `Server::recv_pairing_timeout`. A desktop host can show it in its local UI;
   `lambda-engine serve` prints each new code once, only when stdout is a
   terminal. Non-terminal serve disables new pairing; it still accepts saved
   tokens. Restart in an interactive terminal to pair a new client. This is an operator
   action, not a routine log event. Client names are untrusted plain text.
4. Read the six-digit code at the engine. Enter it on the client, then connect
   again with `Some(PairingCode)`. The code expires after five minutes. A live
   server has at most five failed attempts across **all** connections and
   successive codes, including expiry. Requests do not reset that counter.
5. A successful code is single-use. The client saves its token and certificate
   fingerprint. Later connections use them without asking for a new code.

The attempt budget survives code expiry. A locked server stays locked
**after expiry**. Successful pairing or a local reset clears the counter. A locked server sends no new
prompt and makes no new code. Only the local operator can clear the lock:
call `Server::reset_pairing` (the desktop Reset pairing button), or restart
the engine. The next request then creates a new code. Reset is not exposed to
remote peers. The reset also cancels a live code; paired clients stay paired.

In this version the desktop shows Reset pairing only in the pairing prompt.
After a lock, no new prompt comes, so when the last prompt closes, restart the
desktop app to clear the lock.

The server emits at most 16 queued pairing prompts. The host should drain them
promptly. A repeated request for a live code may emit the same code with a
shorter remaining lifetime. An expired prompt is not evidence that its code
still works; the server checks the deadline again at submission.

### Trust on first use

The first pairing connection does not use a public certificate authority. TLS
still checks that the server owns the private key of the presented certificate.
After successful pairing, the client pins **SHA-256 of the complete DER leaf
certificate**, not the public key, certificate name, or PEM text.

Trust on first use does **not** prevent an active attacker from relaying the
first pairing on an untrusted network. Pair on a trusted network. For a stronger
first-use check, compare the engine's `Server::certificate_fingerprint()` with
the client's `RemoteLink::certificate_fingerprint()` through a trusted separate
channel before you use the engine. Do not treat discovery records as proof of
identity.

If a saved pin differs from the presented certificate, the client refuses TLS
**before it sends a token or code**. Supplying a new code does not bypass a saved
pin. Do not automatically delete the pin or retry unpinned. Check the engine and
the reason for the certificate change first. To approve a deliberate replacement,
stop the client and remove its credential file for that address, then pair again
on a trusted network.

### Storage and revocation

The server stores:

- `tls/identity.der`: four big-endian bytes giving the certificate length,
  followed by its DER certificate and its PKCS#8 DER private key. One atomic
  file keeps certificate and key updates together.
- `clients/<sha256-token-hex>.token`: the 32-byte SHA-256 digest of an issued
  random 32-byte bearer token. The server never stores the raw token.

A remote client stores:

- `<sha256-address-hex>.client` in the supplied client directory: version byte
  `1`, the 32-byte token, and the 32-byte pinned certificate digest. The address
  is canonical `host:port` or `[IPv6]:port`. A different address has a separate
  credential file, even if it reaches the same engine.

Writes use a fresh file, file sync, atomic rename, and parent directory sync.
On macOS and Linux, private directories use mode `0700` and newly written files
use `0600`. The desktop keeps one directory per saved engine,
`<data>/remote-clients/<sha256-hex of the address as entered>/`. It contains
the `address` file (the address as a CBOR text string) and the `.client`
credential file. Forget on the Connect screen removes the directory. The
engine stores hashed tokens under
`<data>/clients/` and its identity under `<data>/tls/`. Protect backups of all
three directories. A client token is a bearer
credential and must not appear in logs, URLs, HTTP headers, or crash reports.

The server loads token digests at startup. To revoke a client, stop the server,
remove its `.token` file, and start the server again. This also closes existing
sessions. If all clients must be revoked, remove all `.token` files while the
server is stopped. Do not delete the TLS identity merely to revoke a token.
Malformed existing identity or credential files cause an error; they never
silently trigger a new identity or unpinned connection.

## Client authors

### TLS and WebSocket endpoints

Use TLS, then a normal RFC 6455 handshake to one of these paths:

- `/pair`: a transport-level pairing exchange, then the Lambda hello.
- `/control`: the Lambda hello with an existing token, without a pairing exchange.

Other paths return HTTP 404. Text data messages are not accepted. WebSocket ping,
pong, and close control frames are supported. Both endpoints use the same
certificate and frame limits. There is no bearer token in the WebSocket HTTP
handshake.

The server permits at most **8 TLS/WebSocket handshakes**, **8 unauthenticated
control sessions**, **2 pairing sessions**, and **64 total sessions**. Pairing
waits use their own budget, not the control budget. TLS and WebSocket setup, the
first pair-request and each token hello have a 10-second deadline. Only the
pair-code read has a five-minute deadline after a valid pair-request. Writes have
a five-second deadline. There are at most 4096 stored tokens.

Each authenticated server session has a bounded backlog of **128 messages**.
When it fills, the control thread detaches that client without blocking other
clients. The transport then closes, at most after an in-progress write's deadline.
Reconnect and subscribe with `Since` to recover state. This is also how the server
limits slow readers whose individual writes still make progress.

### Pairing CBOR schema

Pairing is at the WebSocket layer because `ClientHello` contains a token but has
no client-name or pairing-code field. It does not change `lambda-protocol`.
Pairing messages are definite CBOR arrays. Integer tags have these meanings:

```cddl
pair-request = [0, client-name: tstr] ; 1..128 UTF-8 bytes, no control characters
pair-code    = [1, code: tstr]        ; exactly six ASCII decimal digits
pair-ok      = [2, token: bstr .size 32, certificate-sha256: bstr .size 32]
pair-failed  = [3, reason: 0..3]
pair-ready   = [4, maximum-window-seconds: uint]
; reason 0 = wrong code; 1 = locked; 2 = expired; 3 = server storage failure
```

Sequence on `/pair`:

1. Send `pair-request` with the client name.
2. Receive `pair-ready`, or `pair-failed` with locked when pairing is disabled
   or its attempt budget is exhausted. Its current window value is 300. It is a protocol
   maximum, not a promise that an existing code has 300 seconds left.
3. If the operator has no code yet, close this connection. The local prompt is
   already queued. Reconnect on `/pair` when the code is available. Or keep this
   connection open and submit the code within the deadline.
4. Send `pair-code`. The server answers once with `pair-ok` or `pair-failed`.
   It closes after failure. A new connection does not reset failed attempts.
5. Check that `certificate-sha256` equals the SHA-256 digest of the certificate
   from **this TLS session**. Persist the token and pin before sending commands.
6. Send one `lambda_protocol::ClientMessage::Hello` with the issued token.

On `/control`, send that hello as the first binary message. Validate the saved
pin during TLS, before the WebSocket handshake and before sending the token.

The server decodes only the hello envelope and body before authentication;
it rejects request bodies without decoding them. The server checks the hash of the hello token against every stored digest. Byte
comparisons have no secret-dependent early exit, and the token search does not
stop at the first match. If authentication fails, it sends
`EngineMessage::Refused` with `RefusalReason::Unauthorized` and closes. An
authenticated session gets one `ClientHandle`. The server removes the token from
the hello before passing it to the trusted in-process hub.

After the hello, each binary message is one `ClientMessage` or `EngineMessage`,
encoded with `lambda_model::cbor`. The protocol version check and engine replies
belong to the control loop, not to the TLS server. A second hello on the same
WebSocket is invalid. Responses and broadcasts preserve the hub's order.
Unknown top-level ClientMessage variants are optional extensions and are ignored.
A known Request with an unknown inner enum value receives a matching
`Response::Failed(Failure::Unsupported)`; it is not silently dropped. Show uploads
have a total document cap of 16 MiB, separate from the 64 KiB chunk cap.

### Rust remote client API

```rust,ignore
let link = RemoteLink::connect(address, pairing_code, "Monitor desk", client_dir)?;
link.send(ClientMessage::Hello(ClientHello {
    version: PROTOCOL_VERSION,
    token: None, // RemoteLink inserts its private stored token.
}))?;
let reply = link.recv_timeout(Duration::from_secs(2))?;
```

`RemoteLink` does **not** send a Lambda hello automatically. Its caller sends
one first, as it does through an in-process `ClientHandle`. `send` is nonblocking;
`try_recv` and `recv_timeout` return typed engine messages. The background runtime
has bounded outbound and inbound queues of 128 messages. A full outbound queue
returns `RemoteError::Busy`. A stalled inbound consumer closes the connection
instead of growing memory without bound. Dropping the link closes and joins its
worker. It does not reconnect automatically or silently replace a pin.

### Engine restarts

The host restarts its engine when the clock fails or changes, when the show
selects another clock or rate, after a DSP fault, and on an operator restart
(architecture section 8.3). The WebSocket stays open. The client receives a new
`EngineMessage::Hello` with a new run ID, then `Capabilities`, then the current
`EngineMessage::Host` report. Its subscriptions are gone, MIDI learn included:
subscribe again with a snapshot. Requests sent while no engine runs wait and go
to the next engine.

### Host report

`EngineMessage::Host(HostReport)` tells a client the state of the engine's
host (architecture section 8.4):

- `clock`: `Running`, or `Waiting` with the reason. While the clock waits,
  controls work and audio is silent.
- `fault`: absent while the engine runs. `Dsp { retry_ms }`: a DSP task
  failed and the host starts the engine again after `retry_ms` milliseconds,
  counted from when it sent the report. Each resend gives the time left
  until the same retry deadline. Elapsed time alone does not trigger reports.
  `DspHalted`: DSP tasks failed too often, and the engine stays down until an
  operator restarts it on its machine. `Start`: the engine did not start, with
  the reason; the host tries again.
- `unadmitted`: why the show does not run on this engine. Empty: it runs.
- `midi` and `osc`: `Off`, `Running`, or `Failed` with the reason.
- `aes67`: present only while the show clock is AES67. The PTP state and
  grandmaster, the streams that SAP announces (a client patches a receive
  by session name), and the state of each show stream. The host does not
  fill it yet (AES67 plan, phase A4).
- `racks`: one entry per plug-in rack of the running plan, in strip order:
  its plug-in instances, its state (`Starting`, `Running`, `Recovering`, or
  `Fallback` with `Miss`, `Worker` or `Latency`), the counts of misses,
  worker faults, fallbacks and replacements, and the latency that the
  plug-ins report. `Fallback(Latency)` tells the operator that the plug-ins
  report more latency than the rack's reserve: raise the reserve with
  `Edit::SetLatencyReserve` (a recompile) to bring the rack back.

The host sends the report after each hello and capabilities, and again to every
client with an accepted hello whenever it changes, also while the engine is
down. A client hello received while the engine is down is checked at once:
an accepted hello gets the current host report without an engine hello or
capabilities. The next session sends the full greeting in the normal order.
A refused hello clears waiting requests and MIDI learn. A remote client cannot
restart the engine.

### Plug-ins

A `FxKind::Plugin` instance hosts a VST3 plug-in. Its parameters are not in
the static catalogue: the engine gives them.

- `Request::Plugin(PluginRequest::Catalog)` answers `Response::Plugins` with
  the plug-ins that the engine can load (class ID, name, vendor, version,
  native or Windows). Create an instance with `Edit::CreateFx` and
  `FxInstance::plugin`.
- `Request::Plugin(PluginRequest::Params(fx))` answers
  `Response::PluginParams` with the parameter list of that instance's
  plug-in: VST3 parameter ID, name, unit, normalized default, steps and
  read-only flag.
- Change a value with `Request::Set` and `ParamRef::Plugin(fx, id)`. Values
  are normalized, 0 to 1. The show keeps every value that a client sets;
  scenes and MIDI bindings use them like other FX parameters.
- `Request::Plugin(PluginRequest::State(fx))` saves the plug-in's current
  state blob into the show (as a committed `Edit::SetPluginState` delta when
  it changed) and answers `Response::PluginState`. `Edit::SetPluginState`
  loads a state, for example a preset. A state blob is at most 256 KiB.
- An engine that does not run plug-ins answers an empty catalogue and
  `Failed(Unsupported)` for parameters; it keeps plug-in instances as
  placeholders that pass audio through.

A show that cannot run its racks is not admitted; `Rejected` or the host
report's `unadmitted` gives the reason: `Racks` (more than 64),
`RackPlugins` (more than 8 in one rack), `RackBlock` (block over 256
frames), `PluginPlatform` (the platform is not qualified at this block
size), `RackWindow` (too little worker time in the block), `PluginWorkers`
(more worker processes than the cap) or `PluginCores` (no plug-in core
set).

### MIDI learn

To learn a MIDI binding, subscribe with `Subscribe::midi` set to `true`. The
host then sends `EngineMessage::Midi(MidiPattern)` for each MIDI message that
its inputs receive: the channel and the controller, note or program, without
the value. Only clients whose current subscription has `midi` set get these
messages. Each new subscription replaces the setting, and an engine restart
clears it. The host sends each pattern at most once per 250 ms and drops repeats
in that time. Bind a pattern with `Edit::SetMidiMap`.

### Not in version 1

- Per-client permissions. Every paired client has full control.

## Discovery

The server advertises `_lambda._tcp.local.` through pure-Rust `mdns-sd` 0.21,
without a system DNS-SD library. TXT properties contain `engine-id` (the stable
UUID) and `name` (the engine name). The UUID is the instance label and part of the
host label, so two engines with the same display name do not collide. The server
withdraws the advertisement when it stops.

`RemoteLink::discover(timeout)` browses within the supplied time window and
returns IPv4 addresses, names and engine IDs. The desktop browses on a background
worker; its Connect screen polls cached results without blocking. Explicit
addresses remain supported when multicast discovery is unavailable. Discovery
records are untrusted hints: they never replace certificate pins or pairing.
