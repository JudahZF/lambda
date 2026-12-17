# Remote control: pairing and certificate pins

Lambda remote control uses TLS and binary WebSocket messages. It does not carry
audio. The server is `lambda_host::server`. The client is the `lambda-client`
crate, which has no audio and no engine; the desktop app uses it for every
remote engine, and the tablet apps will use it. Its `wire` module holds the
pairing tags, the frame limits and the frame I/O that both ends share. The applications listen on all IPv4 interfaces. `ServerConfig::bind` selects
the listener address, and `ServerConfig::advertise` enables DNS-SD. Tests use
loopback with advertisement disabled, except the ignored discovery test.
`ServerConfig::pairing` lets remote requests make a code, only when the operator can read it.
`Server::listen_local` adds the local socket, which opens pairing on a service (see
"Pairing on a service"). The default TCP port is
**5190**; the host settings keep the port (`--port` on both apps). Each binary
message contains exactly one CBOR item. The server caps both a frame and a
reassembled message at **1 MiB** (`MAX_MESSAGE_BYTES`). So that every client
can still subscribe, the engine refuses a change after which its snapshot or
the change's delta could be larger: `Rejected` with `Limit::Message` (needed
and available in bytes). Every change that commits passes this check: edits,
show loads, new shows, Save As, renames, scene recalls and their undo, and
the changes of a followed engine. A structural change counts the snapshot
with every value at its widest, so a later parameter set that adds no
parameter key always fits; a set that adds plug-in or FX parameter keys
counts 16 bytes for each. An answer that is larger anyway comes as
`Failed(TooLarge)`, and the client stays connected.

## Operators

1. Start the engine with its persistent data directory. `Server::start` creates
   one self-signed certificate and private key on first use. It reuses them on
   later starts. Keep this directory when you upgrade or move the engine.
2. On the remote client, select the engine address and connect without a code
   (in the desktop: the Connect screen, or `lambda --remote HOST[:PORT]`). On
   first use, `RemoteLink::connect(address, None, name, &store)` returns
   `RemoteError::PairingRequired`. The engine receives a pairing
   prompt.
3. Show the prompt through `Server::try_pairing` or
   `Server::recv_pairing_timeout`. A desktop host can show it in its local UI;
   `lambda-engine serve` prints each new code once, only when stdout is a
   terminal. Without a terminal, a request makes no code and gets
   `pair-failed` with locked; saved tokens still work. Open pairing with
   `lambda-engine pair` (see "Pairing on a service"). This is an operator
   action, not a routine log event. Client names are untrusted plain text.
4. Read the six-digit code at the engine. Enter it on the client, then connect
   again with `Some(PairingCode)`. The code expires after five minutes. A live
   server has at most five failed attempts across **all** connections and
   successive codes, including expiry. Requests do not reset that counter.
5. A successful code is single-use. The client saves its token and certificate
   fingerprint. Later connections use them without asking for a new code.

A code that a remote request makes (steps 2 and 3) pairs a client that only
views, unless the operator gives it more first. The desktop's pairing
prompt says which access the code gives and offers Full, View and the mix
of each bus of this machine's show: a pick changes the access of the same
code (`Server::set_pairing_access`), before the client enters it. On a
headless engine, `serve` prints the access with the code and how to get
another: run `lambda-engine pair` (full control) or `pair --mix BUS` (see
"Pairing on a service") and give the client the new code that it prints.
A client with full control also makes a code for any access in Setup,
Clients, Remote clients ("New code"). A client that has a code connects with it and
does not ask for one.

### Client access

Each paired client has one access, stored with its token on the engine. The
engine's server checks every request of a remote client against it, before
the engine sees the request; the UI only follows it.

- **Full**: every request. The local desktop UI, MIDI and OSC always have
  full access. A client paired with `lambda-engine pair` (no option) has
  full access; pair the other engine of a protected group so, as it must
  send the requests between the two engines.
- **Mix** of one or more buses: it reads the show and the meters, and
  changes only the level, pan and on of each send into those buses (a fader move on a
  missing send adds it, `Edit::AddSend`: from a channel, pre-fader, at
  every default but its level), and the fader and mute of those
  buses. Not their processing (pan, inserts, EQ), not channels, the patch,
  scenes, shows, presets, the setup, talkback, the generator, and no solo
  or cue, on Cue A or Cue B: solo and solo in place change what an
  operator hears and, armed, what the audience hears, so only a full
  client changes them (decided 25 November 2026; a monitor engineer who
  solos on Cue B pairs with full access). A smaller grant, solo only on a
  cue bus that a full client gives to it and only of strips that feed its
  mix, is not offered: a solo is show state that every operator on that
  cue bus hears, solo in place on it changes the main outputs, and the
  server checks access without the show, so it could not refuse either.
  Its UI shows the personal mix of its first bus (the sends
  as faders, the bus master, paging, and groups of sends that stay on the
  client and send only these requests) and the meters, and nothing that it
  cannot use: no operator notice either. It suits a musician's personal
  monitor mix.
- **View**: an observer of the mix. It reads what it needs to draw the
  show (the show, meters, the host report and settings, scene bodies and
  plug-in states by reference, plug-in editor pictures) and changes
  nothing. It does not download show, preset or recording files, does not
  see the paired clients or the plug-in VM's screen. Its UI shows every
  control off, with "View only", and says why on hover; a control that
  its access refuses says so ("View access cannot download recordings").

The rule for each request, as `Access::allows` applies it ("yes": the
server passes it on; every change not listed needs full access):

