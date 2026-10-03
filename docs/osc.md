# Lambda OSC control

OSC controls the running show over UDP. It is off by default. The settings
are part of the show (`Show.osc`, set on the Setup screen): `OscSettings.enabled`
turns the listener on, and `OscSettings.port` selects the port (default: 9000).
`OscServer::start` listens on all IPv4 interfaces. `OscServer::bind` can
restrict the listener to a control interface or loopback, but the host uses
`start`. The host checks the show's OSC settings about once a second and stops
and restarts the listener when they change. The listener lasts across engine
restarts. A listener that does not start shows in `HostStatus::osc`.

OSC has no authentication, pairing or encryption. Use a trusted control
network and restrict access with the host firewall. Use the paired TLS
WebSocket protocol for remote control over an untrusted network.

## Addresses

Each datagram contains one OSC message with exactly one argument. Addresses
and parameter keys are case-sensitive. Wildcards do not match.

| Address | OSC type | Value |
| --- | --- | --- |
| `/lambda/scene/recall` | `i` (int32) | The stored scene number, 0 to 65535. This is `Scene.number`, not the scene's list position. |
| `/lambda/channel/<n>/fader` | `f` (float32) | Fader level in dB, at most +10. Negative infinity means off. |
| `/lambda/channel/<n>/mute` | `i` | 0: unmute; 1: mute. |
| `/lambda/channel/<n>/pan` | `f` | -1: left; 0: centre; +1: right. Stereo strips use balance. |
| `/lambda/bus/<n>/fader` | `f` | Bus fader level in dB, with the same range as a channel. |
| `/lambda/bus/<n>/mute` | `i` | 0: unmute; 1: mute. |
| `/lambda/bus/<n>/pan` | `f` | Pan or balance, -1 to +1. |
| `/lambda/id/<uuid>/fader` | `f` | Channel or bus fader level in dB. |
| `/lambda/id/<uuid>/mute` | `i` | Channel or bus mute, 0 or 1. |
| `/lambda/id/<uuid>/pan` | `f` | Channel or bus pan or balance, -1 to +1. |
| `/lambda/fx/<instance uuid>/<param key>` | `f` | An FX parameter, in its catalogue units and range. |

`<n>` is the **1-based operator order** in the current show's channel or bus
list. Reordering a strip changes its numbered address. The ID form uses the
strip's stable UUID and does not change when the strip moves or is renamed.
The ID must name a channel or a bus; it cannot name an FX instance or scene.

`<instance uuid>` is the stable UUID of an allocated FX instance, not its
insert position. `<param key>` is the exact `ParamDesc.key` from that FX
kind's `lambda-dsp` catalogue, for example `threshold_db` for a compressor.
FX switches and choices also use float32 arguments, but their values must be
whole numbers accepted by the catalogue. OSC pan values are converted to the
model's -100 to +100 scale.

## Execution

The listener attaches its own `ClientHandle` to the host's client hub. It
sends a protocol hello, requests a show snapshot, and follows committed
deltas. It subscribes again after a new engine hello. It sends parameter
sets and scene recall requests through that handle, not directly to the DSP
or to a copy of the model.

The engine applies parameter sets with its normal smoothing and broadcasts
the result. Scene recall uses the engine's scene scope, recall safes and
ramp time. The listener waits for each request's response and committed
delta before it sends the next request. It does not read the socket while it
waits, so new datagrams wait in the operating system's receive buffer; a full
buffer drops them. While no engine runs (architecture section 8.4), a sent
request waits in the host for the next engine. UDP itself does not guarantee
arrival, order or delivery. There are no OSC replies or retransmissions.

## Rejected input and counters

The datagram limit is 1536 bytes. Bundles, scheduled timetags, arrays, multiple
messages in a datagram, additional arguments, trailing bytes and types other
than the exact int32 or float32 type above are not supported. They are
ignored. Malformed packets, unknown addresses or IDs, missing scene numbers,
NaN, positive infinity and out-of-range values are also ignored. Negative
infinity is valid only for a fader.

`OscServer::stats()` reports counters since the listener started:

- `received`: UDP datagrams received.
- `sent`: requests sent to the engine, not acknowledgements or guaranteed commits.
- `ignored`: malformed, unsupported, unknown or out-of-range datagrams.
- `rejected`: requests that the engine rejected after local validation, for
  example if another client removed the target before the request arrived.

The fields are read independently and can cover slightly different instants.
Datagrams lost by UDP before receipt cannot be counted. Dropping the listener
stops its worker, releases the socket and detaches its engine client.

## Examples

```text
/lambda/channel/1/fader ,f -6.0
/lambda/bus/1/mute      ,i 1
/lambda/channel/2/pan   ,f 0.25
/lambda/scene/recall    ,i 42
```

These lines show an address, OSC type tag and argument. Send binary OSC
packets, not these text lines.