| Request | View | Mix |
| --- | --- | --- |
| `Subscribe` | yes, without `listen` and `midi` | yes, the show, telemetry and strip meters only |
| `Set`, `Transaction`, `Changes` | no | only the sends into its buses (level, pan, on; `AddSend` from a channel, pre-fader, default values but the level) and its buses' fader and mute |
| show `List`, `Autosaves` | yes | no |
| show `Download` (a show file) | no | no |
| plug-in `Catalog`, `Params`, `Picture`, `StopPicture`, `GetState` | yes | no |
| host `Read`, recorder `Refresh` | yes | no |
| recorder `Download` (a recording) | no | no |
| `Clients(List)` (the paired clients) | no | no |
| VM screen `Picture`, `StopPicture` | no | no |
| preset `List` | yes | no |
| preset `Get`, `Export` (a preset's content, a file) | no | no |
| scenes, solo, `ClearSolo`, `Loudness`, `HandOver`, `Peer` | no | no |

The server has no show, so it cannot tell the strips that feed a mix
client's buses from the others: a mix client may meter any strip.

A refused request changes nothing and gets `Failed(ViewOnly)` or
`Failed(MixOnly)`. In Setup, Clients, Remote clients ("Show remote clients", full
access only) lists each paired client with its name, access and when it
was last seen in this run of the engine, each with "Change…" (which opens
its access picker and Apply) and Revoke; under the list, "A new client"
says the access to give, with "Change…" to pick another, and makes a code
for it. A
change closes the client's sessions: it connects again by itself, with the
new access. A token paired before access existed has full access and no
name.

### Surface lock

Lock (in Setup, Clients, above Remote clients, on the Connect screen, and as a soft key) blocks every
control of that one UI until the operator unlocks it, with an optional PIN
that only that UI keeps, in memory. Meters run on and the screen says
"Locked". Without a PIN, Unlock needs two presses. The lock guards against
a stray touch by a passer-by. It is not a security boundary: give a client
that must not change the show View or Mix access instead.

The attempt budget survives code expiry. A locked server stays locked
**after expiry**. Successful pairing or a local reset clears the counter. A locked server sends no new
prompt and makes no new code. Only the local operator can clear the lock:
call `Server::reset_pairing` (the desktop Reset pairing button), or restart
the engine. The local socket does not clear the lock. The next request then creates a new code. Reset is not exposed to
remote peers. The reset also cancels a live code; paired clients stay paired.

In this version the desktop shows Reset pairing only in the pairing prompt.
After a lock, no new prompt comes, so when the last prompt closes, restart the
desktop app to clear the lock.

The server emits at most 16 queued pairing prompts. The host should drain them
promptly. A repeated request for a live code may emit the same code with a
shorter remaining lifetime. An expired prompt is not evidence that its code
still works; the server checks the deadline again at submission.

### Pairing on a service

A service, such as the Lambda appliance under systemd, has no terminal and no
window for a prompt. Its operator opens pairing from a shell on the same
machine, on the console or over SSH:

```sh
sudo lambda-engine pair            # on the appliance (NixOS module): full access
lambda-engine pair --data-dir D    # as the engine's user, with its data directory
sudo lambda-engine pair --view     # a client that only views
sudo lambda-engine pair --mix "Drums IEM" --mix "Bass IEM"   # a mix client
```

1. `pair` connects to `<data>/local.sock`. The socket has mode `0600` and the
   engine accepts a peer only if the peer's user (`SO_PEERCRED`) is the
   engine's user or root. Other users get "only the engine's user or root
   can pair".
2. The engine returns the live code for the same access, or makes a new one
   for five minutes, and `pair` prints it with its time left. A second
   `pair` for the same access within that time prints the same code; one
   for another access makes a new code, and the earlier code no longer
   works. `--mix` names buses of the running show; a name that no bus or
   more than one bus has fails with "no single bus of the running show is
   named NAME".
3. On the remote client, connect to the engine and enter the code (step 2 and
   4 of "Operators"). A request on `/pair` now gets `pair-ready`, because a
   live code exists. After a successful pairing, or when the code expires,
   remote requests are refused again until the next `pair`.

The attempt budget is the same as for any code. Five wrong codes lock pairing,
and `pair` then fails with "pairing is locked"; restart the service to clear
the lock. A failed `pair` does not change the code or the counter.

### Pairing the two engines of a protected group

The engine that follows (architecture section 8.8) is a remote client of
the engine in control. Either engine can follow, so each pairs once with
the other, like any client. On each engine in turn:

1. On the other engine, run `lambda-engine pair` (full access, no option)
   and read the code.
2. On this engine, as its user (on the NixOS appliance, `sudo -u lambda`),
   run `lambda-engine pair-peer --code DDDDDD`. It connects to the peer
   address in this engine's settings, pairs, and saves the token and pin in
   `<data>/peer-client/` with a `FileStore`. It refuses a caller that does
   not own that directory, because the engine could not read files that
   another user writes there.
3. The running engine uses the saved credentials at its next attempt
   (within 2 s). While it follows, its host report shows `Link` until then.

The pin rules are the same as for every client: a changed certificate of
the other engine stops the link until the operator removes the credential
file and pairs again.

### Hand-over

On the engine in control, `lambda-engine hand-over` (as the engine's user
or root; `sudo lambda-engine hand-over` on the appliance) asks the Tunnel
master to switch the protected group to the other engine. It sends
`Request::HandOver` to the engine through the local socket. The engine
answers `Done` once the request is sent to the master; the switch comes
later, and the other engine takes control only when it has every edit. It
answers `PeerNotReady` with the reasons while the other engine is not
ready (none: it does not follow this engine), and `PeerNotReady([Syncing])`
while the other engine's last status is from before the last commit here:
ask again a moment later. It answers `Failed(NotInControl)` on
the engine that follows, `Failed(NotProtected)` on a standalone engine,
and `Failed(NoMaster)` when the request could not be sent. A remote
client sends the same request; the desktop shows it as "Return to main"
on a backup in control whose main is ready.

The local socket protocol is one ASCII request line and one reply line, each
ending with `\n`. It is internal to `lambda-host` (`server::local`), and is
not part of the control protocol:

| Request | Reply |
| --- | --- |
| `pair` | `code DDDDDD SECONDS` for a full client, or `locked` |
| `pair view` | the same, for a client that only views |
| `pair mix` and a tab before each bus name | the same, for a mix client; or `no-bus NAME` |
| `hand-over` | `done`, `not-protected`, `not-in-control`, `no-master`, or `not-ready REASONS` |
| other | `unknown` |

A peer of another user gets `refused`; a failure in the engine gets `failed`.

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
- `clients/<sha256-token-hex>.access`: the client's name and access, as the
  CBOR array `[tstr, access]`. The server writes it before the token. A
  token without one has full access.

A remote client stores one `Credentials` record per address through the
`CredentialStore` trait: `load` before TLS, and `save` once after pairing,
before `RemoteLink::connect` returns. The store never deletes a record by
itself. The address is canonical `host:port` or `[IPv6]:port`. A different
address has a separate record, even if it reaches the same engine. The record
(`Credentials::to_bytes`) is version byte `1`, the 32-byte token, and the
32-byte pinned certificate digest. A store returns `ErrorKind::InvalidData`
for a record that is not valid; the link reports `RemoteError::InvalidStore`.

- `FileStore` (the desktop) keeps `<sha256-address-hex>.client` in its
  directory.
- A mobile app implements `CredentialStore` on the platform keystore (the
  Android keystore is planned) and keeps the same record.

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

The server loads token digests at startup. To revoke a client, use Revoke in
Setup, Clients, Remote clients: the server removes its files and closes its sessions
at once. Without a client with full control, stop the server, remove its
`.token` and `.access` files, and start the server again. If all clients
must be revoked, remove all of them while the server is stopped. Do not delete the TLS identity merely to revoke a token.
Malformed existing identity or credential files cause an error; they never
silently trigger a new identity or unpinned connection.

## Client authors

### TLS and WebSocket endpoints

Use TLS, then a normal RFC 6455 handshake to one of these paths:

- `/pair`: a transport-level pairing exchange, then the Lambda hello.
- `/control`: the Lambda hello with an existing token, without a pairing exchange.

A request that is not a WebSocket upgrade gets a web client file, or HTTP
404 (see "Web client"). An upgrade on another path returns HTTP 404. Text
data messages are not accepted. WebSocket ping,
pong, and close control frames are supported. A client that cannot send a
WebSocket ping (a browser) sends `ClientMessage::Ping`; the server answers
`EngineMessage::Pong` itself. Both endpoints use the same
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

After an accepted hello, the server sends `EngineMessage::Access` with the
client's access, then the engine's answers follow. See "Client access" below.

After the hello, each binary message is one `ClientMessage` or `EngineMessage`,
encoded with `lambda_model::cbor`. The protocol version check and engine replies
belong to the control loop, not to the TLS server. A second hello on the same
WebSocket is invalid. Responses and broadcasts preserve the hub's order.
Unknown top-level ClientMessage variants are optional extensions and are ignored.
A known Request with an unknown inner enum value receives a matching
`Response::Failed(Failure::Unsupported)`; it is not silently dropped. Show uploads
have a total document cap of 256 MiB (`MAX_SHOW_BYTES`), separate from the
64 KiB chunk cap. A client has at most one show upload and one state upload
in progress; offset 0 starts a new one in place of the old. The uploads of
all clients together hold at most 288 MiB by their declared totals
(`UPLOAD_BYTES`): a first chunk past it fails with `UploadBusy`, and
nothing starts. An upload with no chunk for 30 s (`UPLOAD_EXPIRY`) expires:
its next chunk fails with `UploadExpired`; start again at offset 0. An
uploaded show holds its states' bytes, or names only states that the engine
has (the stored file then gets their bytes); a state that the engine does
not have fails the upload with `StateNotFound`, and nothing is stored.

### Versions

The hello carries `ProtocolVersion` (CDDL `version`, `[major, minor,
build]`). Two peers talk when the major version and the pre-release build
are the same; a minor version adds only optional keys and new top-level
messages. Before the first release, version 1.0 changes in place, and the
pre-release build (`PRERELEASE_BUILD`, one constant in `lambda-protocol`)
rises with each change that a peer of the build before cannot read: a
message or the show model. A peer from before the build number sends
`[1, 0]`, which reads as build 0. At the first release the build goes, and
the major and minor rules alone apply.

A mismatch fails at the hello, in both directions, never later with a
decode error:

- An engine refuses the hello of a client of another major or build with
  `Refused(UnsupportedVersion)` and closes. A client that gets an engine
  hello of another major or build (an engine from before this check
  accepts it) stops there and does not subscribe.
- The UI shows both cases in words on the Connect screen and as the
  notice: "This client and the engine are different versions. Update both
  to the same version." Pairing itself carries no version, so a client
  pairs and then gets this message at its first hello.
- The two engines of a protected group check each other the same way: the
  engine that follows reports `NotReady::Link` with "the two engines are
  different versions; update both to the same version".
- The web client is served by the engine it connects to (below), so it is
  always of the engine's build.

### Rust remote client API

```rust,ignore
let store = FileStore::new(client_dir);
let link = RemoteLink::connect(address, pairing_code, "Monitor desk", &store)?;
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

The link sends a WebSocket ping every 2 s (`PING_INTERVAL`) and closes when it
receives nothing for 6 s (`SILENCE_LIMIT`). The server answers every ping, so a
silent link means that the network is gone, for example after a Wi-Fi loss.

### Reconnect after link loss

`Connection::start(open)` runs a `RemoteLink` on a background thread for a UI
thread: `send`, `try_recv`, `state` and `failure` never block. `open` makes one
link and is called again for each reconnect, so it must use stored credentials;
a pairing code is single-use.

- A link that was open and then fails with a transient error
  (`RemoteError::is_transient`: the network or the engine went away) opens
  again without operator action. The first wait is 0.5 s (`RECONNECT_FIRST`);
  it doubles to at most 5 s (`RECONNECT_MAX`). There is no limit on the number
  of attempts. The state is `Connecting` meanwhile.
- Pairing, pin, address and storage errors, and every error before the first
  open, close the connection (`Closed`) with the error in `failure`.
- Messages queued before a loss are dropped, so the hello is the first message
  on each new link.

The server keeps no state for a closed session. After each reconnect, the
client sends a new hello and subscribes again: with `Since` and its revision if
the engine hello has the same run ID, else with a snapshot. The console starts a handshake on each transport open.
The desktop tracks `Connection::opens` so it detects a reconnect even
between two polls. The subscription answer can precede the missed deltas.
The console waits for its advertised revision before enabling controls.
A reconnect does not touch audio: the engine runs on without the client.

### Engine restarts

The host restarts its engine when the clock fails or changes, when the show
selects another clock or rate, after a DSP fault, on an operator restart,
and after a `HostRequest::Restart` or a settings change that needs a new
session (architecture section 8.3). The WebSocket stays open. The client receives a new
`EngineMessage::Hello` with a new run ID, then `Capabilities`, then the current
`EngineMessage::Host` report. Its subscriptions are gone, MIDI learn included:
subscribe again with a snapshot. Requests sent while no engine runs wait and go
to the next engine.

### Answers that come later

`Save`, `SaveAs`, `Load`, `LoadAutosave`, `Autosaves` and the last chunk of
a show `Upload` read or write a whole show on the engine's storage thread.
Their answer comes when that work ends, so answers to later requests, deltas
and meters can come first: match each answer by its request ID. A `SaveAs`
or a load commits its `Change::Show` delta just before its answer. A `Save`
that comes while another `Save` runs is answered by one more save after it,
which stores the show as it is then. Each answer belongs to the running show
that the request was made on: when that show stops running first (a load, a
new show, a takeover), a waiting `Save`, a `SaveAs`, a load and a scene
capture change nothing and fail with `Failed(ShowChanged)` (failure 21); a
`Save` that already took its show stores that show, under its own ID.
`LoadAutosave` names the autosave by the
`hash` of its `Autosaves` entry; `Failed(AutosaveGone)` means that the engine
wrote newer ones since the list and that one is gone: list them again.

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
- `plugins` (key 12): absent unless plug-ins do not run on this host: the
  helper programs `sp-plugin-scanner` and `sp-plugin-worker` are not in
  the helper directory. In words, with the remedy. The host then scans
  nothing and records no plug-in failure.
- `recovery`: absent unless the stored running show did not load at the
  host's start. The reason, where each file that did not load is now (the
  host moved it aside and never deletes it), the autosave generation that
  runs (absent: the last running show, repaired, or a new empty show), and
  the scenes whose stored values were lost (their bodies were missing or
  damaged; they recall nothing until updated). It stays until a client
  sends `HostRequest::DismissRecovery`, for every client.
- `recall` (key 81): absent unless the last ramped recall did not apply
  all of its end values (the switches and other values that change when
  the ramp ends) because the show changed during the ramp: a value that
  the show no longer accepts, or a tap change whose new plan no longer
  fits. It names the scene (absent: the undo of a recall) and those
  values. Every other value applied, and the pointers name the scene. It
  stays until the next recall, its undo or a show load.
- `midi` and `osc`: `Off`, `Running`, or `Failed` with the reason.
  `midi` covers the MIDI map ports; with only a surface set it is `Off`.
- `surface` (key 11, absent: the settings name no surface): the state of
  each unit of the Mackie Control surface, left to right: `Connected`,
  `NoAnswer` (the ports are open, but the unit sent nothing or stopped
  answering the device query: off, or not in Mackie Control mode) or
  `PortLost` with the name of a missing port.
- `aes67`: present only while the show clock is AES67. The PTP state and
  grandmaster, the streams that SAP announces (a client patches a receive
  by session name), and the state of each show stream. The host fills it
  at each report while an AES67 session runs.
- `racks`: one entry per plug-in rack of the running plan, in strip order:
  its plug-in instances (also the disabled ones of the rack: slots that
  are off), its state (`Starting`, `Running`, `Recovering`, or
  `Fallback` with `Miss`, `Worker`, `Latency` or `Switch`), the counts of misses,
  worker faults, fallbacks and replacements, the latency that the
  plug-ins report, and where the rack runs (`runtime`, key 7: `Linux` for
  native and Wine workers, `Vm` for the Windows plug-in VM, or `None` with
  the reason `NotInstalled`, `DeadPort`, `VmUpdate` or `NotAdmitted`). A
  rack with runtime `None` plays its fallback; it does not stop the show.
  `Fallback(Latency)` tells the operator that the plug-ins report more
  latency than the rack's reserve: raise the reserve with
  `Edit::SetLatencyReserve` (a recompile) to bring the rack back.
  `Fallback(Switch)` (index 42): the workers did not turn a disabled or
  enabled plug-in's slot off or on within 250 ms, or the host cannot now
  (a plug-in scan runs, or the rack used up its restarts); the strip plays
  the rack's dry fallback and the plug-ins return when the switch is done.
  Each
  entry also has the rack's worker window in ns (`window_ns`; 0 from an
  engine that does not send it), the worker's time for one block over the
  last second (`time`: the 99th percentile and the largest, in ns; absent
  before the first time), and the plug-ins with no imported cost
  (`unmeasured`: admission does not count their CPU). The time is one time
  for the whole rack, not one for each plug-in. A client warns when the
  largest time is above 70 % of the window. The host adds `costs` (key
  49): for each enabled plug-in with a stored cost at the plan's block size
  and rate, the imported cost (admission counts it; `foreign` when the
  operator forced a report of another machine) and the learned cost (the
  lowest of the last 5 sessions' measurements; advisory, it never refuses
  a show); and `need_ns` (key 50): the time that the rack needs with every
  stored cost, learned ones included. A client warns when `need_ns` is
  above `window_ns` and a learned cost is in it, and when a learned cost
  is above the imported one.
- `redundancy`: absent on a standalone engine. The protected group, this
  engine's side (`main` or `backup`), the state (`in-control` or
  `following`) and, for an engine that follows, why it is not ready: `Link`
  (no link to the engine in control, with the reason), `Syncing` (it waits
  for a snapshot), `Diverged` (a change did not apply here, with the
  reason), `Inventory` (the engines run different FX kinds),
  `Latency` (the declared latencies differ), `Inputs` (no clock, the engine
  is down, or the show is not admitted), `States` (plug-in states still to
  fetch), and by plug-in name `PluginMissing` (this engine does not have
  it, the engine in control has it), `PluginOnlyHere` (only this engine
  has it: the engine in control plays it dry), `PluginVersion` (another
  version) and `PluginFallback` (both have it, and it plays dry here: its
  rack starts or recovers, quarantine, a failed worker, no runtime). A
  plug-in that neither engine has, or that is in no insert, is no reason.
  Empty: ready. For an engine in control, `peer` is the other
  engine's last status in the same terms; absent while the other engine
  does not follow it. `lost` (absent: none) is, for an engine that took
  control, the changes of the other engine that it did not apply first,
  because the other engine was gone or did not send a state within 10 s.
  `limits` (key 6, absent: none) is what the pair cannot protect, as the
  engine in control reports it (an engine that follows repeats it): a
  `Playback` limit while the show reads player tracks now (on a
  channel's active source, a cue external input that is on, talkback with
  a bus, a tie line) and that engine's player holds a file (the first use, by name, and how many more), and a
  `Recording` limit while a take runs there (it stops at a takeover).
  `ProtectionLimit::words` gives the words: "Playback is not protected:
  Play 1-2 feeds Walk-in". A limit is a warning beside readiness, never a
  not-ready reason: a takeover on a fault must still happen.
- `devices`: why connected extra Core Audio devices are silent in this
  session: Core Audio did not join them to the clock device, or left one
  out. Absent: every connected extra device runs, or there is none.
- `vm` (key 9): absent on a host without a Windows plug-in VM. The state (`Off`:
  systemd starts it again within seconds; `Starting`: the VM runs and its
  agent does not answer yet, or its heartbeat is late; `Ready`; `Failed`:
  it stayed off, and only a VM restart or reset brings it back), the
  configured VM ports, the dead ports (the live ports are the configured
  ports less these), `update_needed` (the VM runs the D: image of another
  Lambda release; its racks have runtime `None` with `VmUpdate` until a VM
  restart) and `installing` (an installer runs in the VM; VM racks play
  their fallback). The host tells `Off` from `Failed` by time alone: QEMU
  did not run for 15 s.
- `preamps` (key 10, absent: none): each remote preamp target that the
  host's backends know (architecture section 8.10): the target, its
  display name, the engine inputs that it feeds now, what it offers (gain
  spans in dB, pad, phantom, a high-pass range, and the settle time of a
  pad change in ms, key 4, absent: 0), the device's true values
  (absent: the device does not answer, "Offline") and `owner`: this engine
  changes the device. `unconfirmed` (key 6, absent: none) lists the
  owner's values that the device has not confirmed after a second, or
  that wait behind one (a change that raises the level waits until the
  device confirms the one that lowers it); the host sends them again with
  a back-off. `phantom_differs` (key 7, absent: they agree, or not the
  owner) is the show's phantom power while the device's differs: the host
  switched nothing (a show load, a recall, an ownership change, a
  takeover), and only a phantom edit of the operator's own switches it.
  A client finds a channel's preamp from the input of its active source,
  and shows the true values; the show keeps the values that were set,
  which the device may clamp.
- `drivers` (key 61, absent: none): each installed preamp driver package,
  by name (at most 64; [preamp-drivers.md](preamp-drivers.md) is the
  driver contract): key 0 its name, 1 its title and 2 its version (both
  empty when the manifest does not read), 3 its state, 4 `dropped`
  (messages and values that the host dropped since it started: not the
  schema, not finite, out of the offer, or over a limit), 5 `off_offer`
  (gains in range that are not offered values: shown as the box reports
  them), 6 `starts` (since the host started), 7 `bad_offers` (absent:
  none; each input whose offer the host refuses: device ID, input and
  `offer-fault`), and 8 `settings` (absent: none, or the manifest does not
  read): each text setting that the manifest lists, in its order, its key
  and title, so that a client offers a field before a value is stored.
  The state is `Off` (not turned on), `Changed` (a file of the package
  changed since it was turned on: off until it is turned on again),
  `Unusable` with the reason (another platform, a protocol other than 1,
  or a manifest that does not read or breaks a rule), `Starting` (the
  host makes the hash of a `DriverOn`, or starts it and waits for its
  hello), `Running`, or `Stopped` with the reason ("it was not turned on:
  …" when the hash of a `DriverOn` failed). A `Stopped` reason that ends "it starts again" waits for its
  back-off (1 s, doubling to 30 s); after 5 starts in a minute the reason
  says that it stays stopped until `StartDriver`. A driver target's `name`
  in `preamps` is the box's name and the input's name ("Simulated DT · In
  1"), without the driver's title, which a client adds. A driver's inputs
  are in `preamps` while the driver is on and its boxes are known: Offline
  (no `state`) while it is stopped or an input sent no state for 10 s;
  their `inputs` are the show's link. Turned off, changed or removed, its
  inputs leave `preamps`.
- `compensation` (key 30, absent: no offset and nothing late): the gain
  compensation of the engine inputs (architecture section 8.10). When
  another controller steps the gain of a preamp that this engine does not
  own, the engine applies the opposite digital gain to each engine input
  that the preamp feeds, from the sample of the step. `offsets` (key 0)
  lists each input whose offset is not 0, in dB, in input order. `late`
  (key 1) counts the steps whose report came after their sample (the
  engine applied them at the next block), and `late_frames` (key 2) is the
  most frames by which one came late. `rejected` (key 3) counts the device
  reports that the host dropped: malformed, not finite, or outside what
  the device offers. The host keeps the offsets outside the show: a scene
  or an edit does not change them, a link outage keeps them, a reboot of
  the device or a route change clears its inputs' offsets, and an engine
  restart sets them all to 0. An offset stays within the device's gain
  span. A client shows the analogue gain, the offset and the channel's
  trim as three values.
- `renderers` (key 51, absent: none, or the host sends no positions):
  for each object renderer of the show, in show order, the datagrams that
  the host sent to it (`sent`), the send errors (`errors`) and the last
  error text (`last_error`, absent: none), since its socket opened (a new
  address or port opens a new one). The host reads them about once a
  second. UDP gives no promise of arrival: `sent` is not "received".

The host sends the report after each hello and capabilities, and again to every
client with an accepted hello whenever it changes, also while the engine is
down. A client hello received while the engine is down is checked at once:
an accepted hello gets the current host report without an engine hello or
capabilities. The next session sends the full greeting in the normal order.
A refused hello clears waiting requests and MIDI learn. A remote client
restarts the engine with `HostRequest::Restart` (see "Host settings").

### Host settings

`Request::Host(HostRequest)` goes to the engine's host, not to the engine.
The host answers it in its control loop (architecture section 8.2), also
while the engine is down and while the engine follows the other engine of
its protected group: the settings belong to one host. A client with full
access may send each of them; a view client only `Read` and the
recorder's `Refresh`, a mix client none (see "Client access").

- `Read` answers `Response::HostSettings` with no effects. The settings:
  the engine name, the block size that the host asks a local device for,
  the MIDI inputs to open, the MIDI outputs that get feedback (key 10,
  absent: none), the Tunnel interfaces of paths A and B, the AES67
  interface, the AES67 master priority1 (absent: only follows), the worker
  count (absent: the machine default), the budget in percent (absent:
  70) and the extra Core Audio devices (key 12, absent: none): for each,
  in channel order, the UID, the name, the input and output counts that
  it has in the channel layout and whether the host lists it now; and the
  plug-in rack limits (key 13, only on a host that runs plug-ins): the
  qualification rows of the platforms that it runs (platform, block size,
  floor in µs, and whether the operator changed it), the worker cap and
  the stored plug-in costs (key 41: class ID, name, version, platform,
  block size, rate, time in ns and kind: `imported`, `foreign` or
  `learned`);
  and the preamp targets that this engine owns (key 14, absent: none), and
  the preamp driver packages that are on (with the hash of the package as
  it was turned on) or have setting values (key 24, absent: none), and the
  Mackie Control surface (key 15, absent: none): its units from left to
  right, each with its MIDI input and output by exact port name and
  whether it is an extender, and what the Rec buttons do (`RecButton`:
  `Off`, the default, or `Source`). The choices that the host knows: the MIDI inputs and the MIDI
  outputs (key 11) that exist now (each absent when it cannot list them),
  and the smallest and largest block size of the show's local device, when
  the device reports them.
- `Change(changes)` checks every value as the command line does, all or
  none. A bad value answers `Response::HostRefused` with the reason, and
  nothing is saved. Else the host saves the settings and answers
  `HostSettings` with one `HostEffect` per change, in order: `Now` (MIDI
  inputs, MIDI outputs (`HostChange::MidiOutputs`, index 8: exact port
  names, as the inputs), or a setting of a clock that does not run now), `NewSession`
  (the worker count and the budget; the block size, the extra devices, the
  Tunnel interfaces and the AES67 settings while the running clock uses
  them) or `NextStart`
  (the engine name, which DNS-SD and Tunnel show from the next start of the
  engine program). After a `NewSession` answer the engine restarts, as in
  "Engine restarts". Interfaces are `IPv4[/PREFIX]` text, prefix 0 to 32,
  24 by default; an empty Tunnel list turns Tunnel off. A new interface
  does not cut the control link: the server listens on every interface.
  `HostChange::effect` gives the effect for a clock, so a client can ask
  the operator first.
- `HostChange::Surface` (index 14, effect `Now`) sets the Mackie Control
  surface, or none. The host refuses a surface without exactly one main
  unit, with more than `MAX_EXTENDERS` (3) extenders, with a port that two
  units use, or with a port that is a MIDI input or output of the MIDI map
  too (one fader move would act twice), and a MIDI input or output change
  that makes one. Mackie Control (MCU) and its XT extenders are supported;
  HUI is not. What each control does is in architecture
  section 8.5, "Mackie Control surface".
- `HostChange::Devices` (index 9) is the complete new list of extra
  devices, by UID, in channel order. A stored UID keeps its stored name and
  counts, also while its device is gone. A new UID takes the name and the
  counts of its device now. The host refuses a UID given twice, a new UID
  that is the show's clock device, is not listed or is not a Core Audio
  device, any extra device on a JACK clock, and a new UID that makes more
  than 128 channels in a direction with the clock device. The channels of
  the extra devices follow the clock device's, so a client adds a device
  at the end of the list. The host report (key 8, `devices`) says why
  connected extra devices are silent in the running session.
- `HostChange::RackFloor { platform, block, floor_us }` (index 10) sets
  the rack time floor of one row, or adds a row for a new block size:
  floor 1 to 100 000 µs, block 1 to 256 frames. `ResetRackFloors` (11)
  puts the default rows back. `PluginWorkers` (12) sets the worker cap, 1
  to 64. Each starts a new session; a host that runs no plug-ins refuses
  them. A lower floor admits more plug-ins and can cause drop-outs.
- `HostChange::PreampOwner(targets)` (index 13, effect `Now`) is the
  complete new list of the preamp targets that this engine owns, each
  once (a target twice is refused). The owner's host pushes the show's
  gain, pad and high-pass to the device, the change that lowers the level
  first, and again after the device reboots. It switches phantom power
  only for an operator's phantom edit (below), and after a reboot back to
  the phantom power that it had confirmed on that device. An engine of a
  protected pair pushes only while it is in control; the pair is one
  owner, so give both engines the same list. With no owner set, the host
  changes no device. The list lives in the data directory's `preamps`
  file.
- `HostChange::DriverOn { name, on }` (index 23, effect `Now`) turns a
  preamp driver package on or off. On holds for the package as it is then:
  the host takes the SHA-256 of every file of it on a worker thread, and
  stores it with the driver (host settings key 24, the `drivers` file)
  when it is done. So the answer comes before the hash: the driver's state
  is `Starting` meanwhile, and a client reads the settings again for the
  hash. A hash that fails (a link that leaves the package, an entry that
  is not a file, a link or a folder, more than 10 000 files, more than
  128 MiB of files) leaves the driver off, with the state `Stopped` and
  the reason "it was not turned on: …". Each start runs a copy of the
  package and checks the copy's hash. A package whose files change is off
  at its next start (state `Changed`) until it is turned on again; turning
  it on again takes the new hash. `DriverSetting { name,
  key, value }` (24, effect `Now`) sets one text setting of a driver: a
  key that its manifest lists, at most 128 bytes, empty to remove it. A
  value can be set while the driver is off; a running driver starts again
  with a new value. The host sends the values to the driver in its hello.
  Both answer `HostRefused` with the reason for a package that is not in
  the host's last list of packages (it lists them every 2 s). `DriverOn`
  with `on` true also refuses a package that cannot run here (another
  platform, a protocol other than 1, a manifest that does not read), and
  answers `HostRefused` when the host's disk worker does not run.
  `DriverSetting` also refuses a key that the manifest does not list, and
  a value over 128 bytes. The command line cannot set either.
- `Devices` lists the audio devices again. When the backends changed,
  every client gets new `Capabilities` before the answer, `Done`. The host
  lists devices only when a client asks.
- `ScanPlugins` scans the plug-in folders again; running racks keep
  playing. The answer, `Done`, comes when the scan ended; then
  `PluginRequest::Catalog` answers the new catalogue. A host that does not
  run plug-ins answers `Failed(Unsupported)`.
- `Restart` answers `Done` and starts a new session.
- `MeasureCosts` (index 11) answers `Done`, ends the session, measures the
  cost table of the current rate, block and worker pool again (it
  replaces the stored table) and starts a new session, which admits the
  show against it. Audio stops for some seconds. `HostRefused` with the
  reason on a follower of a protected pair, on a host started not to
  measure (`Calibration::Never`), and while no clock runs. Full access.
- `ClearCompensation(input)` (index 25) sets the gain compensation offset
  of an engine input back to 0 over 10 ms, so the preamp's gain now is the
  new reference. Answer: `Done`, also when the input had no offset.
- `ClearPluginCosts(class)` (index 65) clears the stored costs of one
  plug-in class (its VST3 class ID: every version, platform, block size
  and rate), or of every plug-in when absent, imported and learned. Answer:
  `Done`; when an imported cost went, a new session starts after it, so
  admission no longer counts it. A client reads the settings again for
  the new list. A host that does not run plug-ins answers
  `Failed(Unsupported)`.
- `StartDriver(name)` (index 75) starts a stopped preamp driver again,
  with a fresh count of starts; a driver that runs keeps running. Answer:
  `Done`; `HostRefused` for a package that is not installed, is off, or
  changed since it was turned on.
- `Failed(Storage)`: the settings file could not be written; nothing
  changed.

The control port, the data directory, the redundancy role and the plug-in
cores are not in `HostChange`: a wrong value can cut the operator off, or
needs a qualified setup. They stay command-line options of
`lambda-engine serve`.

`Capabilities::backends` names the channels of the open local device
(`input_names`, `output_names`, in channel order; for JACK the engine's
own ports). Empty lists: no names, as for Tunnel and AES67.

### Plug-ins

A `FxKind::Plugin` instance hosts a VST3 plug-in. Its parameters are not in
the static catalogue: the engine gives them.

- `Request::Plugin(PluginRequest::Catalog)` answers `Response::Plugins` with
  the plug-ins that the engine can load (class ID, name, vendor, version,
  native or Windows). Create an instance with `Edit::CreateFx` and
  `FxInstance::plugin`.
- `Request::Plugin(PluginRequest::Params(fx))` answers
  `Response::PluginParams` with the parameter list of that instance's
  plug-in: VST3 parameter ID, name, unit, normalized default, steps, and
  the read-only, hidden, list and bypass flags. While the plug-in runs, the
  list comes from the running plug-in; else from the scan, which has no
  hidden or list flag. Ask again when `PluginLive::params` turns true.
- Change a value with `Request::Set` and `ParamRef::Plugin(fx, id)`. Values
  are normalized, 0 to 1. The show keeps every value that a client sets;
  scenes and MIDI bindings use them like other FX parameters.
- A subscription to the detail meters of a running plug-in instance
  (`Subscribe::fx`) also gives its live state, `FxMeters::plugin`
  (`PluginLive`): the editor state, and the plug-in's own display text of
  each value (`ParamText`: ID, the value that it shows, the text without
  the unit). The first frame after the subscription holds every text; later
  frames hold the texts that changed. The engine reads a text after the
  value changes, so it lags the value by up to about 100 ms. With no text,
  show the normalized value.
- `Capabilities::plugin_editors` says how the engine shows plug-in
  editors: `Stream` (Linux, and macOS with the window off the engine's
  desktop: the engine sends the window's picture to the clients and takes
  their input) or `Screen` (a macOS engine whose window stream did not
  start: the plug-in's own window on the engine's screen). Absent: no
  editors (a Linux engine without Xvfb or the window streamer). With either mode,
  `Request::Plugin(PluginRequest::OpenEditor(fx))` opens the plug-in's own
  window, or brings it to the front when it is open, and
  `PluginRequest::CloseEditor(fx)` closes it for every client. Each answers
  `Done` when the engine sent the request to the plug-in, else
  `Failed(Unsupported)` (no capability, the plug-in has no editor, or it
  does not run). The result is in `PluginLive::editor`: `None` (no editor,
  or the engine cannot show it), `Closed`, `Opening`, `Open`, `Failed`
  with the reason, or `OnScreen` (key 5; macOS `Stream`: the stream got
  only one flat colour of this editor for 2 s, so it is open on the
  engine's screen and no picture comes; `OpenEditor` brings it to the
  front there). The window closes when the plug-in's worker ends (a new
  worker, a changed rack); a window that was open then is `Failed` with
  the reason.
- A value that the operator changes in the plug-in's window comes as a
  parameter set in a `Delta`, as from any client, and
  `PluginLive::touched` names the parameter of the newest such change (a
  client can give it a large control: "touch and slide"). When the window
  closes and the show holds a state for the instance, the engine stores the
  new state (`Edit::SetPluginState` in a `Delta`). A state that the engine
  refuses there (or at `PluginRequest::State`) leaves the show's earlier
  state, and `PluginLive::refused` gives the reason (`StateRefusal`: a model
  error, or rejection reasons) until the engine keeps a state of the
  instance. `PluginLive::unread` (key 5) lists the parameters whose value
  the engine could not read from the running plug-in after 3 tries; the
  show does not know them, so a scene does not store them.
- **Streamed editors** (`Stream`). A client asks for the picture of one
  instance's window with `PluginRequest::Picture { fx, full }` and keeps
  one such request in flight. The engine answers `Response::Picture` when
  the window changed since the client's last picture, and holds the
  request until then (also while the window is not open, and after it
  closes); a new picture request answers the one that waits with `Done`,
  and `PluginRequest::StopPicture` ends them (answer `Done`; the window
  stays open). A `Picture` lists the editor window and its pop-ups (menus,
  drop-downs), each with its place relative to the editor window, and the
  new pixels: rectangles of RGB rows, compressed with raw DEFLATE
  (RFC 1951). A window that is new to the client, or has a new size, comes
  whole (start it black); a window that is not in the list is gone; `full`
  asks for every pixel again (after a decode error). Bounds: at most one
  picture every 25 ms (40 a second) for each client; at most 768 KiB of
  pixel data in one picture, so it stays below the 1 MiB message limit (a
  large change comes in parts: the next picture follows at once); a slow
  client gets the latest pixels of each changed tile, never a queue of
  pictures. Measured with ZamComp (800 × 107 pixels): the whole window is
  about 40 KB, one turned knob 5.4 to 7.4 KB.
- **Input.** `PluginRequest::Input(fx, EditorInput)` sends a pointer move,
  a button, wheel notches, a key (by X keysym, modifiers as keys) or typed
  text to the window. Positions are pixels from the editor window's
  top-left corner; a position over a pop-up reaches the pop-up. Only the
  client that holds the editor may send input: the client that opened it
  last (`OpenEditor`; open it again to take it over). `Picture::control`
  says whether this client holds it. Input from another client answers
  `Failed(NotInControl)`; a client that goes holds nothing.
- `Request::Plugin(PluginRequest::State(fx))` saves the plug-in's current
  state blob into the show (as a committed `Edit::SetPluginState` delta when
  it changed) and answers `Response::PluginState` with the state by
  reference. `Edit::SetPluginState` loads a state, for example a preset. A
  state blob is at most 16 MiB; the states of one show at most 120 MiB
  together, each counted once for each instance that holds it (the show
  file holds the bytes once for each).
- **States by reference** (architecture section 6). In every message a
  plug-in state is its SHA-256 and size (`state-ref`), never its bytes: the
  snapshot, deltas, edits and presets. Show documents (download, upload)
  and preset files hold the bytes. To set a new state, send its bytes
  first: `PluginRequest::PutState(Chunk)` in order from offset 0, at most
  64 KiB each (answer `Done`, then `Response::PluginState` with the
  reference after the last chunk), then name the reference in the edit or
  the preset save. Bytes inside an edit or a preset save fail with
  `Unsupported`; a reference that the engine does not have, by hash and
  size, fails with `StateNotFound`. The engine keeps the show's states, and the most recent
  64 MiB of others (uploads, states of presets that a client read, replaced
  states), so a paste or a preset recall can name them for a while. To read
  the bytes, ask `PluginRequest::GetState { state, offset }` for each
  chunk (`Response::StateChunk`). A UI needs neither for normal work.
- An engine that does not run plug-ins answers an empty catalogue and
  `Failed(Unsupported)` for parameters; it keeps plug-in instances as
  placeholders that pass audio through. An engine that runs no workers
  for a platform (Windows plug-ins on macOS) keeps the plug-ins of that
  platform as placeholders in the same way, and its catalogue has none.

A show that cannot run its racks is not admitted; `Rejected` or the host
report's `unadmitted` gives the reason: `Racks` (more than 64),
`RackPlugins` (more than 8 in one rack), `RackBlock` (block over 256
frames), `PluginPlatform` (the platform is not qualified at this block
size), `RackWindow` (too little worker time in the block: the floor of the
host setting, `HostChange::RackFloor`), `PluginCost` (the window does not
hold the floor and the imported costs of the rack's plug-ins × 1.25; the
objects are the plug-ins with a cost; `ClearPluginCosts` removes them; a
learned cost never refuses), `PluginWorkers`
(more worker processes than the cap), `VmPorts` (more racks in the
Windows plug-in VM than it has live ports) or `PluginCores` (no plug-in
core set; Linux only, macOS has no plug-in cores).

### Windows plug-in VM

`Request::Host(HostRequest::Vm(..))` goes to the host's Windows plug-in VM
(architecture section 8.9). The host answers `Done` once it sent the request to the VM; the
host report's `vm` field shows the result. A host without a VM answers
`Failed(NoVm)`; `Failed(VmControl)` means that the host could not reach
the VM.

- `VmRequest::Restart`: the VM stops and starts again. Every VM rack plays
  its fallback until the VM is ready. A restart frees dead ports and
  applies an update. It also starts a VM that stayed off (`Failed`).
- `VmRequest::Reset`: a restart with a new C: drive from the installed
  image. The plug-ins and licences on C: are lost; licences on the iLok
  key stay. A client must ask the operator to confirm it.

`Request::Host(HostRequest::VmScreen(..))` is the screen of that VM:
installers, licence managers and the windows of VM plug-ins show there. It
works as a streamed editor (above), with one window:

- `ScreenRequest::Open`: this client holds the screen. Only its input
  reaches the guest, until another client opens the screen.
- `ScreenRequest::Picture { full }`: the next picture. The answer is
  `Response::Picture` without an `fx`, when the screen changed since this
  client's last picture, at most 40 times a second. The host holds the
  request until then, also while the VM is away. One per client at a time.
- `ScreenRequest::StopPicture`: ends this client's pictures. When no
  client watches, the host closes its connection to the screen.
- `ScreenRequest::Input`: the editor input (`EditorInput`), from the client
  that holds the screen; positions are pixels of the screen. Another client
  gets `Failed(NotInControl)`.

`Request::Host(HostRequest::VmInstall { name, chunk })` sends a file to run
in the VM: the installer of a plug-in or of a licence manager. A client
with full access can send one. The chunks come in order from offset 0, as for a show
upload (`Chunk`, at most 64 KiB of data each), with the file's size in
each; offset 0 starts a new file. The name is a plain file name of at most
128 bytes, and the file is at most 2 GiB (`MAX_INSTALLER_BYTES`). The
answer to each chunk is `Done`. After the last chunk the host copies the
file to the guest and runs it in the guest user's session (an `.msi`
through the Windows installer), so its windows show on the VM screen. From
then until the program ends, the host report's `vm.installing` is true and
the VM racks play their fallback. Then the host scans the VM's plug-ins
again. Failures: `NoVm` on a host without a VM; `VmControl` when a new file
starts while the VM is not ready or `installing` is true; `ChunkOrder` for
a chunk out of order, a wrong name or a file that is too large; `Storage`
when the host could not keep the file. After a failure, start again at
offset 0.

### Presets

The engine keeps presets outside every show (architecture section 6). A
preset is the settings of one FX, or of a strip's processing.
`spec/protocol.cddl` gives the shapes (`preset`, `preset-request`,
`preset-file`).

- `Request::Preset(PresetRequest::List { filter, offset })` answers
  `Response::PresetList` with one page: the offset, the total, and at most
  512 entries (ID, name, kind, factory flag), no content. The filter is
  `All`, `Fx`, `Kind(kind)` (the library of one processing block) or
  `Strip`. Factory presets come first, then user presets by name. Ask again
  from `offset + entries.len()` until `total`.
- `PresetRequest::Get(id)` answers `Response::Preset` with the whole
  preset, its plug-in states by reference (the wire form).
- `PresetRequest::Save(preset)` stores a user preset under its ID: new, or
  in place of the one with that ID. The client makes the ID of a new
  preset. Answer: `Done`.
- `PresetRequest::Export { preset, offset }` answers
  `Response::PresetChunk` with at most 64 KiB of a preset file
  (`lambda_model::PresetFile`, format 1): one user preset, or with `None`
  every user preset, each with its plug-in states' bytes. Offset 0 builds
  the file; ask again from `offset + data.len()` until `total`. A factory
  preset does not export (`ReadOnly`); a file over 32 MiB is `TooLarge`.
- `PresetRequest::Import(chunk)` takes a preset file, or one bare preset
  document, in chunks as a show upload (one document upload per client: a
  show or a preset file). After the last chunk the engine stores every
  preset, each in place of one with the same ID; a file that is not one,
  of a newer format, with a factory preset or a preset that is not valid
  stores none (`BadDocument`). Answer: `Done`.
- `PresetRequest::Rename { preset, name }` and `PresetRequest::Delete(id)`
  change a user preset. Answer: `Done`.
- Failures: `ReadOnly` for a factory preset or a factory ID (also a save
  with `factory` set), `PresetNotFound`, `BadDocument` for a save that is
  not valid (a value out of range, a blank name or one over 64 bytes, more
  than 960 KiB), and `Storage` when the engine has no store.

Applying a preset is not a request. The client gets the preset, then sends
ordinary edits and parameter sets, as Paste does: for an FX preset,
`Edit::CreateFx` with `PresetFx::instance` at the strip's width, or sets
of each value on an FX of the same kind; for a strip preset, the same per
insert position (every strip has the 8 positions that a preset can fill),
then sets of the input values and pan on a channel, and the name and colour if
the operator wants them. The show then holds the values, not the preset.

### Scenes

`Request::Scene(SceneRequest)` stores, changes and recalls scenes. The
engine sends each result to every client as deltas.

How to read a scene (format 2, architecture section 6, "Scenes by
reference"): a snapshot and a delta hold each scene's head only
(`Scene`: ID, number, name, ramp, scope, notes, lock, the body's
reference `Scene::body` and its counts `Scene::counts`). A list, a cue
view or a Go button needs nothing more: show the counts, never fetch for
a list. A client that needs the stored values (an editor of a scene's
values, an export) fetches the body by hash in chunks with
`Request::Plugin(PluginRequest::GetState { state: body.hash, offset })`,
the request of every item by reference (a read: a View client may send
it), until it has `body.size` bytes, and checks the SHA-256. The body
(`scene-body`) names its target table at key 0, a second item by
reference: fetch it the same way (scenes of one scope share it; keep it
by hash). `lambda_model::SceneReader::new(&store).content(&scene)` reads
both from any `SceneStore` and checks the counts. A body that the engine
no longer holds (a later `Update` replaced it) answers
`Failed(StateNotFound)`: take the head of the newest delta and fetch
again. A body may name objects that the show no longer has; a recall
skips them. A client never sends a body: `Store`, `Update`, `Capture` and
`UpdateFxInScenes` make them on the engine, and `Edit::PutScene` (rename,
notes, lock, Duplicate) names a body that the engine has, with its counts
(else `Invalid(SceneData)` or `Failed(StateNotFound)`). A show holds at
most 1000 scenes (`Invalid(TooManyScenes)`) and 128 MiB of scene data
(`Invalid(SceneDataSize)`).

- `Recall(scene)` recalls a scene; `Go(expected)` recalls the show's next
  scene (`Show::pointers.next`). Each makes the scene the last scene
  (`pointers.last`) and the scene after it, by scene number or along the
  active cue list (below), the next scene, with one
  `Edit::SetScenePointers`; every recall sends it, also when the pointers
  stay. The scene's actions (`Scene::actions`) commit in the
  same delta, at the start; Undo does not take them back. A recall is one delta: its
  preamp, name and membership edits and the pointers, with the parameter
  sets that change at its start (`Change::Combined`); the sets of the end
  of a ramp follow as a `Change::Sets` delta (with no set when none of
  them applied). These deltas, a whole show's delta and the answer to a
  subscription name the engine's recall state by reference
  (`Delta::recall`, `Subscribed::recall`: a `state-ref` whose bytes are a
  CDDL `recall-state`: the ends that wait, the strips that glide or hold
  their mute, the undo record, and with a whole show the values that
  ramp), fetched as a scene body, for an engine that follows (architecture
  section 8.8, "Recalls"); any other client may ignore it. A recall that the engine
  refuses (the message guard, or a tap change of its start or end whose
  new plan does not fit) answers `Rejected` and changes nothing. `Go`
  with no next scene answers `Failed(NothingToRecall)`. A
  client that shows the next scene on its Go button sends that scene's
  ID: when the next scene is another one by then (another client, a MIDI
  or OSC cue, or an earlier Go moved it), the engine answers
  `Failed(NotNext)` and recalls nothing. `Go(None)` recalls whatever
  scene is next. A client should not send a second Go before the answer
  to the first.
- `Next`, `Previous` and `SetNext(scene)` (or `SetNext` with no scene)
  move the next scene with no recall. From none, `Next` goes to the first
  scene and `Previous` to the last; past the last scene, `Next` goes to
  none; `Previous` stays on the first scene. A move that changes nothing
  answers `Done` and sends no delta.
- Cue lists (`Show::cue_lists`, `Edit::PutCueList` 160 and
  `Edit::RemoveCueList` 161 in a transaction): named lists of cues, each a
  scene with an optional number (`12.5`) and name. `ActivateList(Some(list))`
  makes one active, with its first cue next (`pointers.list`,
  `pointers.cue`, `pointers.last_cue`); then `Go`, `Next`, `Previous`
  follow its cues, and `pointers.next` stays the scene of the next cue.
  A client that shows the next cue sends `GoCue { list, cue, scene }`
  (`lambda_protocol::guarded_go` makes the right request): the engine
  answers `Failed(NotNext)` when that is not the active list, its next
  cue and that cue's scene, and also for a `Go` with a scene ID while a
  list is active. With a list active, `pointers.next` is always the next
  cue's scene: a `SetScenePointers` that says otherwise is
  `Invalid(CuePointers)`.
- A scene's actions (`Scene::actions`) each set a state that
  is not a number (a scene stores levels itself), at most one for each
  target (`lambda_model::action_target`); a number, turning on a live
  switch that needs a holder (talkback, the generator, solo in place) or a second
  one is `Invalid(SceneAction)`. An action changes no recall-safe control. Its MIDI and OSC messages (`Scene::sends`)
  go from the host of the engine in control once after each recall, to a
  MIDI output by name or to an OSC target of `Show::osc_targets`
  (`Edit::SetOscTargets`, index 162); what did not go is in the host
  report's recall fault (`unsent`). An OSC message goes to the address
  and port that its target had at the commit; what the queue held when
  the engine gave up control is not sent, and the recall fault counts it.
  `HostRequest::SendNow(send)` sends one at once: `Done`, or
  `HostRefused` with why not, or `Failed(NotInControl)` on an engine that
  follows. `Go`
  with no ID recalls whatever is next. When the next cue is removed, the
  cue after it is next; past the last, or in an empty list, nothing is.
  Removing the active list goes back to scene numbers. `SetNext(scene)` takes
  the first cue of that scene after the last cue; `SetNextCue(cue)` names
  one; either answers `Failed(NotInList)` when the list does not hold it.
  A `Recall` of a scene that the list does not hold leaves the next cue.
  `ActivateList(None)` goes back to scene numbers.
- `CopyScope { from, to }` gives the scenes of a `SceneSet` (`All`,
  `Numbers { first, last }`, `Only(ids)`) the scope of `from`; locked
  scenes and `from` are skipped, and bodies do not change.
- `Capture(SceneCapture { part, scenes, reference })` stores the current
  values of `part` (a `RecallScope`: strips and groups, or an FX rule)
  into the scenes of the set and keeps every other stored value. With a
  `reference` scene it is relative: each fader, send level and DCA fader
  of the part that a scene stores moves by its change since the
  reference's value, in dB, and nothing else changes. A listed locked
  scene refuses it (`Invalid(SceneLocked)`); a range or `All` skips locked
  scenes. The engine writes the bodies on its storage thread and answers
  when one `PutScene` per changed scene commits, as one delta; `Stale`
  when one of the scenes changed meanwhile, and then nothing changed.
- Each scene head says which groups of which strips its body holds
  (`Scene::stored`, key 13; absent in a scene from before it: the scope
  stands in). A group that a scope gained after the store holds nothing
  until `Update` or `Capture` stores it.
- `Undo` takes back the last recall, from any client, MIDI or OSC: the
  values that it changed go back over the scene's ramp time, also values
  changed since, and the pointers go back, in one delta as a recall. A
  refused Undo keeps what it would take back. `pointers.undo` is true while
  the engine can undo; else `Undo` answers `Failed(NothingToRecall)`. One
  level only. A new recall replaces what Undo takes back. A show load, a
  new show, an engine restart, and an edit that removes an object whose
  value the recall set or a scene that a pointer named before it, end it.
- A locked scene (`Scene::locked`) refuses `Update`, `Scope` and
  `RemoveScene` with `Invalid(SceneLocked)`. Change its name, number,
  ramp, notes (`Scene::notes`) and lock with `Edit::PutScene`.
- A scope rule can name one FX instance: `StripSet::Fx(fx)` with the
  Inserts group (`GroupSet::INSERTS`) puts the instance's bypass,
  parameters and plug-in values in the scope; with no group it takes them
  out, whatever the strip rules say. In the recall safes (`Safes`), the
  first makes the instance safe from every recall. A scope names an
  instance in at most one rule, with no other group; else
  `Invalid(FxRule)`. Removing the instance removes its rules.
- Preamps: a scene stores the gain and pad of every preamp when its scope
  holds `ParamGroup::Preamps` in a rule for every strip
  (`SceneContent::preamps`, body key 2).
  A recall that is not stopped by the safes commits `Edit::SetPreamp`
  edits with the scene pointers. A new show's safes hold `Preamps`, so a
  recall moves no preamp until the operator changes them. Phantom power
  and the high-pass filter are never in a scene.
- Names and membership: `ParamGroup::Names` (7) holds a strip's name and
  colour (`SceneContent::names`, body key 3) and `ParamGroup::Membership`
  (8) its DCA and mute groups (`SceneContent::members`, body key 4). Both
  are groups of
  each strip. `RecallScope::everything()`, the scope of a new scene, holds
  neither, and a `group-set` from before them (at most 127) holds neither,
  so old scenes recall as before. `Store` and `Update` capture them; a
  recall commits `RenameStrip`, `SetColour` and `SetMember` edits with the
  scene pointers, and a client sees them as any remote edit. A strip whose
  groups change moves to its new acting fader over the ramp time (the
  engine's plan values; the show has the new groups at once). Undo puts
  the names and groups back. A recall safe of either group keeps them.
- `Edit::UpdateFxInScenes { fx, scenes }` (index 69), in a transaction,
  copies the instance's current values into the listed scenes, or into
  every scene that is not locked when the list is empty, on the control
  thread; `Capture` with the instance's FX rule does the same on the
  storage thread. A named locked
  scene refuses the edit with `Invalid(SceneLocked)`. Scopes do not
  change. The engine commits it as one `Edit::PutScene` for each changed
  scene, with its new body, so a client applies the delta from heads.

### Engines that are not in control

An engine that follows the other engine of its protected group is not in
control (architecture section 8.8). It answers each request that changes
the running show with `Response::Failed(Failure::NotInControl)`: a
transaction, parameter sets, a combined change (`Request::Changes`),
`ClearSolo`, a scene request, a show or autosave load, a
new show, a save as and a library rename, and also `HandOver`. Nothing changes.
Subscriptions, show and autosave lists, saves, uploads, downloads, library deletes,
preset requests and host requests work (but `HostRequest::SendNow`: a
scene message goes only from the engine in control), so a client can watch the engine and set up its host. The host report's
`redundancy` field tells the state. A client edits the engine in control.
After a takeover, a client of the old main reconnects to the backup from
its saved engines; the backup accepts edits once it has the main's last
edit. What a client of the old engine held is released on the new one
(architecture section 8.8, "Promotion"): talkback is off, and every solo
on a cue bus with solo in place armed is off. Key listen and MIDI learn
start again from the client's next request.

### Requests between the two engines

The engine that follows sends `Request::Peer` to the engine in control on
its follow link. Clients do not send them.

- `PeerRequest::Status`: after each change, the run and revision of the
  engine in control that its show is at (absent while it is not synced),
  and why it is not ready. Answer: `Done`. The engine in control shows it
  as `peer` in its host report and checks it for `HandOver`.
- `PeerRequest::Claim`: the Tunnel master switched the group to the
  follower. The engine in control answers `Released(revision)` and accepts
  no edit after that revision, or `PeerNotReady` while the last status is
  not ready at the current revision, or `Failed(NotSwitched)` while it has
  not accepted the same switch. An engine that follows, because it already
  gave up control at the switch, answers `Released` with its revision. The
  follower asks again every 100 ms.

### MIDI learn

To learn a MIDI binding, subscribe with `Subscribe::midi` set to `true`. The
host then sends `EngineMessage::Midi(MidiPattern)` for each MIDI message that
its inputs receive: the channel and the controller, note or program (or
pitch bend, which has no number), without the value. The ports of a
Mackie Control surface give no learn messages. Only clients whose current subscription has `midi` set get these
messages. Each new subscription replaces the setting, and an engine restart
clears it. The host sends each pattern at most once per 250 ms and drops repeats
in that time. Bind a pattern with `Edit::SetMidiMap`.

A binding (`MidiAction`) sets a number across a range (`SetParam`: data 0
to 127, or 0 to 16383 for a 14-bit pitch bend, the motor fader of a
controller; on an FX toggle or choice it gives the nearest whole number), toggles a mute
(`ToggleMute`) or any switch (`Toggle`), sets one value (`SetTo`: a switch
state, a source side, a tap, a solo state or a whole number), or recalls a
scene. A note on, a control change at 64 or above, or a pitch bend at 8192
or above, triggers a toggle, a
fixed value and a recall. The model refuses an action that does not fit
the value type of its target (`ModelError::MidiTarget`). The host report's
`midi` field covers the MIDI inputs and outputs: a missing port of either
kind fails it, with the port name. Feedback to MIDI outputs is in
architecture section 8.5.

### Side-chain keys and key listen

`Edit::SetKey { fx, key }` (index 56) sets the side-chain key of a
compressor, gate, expander, de-esser, dynamic EQ, multiband compressor,
source expander or character compressor (`FxKind::takes_key`): a strip and one of its taps
(`KeySource`), or none. The model refuses a kind that takes no key
(`ModelError::KeyKind`, 49) and a key that makes a loop through sends and
keys, also from the instance's own strip after its inserts
(`ModelError::KeyCycle`, 50). The edit needs a new plan, as other
structural edits do. `Capabilities::key_lags` (key 13) lists each key that
the engine uses late, with its lag in frames; it is absent while every key
is aligned.

A show has two cue buses, Cue A and Cue B. `Subscribe::cue_bus` (key 14,
absent: Cue A) names the cue bus of the client: the engine sends its cue
meter (key 5), plays its key listen, clears its solos (`ClearSolo`) and
dims it for its talkback. The client's PFL and AFL buttons set
`ParamRef::Solo` (Cue A) or `ParamRef::SoloB` (Cue B), so two operators
solo with no conflict. A client that turns a solo on while solo in place
is armed on that cue bus holds it: when the client goes, the engine turns
its solos off at the next tick, as it does for talkback. One cue bus at a
time holds solo in place: a set that arms it on the other one is refused
with `Invalid` and `ModelError::SoloInPlaceHeld`, which names the cue bus
that holds it. The engine checks a batch of sets (a `Set`, the sets of a
`Changes`) on its final state: one batch that arms both is refused, and one
that turns it off on one cue bus and on on the other hands it over.

Key listen is part of the subscription: `Subscribe::listen` (key 8) names
the instance whose key, after its key filter, the client hears on its cue
bus in place of the solos. Set it while the effect view of that instance is
open and subscribe again without it when the view closes. Each cue bus has
its own listen, so clients on Cue A and Cue B listen at the same time. On
one cue bus the engine takes the listen of the first client in client
order that asks; the next one takes over when it ends. A new
subscription without it, or the client's disconnect, ends it, so a client
that goes away cannot leave key listen on. It changes no other output. An
engine without a cue output, or an instance that the engine does not run,
plays nothing for it.

### Metered taps

The show names at most 4 metered taps (`Show::loudness`, key 24): a strip
at a meter tap. The engine measures their loudness (LUFS, BS.1770-4 and EBU
R 128), the true peak of each side (dBTP) and the correlation for the
whole show, also with no client (`spec/dsp/meters.md`). An engine that
does this has `Capabilities::loudness` (key 20); without it, keep the taps
and show no values.

- `Edit::SetLoudnessTap { tap, on }` (72) adds a tap at the end or removes
  it; `Edit::SetLoudnessMarks` (73) sets the loudness target and the
  true-peak limit, marks for views only. A fifth tap, or one twice, is
  `ModelError::LoudnessTaps` (62); a mark out of range is
  `ModelError::LoudnessMark` (63). Removing the strip removes its taps.
- `Request::Loudness` (14) starts, stops or resets one tap's integration.
  The answer is `Done`, or `Failed(Unsupported)` for a tap that the show
  does not meter. The state is the engine's: it is not in the show, not in
  a delta and not undone, and each engine of a protected group has its own.
  The action applies to the audio from the next DSP block on: audio that
  was captured before it but not measured yet counts as before it. A reset
  clears I, LRA and the held true peak at once; M and S show the signal
  on. Edits 72 and 73 make no plan, so they never wait for one and a
  show that is not admitted takes them.
- `LoudnessMeter::integrated` and `range` read `+inf` when the tap was over
  range (a block at or above +61.072 LUFS) since the last reset: show
  "over", not a number. `-inf` is no value yet.
- `Subscribe::loudness` (key 12) puts every tap's `LoudnessMeter` in each
  meter frame (key 5); `Subscribe::goniometer` (key 13) names one tap for
  its `Goniometer` (key 6): 256 thinned (left, right) pairs as signed
  bytes.

### Disabled FX

`Edit::SetFxDisabled { fx, disabled }` (index 68), in a transaction,
disables or enables an FX instance (`FxInstance::disabled`, key 7). A
disabled instance keeps its position and settings and stays in scenes,
but the engine does not run it: no cost and no latency. A disabled
plug-in in a rack with an enabled plug-in is the exception: it stays in
the rack as a slot that is off, with its latency reserve, so a disable or
an enable moves no latency and does not restart the rack (the strip dips
for about 10 ms). The edit needs a new plan, so enabling can be `Rejected` (a DSP budget reason
names the instance). Scenes do not hold the state. Show an insert as
disabled from this flag, before placeholder and bypass.

### Alignment groups and compensation off

The engine aligns every bus's sources, and aligns the outputs of each
output alignment group among themselves (architecture section 5,
"Alignment groups"). The patch holds the groups (`Patch` key 2, at most 16,
each with a stable ID, a name and an optional fixed latency in µs) and the
default group's fixed latency (key 3); an output patch entry names its
group (`OutputPatch` key 2, absent: the default group). The edits, each in
a transaction:

- `AddAlignmentGroup` (80), `RenameAlignmentGroup` (81, no plan) and
  `RemoveAlignmentGroup` (82: its outputs return to the default group);
- `SetOutputGroup` (83): the output patch entry that starts at an output
  channel, into a group or the default group; `NotPatched` (71) if no
  entry starts there;
- `SetGroupLatency` (84): a fixed latency in µs (0 to 100 000, else
  `FixedLatency`, 70), or automatic, for a group or the default group;
- `SetFxUncompensated` (85): `FxInstance` key 8. The FX still delays its
  own audio, but no other path waits for it, so its strip arrives late by
  that latency. Structure, as disabled: scenes do not hold it.

More than 16 groups is `TooManyAlignmentGroups` (69); a group that does
not exist is `NotFound` with `object-ref` 20. The capabilities list the
latency of each group (key 16, the default group first): the latency that
its outputs play at, its fixed latency, and `over` while the longest path
is over the fixed latency; key 3 stays the largest. Show a group's latency
from that list. A send's tap is a parameter; where the bus takes its
pre-fader sources before the inserts and the sending strip's inserts have
latency, a change of the tap makes a new plan, so the capabilities can
change after the `Set`.

### Signal generator and talkback

The show holds one generator (`Show` key 21) and one talkback (key 22),
each with destination buses (`spec/dsp/generator.md`). Their values are
parameters that scenes never store: `ParamRef::Generator` (12: on, kind,
frequency, level) and `ParamRef::Talkback` (13: on, level). The structure
is edits: `SetSignalBus` (61, a destination on or off, a new plan),
`SetTalkbackInput` (62, a backend input or none, a new plan) and
`SetTalkbackDim` (63, no plan). The model refuses a destination that is
not a bus (`ModelError::SignalBus`, 53) and a repeated one
(`DuplicateSignalBus`, 54).

- The engine clears both on switches in a show that it starts with or
  loads, so a stored show never starts a tone.
- The client whose `Set` turns talkback on holds it. When that client
  disconnects, the engine turns talkback off in the next control tick, in
  one commit that every client sees. A client that stays connected may
  leave it latched. Talkback from the host (MIDI, OSC) has no holder.
- While talkback is on and its dim option is set (the default), the cue
  bus plays at its dim level; the `CueBus` Dim switch does not change.
- An engine that follows in a protected group refuses these sets as it
  refuses every parameter set.

### Remote preamps

`Edit::AddPreamp(preamp)` (index 90) adds a preamp for a target that no
preamp names (`Invalid(PreampTarget)` else); `SetPreamp { preamp, value }`
(91) sets one value: `Gain(dB)`, `Pad`, `Phantom` or `HighPass(Hz or
none)`; `RemovePreamp` (92) removes it and its scene values; the device
keeps its state. None needs a plan. The model takes a gain of −30 to 90 dB
and a high-pass of 10 to 1000 Hz (`Invalid(PreampRange)` else); the device
clamps to what it offers. Only the owner's host sends values to the device
(see "Host settings"); on another engine the edit changes the show only,
and a client shows the preamp read-only, with the channel's trim as the
control. Ask for a held press before a client sends `Phantom`, and send
it as a transaction of its own: a transaction with a `Phantom` edit and
another edit is refused (`Invalid(PhantomNotAlone)`, model error 111).
That transaction is the only change that makes the owner's host switch
phantom power, and only on the target that the preamp has when it
commits: a move or a link change of the preamp before the device
confirms it ends the action, and the report gives the difference; a show load, a recall or any other edit leaves the device
as it is, and the host report gives the difference (`phantom_differs`).
To apply the show's value, send it again as such a transaction.

A target is a Tunnel endpoint input, a local device input, or an input of
a box behind a preamp driver package (`PreampTarget::Driver { driver,
device, input }`: the package name, the device ID that the driver gives
the box, at most 128 bytes, and the input; `Invalid(PreampDriver)`, model
error 146, else). A driver preamp has a link: the engine inputs that it
feeds, which the operator sets with `Edit::SetPreampLink { preamp, link }`
(index 147, the complete list). Only a driver preamp has a link, and an
engine input is in one link at most (`Invalid(PreampLink)`, 144, and
`Invalid(LinkTaken)`, 145). `Edit::MovePreamp { preamp, target }` (148)
moves a preamp to another target, for example a spare box: its ID,
values, link and scene values stay; a target that another preamp names
is refused (`Invalid(PreampTarget)`). Neither edit needs a plan. The
owner's host of a moved preamp moves its own owner entry from the old
target to the new one (`preamp_owner` changes; read the settings again),
and sends the new target gain, pad and high-pass, never phantom power.
The moves of one transaction move the owner entries as one mapping: two
preamps that swap targets each keep their own ownership. A
driver preamp whose driver is not installed, is off, or does not know the
box stays in the show and is not in the report's `preamps`; the report's
`drivers` tells which.

### Object renderers

The show's object renderers (`Show.renderers`) and a channel's object
(`Channel.object`) are described in [osc.md](osc.md), "Object renderers".
`Edit::AddRenderer(renderer)` (index 134) adds one at the end;
`SetRenderer(renderer)` (135) replaces the one with its ID (its objects
stay); `RemoveRenderer(id)` (136) removes it, and its channels name no
object after it; `SetChannelObject { channel, object }` (137) sets or
clears a channel's object (the renderer, the number from 1, the distance
0 to 1). None needs a plan. Two channels cannot name one object of a
renderer (`Invalid(ObjectTaken)`, model error 133); more than 16
renderers is `Invalid(Renderers)` (134); a channel object that names no
renderer is `Dangling` with `object-ref` 51. While a channel names an
object it has the position parameters (`channel-param` 10 to 14) also
with no surround send, and the distance (`channel-param` 35). An edit
that takes them away also takes their scene values, MIDI bindings and
soft keys. `Capabilities::renderers` (key 62) lists the protocols that
the engine's host sends; empty (absent) on an engine that sends none,
which keeps the renderers and objects of a show as they are.

### Automix groups

The show's automix groups (`Show.automix`, key 23) are automatic
microphone mixers in gain-sharing or NOM mode (`spec/dsp/automix.md`).
`Edit::AddAutomixGroup(group)` (index 149) adds one at the end;
`RemoveAutomixGroup(id)` (150) removes it and the scene values, MIDI
bindings and soft keys of its values and its members' values;
`RenameAutomixGroup { group, name }` (151) needs no plan;
`SetAutomixMember { group, channel, member }` (152) adds a channel (one in
another group moves, with its weight, bypass and chair) or removes it;
`SetAutomixSetup { group, mode, monitors }` (159) sets the mode and "Automix
the monitor sends too" (a plan; the members' strips fade). More than 4
groups is `Invalid(TooManyAutomixGroups)` (model error 147), more than 64
members `Invalid(AutomixMembers)` (148), a channel in two groups
`Invalid(AutomixChannel)` (149); a key between two members of a group is
`KeyCycle` (50). The values are parameters: `param-ref` 14 (a group's On,
NOM threshold −20 to 0 dB and NOM step 0 to 6 dB) and 15 (a member
channel's weight, −12 to +12 dB, bypass and chair). Each member's strip
meters carry its gain reduction (`strip-meters` key 5) and whether it was
open (key 6). `Capabilities::automix` (key 17) is true on an engine that
runs them; an engine without it keeps the groups and passes every member
at unity.

### Gangs

The show's gangs (`Show.gangs`, key 26, at most 16) link chosen controls
of their member channels (architecture section 6, "Gangs").
`Edit::PutGang(gang)` (index 155) adds a gang at the end or replaces the
one with its ID (name, colour, members, `link-set`, `suspended`);
`RemoveGang(id)` (156) removes it. Neither needs a plan. A channel in two
gangs is `Invalid(GangMember)` (model error 152), more than 16 gangs
`Invalid(TooManyGangs)` (151). The engine applies the link: the sets of a
`Set` or `Changes` request of a linked control of a member commit with
the sets of the other members, in one delta (`Change::Sets`, or
`Change::Combined` for `Changes`), so a client replays
them and never links on its own. A scene recall and its undo do not link.
A send links only into the same bus, so a mix client of that bus may make
every set of the fan-out. A suspended gang links nothing.

### Recorder and player

A PC engine's host has a recorder and a player (architecture section
8.11). They are virtual devices in the patch: the recorder's 64 tracks
are engine outputs 128 to 191 ("Rec 1" up) and the player's 64 tracks are
engine inputs 128 to 191 ("Play 1" up). A client patches them with the
normal `PatchOutput` and `PatchInput` edits; a tie line, a cue bus's
external input and the talkback input can take Play tracks too.

`HostRequest::Recorder(request)` (`host-request` 8) works also while the
engine follows. `Record { tracks, format }` starts tracks 1 to `tracks` in
`Int24` or `Float32`; `Stop` ends the take; `Load(Some(name))` puts a file
of the folder in the player, paused at its start, and `Load(None)` takes
it out; `Play`, `Pause`, `Locate(frame)` and `Loop(bool)` move it;
`Refresh` reads the folder and the free space again; `Delete(name)` and
`Rename { from, to }` change the folder, and refuse the file in the
player and the file that records. The
answer is `Done`, or `HostRefused` with the reason: a take that runs, no
clock, less than 1 GiB free (`RECORDER_RESERVE_BYTES`), a file with more
than 64 tracks or a rate outside 8 to 384 kHz, no file in the player. A
WAV or FLAC file at another rate than the engine plays resampled; a take
is always at the engine rate. The answers of `Download`, `Upload`,
`Delete` and `Rename` come later than others: the host's file worker
does their file I/O, never its control thread. A host without a recorder
answers `Failed(Unsupported)`.

An engine session restart (a clock failure, another clock or rate) ends
the take that runs. A recording that the operator did not stop goes on
at once in the next session with a clock at the same rate, in its next
part `take-NNN-2.wav` and on; at another rate it stops, and the notice
says both rates.

`EngineMessage::Recorder(state)` (`engine-message` 11) goes to every
client with an accepted hello, after its host report, at each change, and
five times a second while a take or the player runs, so every client
shows the same take time, levels and position. `RecorderState` holds the
track counts (key 0 and 1), the take (key 2: file, tracks, format, frames
recorded, frames lost because the disk did not keep up, the peak of each
track since the last state), the player (key 3: file, tracks, length,
position, playing, looping, underruns, peaks; length and position at
the engine rate), the WAV and FLAC files of the folder by name with their
tracks, rate, format, length at their own rate, size in bytes, the
frames that their recording lost and their kind (key 4), the free bytes
(key 5), the last failure or refusal in words (key 6, cleared by the
next request that works) and the gaps since the last Record (key 7: the
file that stopped, the file it goes on in or absent, the time not
recorded in ms, about).

Files move in parts, as shows do. `Download { name, offset }` answers
`RecordingChunk` (`response` 23) with at most 64 KiB from `offset` and the
file's size; ask again from the next offset until the size. It is
refused for the file that records. `Upload { name, chunk }` takes the
parts of a WAV or FLAC file in order from offset 0 (offset 0 starts it
again) and answers `Done` for each, or `Failed(ChunkOrder)` for a part
out of order; after the last part the file joins the folder if the
player plays it, never over a file, else the host refuses it and drops
it. The name is a plain file name that ends in `.wav` or `.flac` that no
file, take or other client's upload has; another client's upload of the
same name is refused, and an upload with no part for 60 s ends. The
file must leave 1 GiB free. A
view-only client may `Download` and `Refresh`. Files that come by SSH or a
USB drive show after `Refresh`: the host reads the folder by itself only
at its start, after each take and every 2 s while a take runs.

### Virtual soundcheck

`Request::Soundcheck(bool, patches)` (index 16, full access) starts the
virtual soundcheck (`true`) or returns to live (`false`). Start names the
B patch of each channel that it switches, each as `[input-patch, width]`
with the number of inputs that the channel takes (1 or 2), in channel order
(each channel with a B patch that does not stay live); when the engine's list differs it
answers
`Failed(PatchChanged)` (failure 23) and nothing changes. Return names none.
The engine makes the
change from the running show and commits it as one `Change::Combined`:
`Edit::SetSoundcheck` (edit 158) with each channel's source from just
before, or none, and the source sets. Start puts each channel with a B
patch on source B, except the channels that stay live
(`Edit::SetStaysLive`, edit 157, a client's transaction); Return puts each
kept source back. The answer is `Committed`, also with no change when the
mode already is so. The mode is in the show (`Show::soundcheck`, show key
28), so a client reads it from the snapshot and the deltas. While it is on,
a scene recall leaves channel sources as they are and a stored scene keeps
the source from before. An engine start and a show load end it. A soft key
can hold `SoftKeyAction::Soundcheck` (action 6). A soft key can also hold
`SoftKeyAction::TapTempo` (action 7), which is local tap-tempo state on the
surface and sends one `Request::Set` updating `tempo_bpm` on every `Delay`
instance in the show (without forcing `sync` on).

`Request::AllSources(side)` (index 17, full access) puts the channels on
source A or B as the engine's show is when it commits: each channel with a
patch on that side that does not stay live. The answer is `Committed`, with
no change when they all are on that side, or `Failed(Soundcheck)` (failure
22) while the virtual soundcheck is on: then nothing changes.

### Client access

`EngineMessage::Access` (index 10) is the first message of each remote
session, before the engine hello: what this client may change
(`lambda_protocol::Access`, CDDL `access`). The in-process link gets none
and has full access. A session keeps its access; a change of it closes the
session, and the next one has the new access.

The server checks each request against the access in one place,
`Access::allows`, which matches every request, host request, edit and
parameter in full, so a new one is refused until it is classified there:

- The table under "Client access" (operators) is the rule. A
  `Subscribe` passes `Access::limit`: a view client loses `listen` (key
  listen plays on a cue bus of the operators) and `midi`; a mix client
  keeps only `state`, `meters` and `telemetry`.
- Mix: `Set` with only these targets, a transaction with only
  `Edit::AddSend` into its buses (the sending strip a channel, the tap
  `MIX_SEND_TAP`, pre-fader as for an aux, and every value but the level at
  its default: the server has no show, so the rule is fixed), or `Changes`
  of both: `ParamRef::Send`
  into its buses with `Level`, `Pan` or `On`, and `ParamRef::Bus` of its
  buses with `Fader` or `Mute`.
- Every other request needs full access: the server answers it with
  `Failed(ViewOnly)` or `Failed(MixOnly)` (failure 17, 18), and the engine
  never sees it. This answer can come before the answers to earlier
  requests, which the engine gives.

`HostRequest::Clients(ClientsRequest)` (index 9) is about the paired
clients; the server answers it, also for the local UI. `List` answers
`Response::Clients` (index 21): each client's ID (the first 8 bytes of its
token digest), name, access, open sessions and seconds since a session of it
last opened or closed (absent: not since the engine started). `Pair(access)`
answers `Response::PairingCode` (index 22) with a code for a new client
with that access, its seconds left and the access, as `lambda-engine pair`
does: a live code for the same access stays, else a new code replaces it;
`HostRefused` while pairing is locked. `SetAccess { client, access }` and
`Revoke(client)` answer `Clients`, `HostRefused` for an unknown client and
`Failed(Storage)` when the file could not change. A mix needs 1 to 64
buses (`MAX_MIX_BUSES`); else `HostRefused`.

## Web client

The browser and desktop use the React client in `web/` and the Rust
`lambda-console` WebAssembly module. The engine serves the browser client
on the control port, so the page and its WebSocket have one origin.

- `ServerConfig::web` (`lambda-engine serve --web DIR`) names a directory
  with `index.html`, `assets/` and `fonts/` (`nix build
  .#lambda-web`). The server reads the files with a known type (`html`,
  `js`, `mjs`, `wasm`, `css`, `json`, `svg`, `png`, `ico`, `ttf`, `woff2`) recursively once
  at start, at most 64 MiB together. It serves only those exact names; `/`
  is `index.html`. Any other path is 404, and a method other than GET is
  405. Without `web`, every request that is not an upgrade is 404.
- The server reads the request head (at most 16 KiB) after TLS. A request
  with `Upgrade: websocket` goes on to the WebSocket handshake with the
  same bytes; any other request gets one response and the connection
  closes. The handshake budget and deadline (8, 10 s) also cover these
  requests.
- Each response has `Content-Security-Policy: default-src 'self';
  script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline';
  img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'`
  and `X-Content-Type-Options: nosniff`. The page can connect only to its
  own engine.
- The 64 MiB limit includes precompressed Brotli variants. The host
  serves each `.br` file only through its original URL when the client
  accepts Brotli. If the client excludes every available encoding it
  gets HTTP 406.
- Responses vary by `Accept-Encoding`. The server sets an `ETag` for each
  representation and answers a matching `If-None-Match` with HTTP 304.
  JavaScript, CSS, WebAssembly and WOFF2 files in `assets/` with a Vite
  fingerprint (a dash and 16 hex digits before the extension) are immutable
  for one year. Other files, including `index.html`, use
  `Cache-Control: no-cache` so the next visit checks for an update.

The client pairs and connects as described above, on `wss://` to the page's
host and port, with the client name "Lambda web". Differences from the
Rust client:

- **Trust.** A browser cannot read the certificate of its own WebSocket, so
  the client does not check `certificate-sha256` and keeps no pin. The
  browser's certificate check is the trust: the operator accepts the
  engine's self-signed certificate once for its address. Check its
  fingerprint against `Server::certificate_fingerprint()` in the browser's
  certificate view if the network is not trusted.
- **Storage.** The token is in the page's `localStorage`, under
  `lambda-token:HOST:PORT`, as hex text. Anyone with access to that browser
  profile can use it. Forget on the Connect screen removes it; revoke it on
  the engine as for any client.
- **Link loss.** The browser API has no WebSocket ping, and a browser closes
  a dead socket only after minutes. So the client sends `ClientMessage::Ping`
  every 2 s; the server answers `EngineMessage::Pong` itself, also while the
  engine is down. When no message comes for 6 s, the same limits as
  `lambda-client`, the client closes the socket: the UI shows Connecting
  and its controls are off at once. After a link that was open closes, it
  opens again with the same waits as `Connection` (0.5 s, doubling to
  5 s).
- **Errors.** The browser gives no reason for a failed WebSocket; the client
  shows "No engine answered", which also covers a certificate that the
  browser does not accept.
- The browser Connect screen shows the serving host and port. To use
  another engine, open its URL.

## Discovery

The server advertises `_lambda._tcp.local.` through pure-Rust `mdns-sd` 0.21,
without a system DNS-SD library. TXT properties contain `engine-id` (the stable
UUID) and `name` (the engine name). The UUID is the instance label and part of the
host label, so two engines with the same display name do not collide. The server
withdraws the advertisement when it stops.

`lambda_client::discover(timeout)` browses within the supplied time window and
returns IPv4 addresses, names and engine IDs. `Browser` browses on a background
thread (2 s, then a pause of 8 s) and keeps the last result; the desktop
Connect screen reads it without blocking. Explicit
addresses remain supported when multicast discovery is unavailable. Discovery
records are untrusted hints: they never replace certificate pins or pairing.
