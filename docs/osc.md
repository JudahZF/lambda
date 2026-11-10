# Lambda OSC control

OSC controls the running show over UDP and sends feedback to senders that
ask for it. It is off by default. The settings are part of the show
(`Show.osc`, set on the Setup screen): `OscSettings.enabled` turns the
listener on, and `OscSettings.port` selects the port (default: 9000).
`OscServer::start` listens on all IPv4 interfaces. `OscServer::bind` can
restrict the listener to a control interface or loopback, but the host uses
`start`. The host checks the show's OSC settings about once a second and stops
and restarts the listener when they change. The listener lasts across engine
restarts. A listener that does not start shows in `HostStatus::osc`.

OSC has no authentication, pairing or encryption. Use a trusted control
network and restrict access with the host firewall. Use the paired TLS
WebSocket protocol for remote control over an untrusted network. The
listener sends datagrams only to subscribers (see "Feedback").

## Addresses

Each datagram contains one OSC message. A set message has exactly one
argument; `/lambda/subscribe` and `/lambda/unsubscribe` have none or one.
Addresses and parameter keys are case-sensitive. Wildcards do not match.

| Address | OSC type | Value | Feedback |
| --- | --- | --- | --- |
| `/lambda/scene/recall` | `i` (int32) | The stored scene number, 0 to 65535. This is `Scene.number`, not the scene's list position. | no |
| `/lambda/channel/<n>/fader` | `f` (float32) | Fader level in dB, at most +10. Negative infinity means off. | yes |
| `/lambda/channel/<n>/mute` | `i` | 0: unmute; 1: mute. | yes |
| `/lambda/channel/<n>/pan` | `f` | -1: left; 0: centre; +1: right. Stereo strips use balance. | yes |
| `/lambda/channel/<n>/trim` | `f` | Channel trim in dB, -24 to +24. | yes |
| `/lambda/channel/<n>/solo` | `i` | 0: off; 1: PFL; 2: AFL. | yes |
| `/lambda/channel/<n>/send/<b>/level` | `f` | The level of the send to bus `<b>` in dB, at most +10. Negative infinity means off. | yes |
| `/lambda/channel/<n>/send/<b>/on` | `i` | The send to bus `<b>`: 0 off; 1 on. | yes |
| `/lambda/bus/<n>/fader` | `f` | Bus fader level in dB, with the same range as a channel. | yes |
| `/lambda/bus/<n>/mute` | `i` | 0: unmute; 1: mute. | yes |
| `/lambda/bus/<n>/pan` | `f` | Pan or balance, -1 to +1. | yes |
| `/lambda/bus/<n>/solo` | `i` | 0: off; 1: PFL; 2: AFL. | yes |
| `/lambda/bus/<n>/send/<b>/level` | `f` | The level of the bus's send to bus `<b>`, in dB. | yes |
| `/lambda/bus/<n>/send/<b>/on` | `i` | The bus's send to bus `<b>`, 0 or 1. | yes |
| `/lambda/id/<uuid>/fader` | `f` | Channel or bus fader level in dB. | as the numbered form |
| `/lambda/id/<uuid>/mute` | `i` | Channel or bus mute, 0 or 1. | as the numbered form |
| `/lambda/id/<uuid>/pan` | `f` | Channel or bus pan or balance, -1 to +1. | as the numbered form |
| `/lambda/id/<uuid>/trim` | `f` | Channel trim in dB. A bus has no trim. | as the numbered form |
| `/lambda/id/<uuid>/solo` | `i` | Channel or bus solo, 0 to 2. | as the numbered form |
| `/lambda/id/<uuid>/send/<bus uuid>/level` | `f` | The level of the send to that bus, in dB. | as the numbered form |
| `/lambda/id/<uuid>/send/<bus uuid>/on` | `i` | The send to that bus, 0 or 1. | as the numbered form |
| `/lambda/fx/<instance uuid>/<param key>` | `f` | An FX parameter, in its catalogue units and range. | yes |
| `/lambda/fx/<instance uuid>/bypass` | `i` | FX bypass: 0 in; 1 bypassed. | yes |
| `/lambda/subscribe` | none, or `i` | Starts or renews feedback. The optional int32 is the reply port, 1 to 65535. | — |
| `/lambda/unsubscribe` | none, or `i` | Ends feedback to the sender's IP address and that port. | — |

`<n>` is the **1-based operator order** in the current show's channel or bus
list, and `<b>` is the 1-based order of the bus that receives the send.
Reordering a strip changes its numbered address. The ID form uses the
strip's stable UUID and does not change when the strip moves or is renamed.
The ID must name a channel or a bus; it cannot name an FX instance or scene.
In the ID form, the bus of a send is its UUID too. A send address works only
for a send that exists.

`<instance uuid>` is the stable UUID of an allocated FX instance, not its
insert position. `<param key>` is the exact `ParamDesc.key` from that FX
kind's `lambda-dsp` catalogue, for example `threshold_db` for a compressor.
`bypass` is not a catalogue key; it is the bypass of the instance. FX
switches and choices also use float32 arguments, but their values must be
whole numbers accepted by the catalogue. OSC pan values are converted to the
model's -100 to +100 scale.

OSC cannot address the active source, polarity, the alignment delay, a
send's pan and tap, the cue level or plug-in parameters. MIDI and the
WebSocket protocol can.

## Feedback

A sender asks for feedback with `/lambda/subscribe`. The subscriber is the
sender's IP address and the port that the message names, or the sender's
source port when it names none.

- **First burst.** Each subscribe message queues the current value of every
  address that has feedback, for every strip in order (the channels, then
  the buses; each with its base parameters, its sends, the FX in insert
  order and its solo).
- **Changes.** Then the listener sends every change of those values, from
  any cause: an OSC sender, MIDI, a client, a scene recall. A scene recall
  with a ramp sends each target value once: the numbers and a mute that
  turns on when the recall starts, the other switches when the ramp ends
  (the engine commits them then). After a
  structural change or a new show (an engine restart, a show load), it
  sends each value that differs from the last one that it sent to that
  subscriber; a reordered strip so gets the values of its new number.
- **Form.** Each feedback message is the message that sets that value: the
  numbered form for strips and sends, the UUID form for FX, with the
  argument type of the table above. A fader that is off sends negative
  infinity; pan sends -1 to +1; mute, send on and bypass send 0 or 1; solo
  sends 0, 1 or 2.
- **Time.** A subscription lasts 60 seconds (`osc::SUBSCRIPTION`) after its
  last subscribe message. Send `/lambda/subscribe` again before then, for
  example every 30 seconds; each one also queues the first burst again.
  `/lambda/unsubscribe` with the same port ends it at once.
- **Limits.** At most 8 subscribers (`osc::MAX_SUBSCRIBERS`). A subscribe
  message from a ninth subscriber is ignored, and it gets nothing. The
  listener never sends to an address that did not subscribe.
- **Pace.** To each subscriber, at most one message per address each 20 ms
  (`osc::INTERVAL`): a newer value waits and replaces the older one, so the
  latest value always arrives. And at most 4 datagrams at once
  (`osc::BURST`), then one each 2 ms (`osc::PACE`): 500 a second, so the
  first burst of a large show takes a few seconds and does not flood a
  small device.

Feedback is UDP: it gives no promise of arrival, and nothing is sent again
if it is lost. The next change, or the next subscribe, sends the value
again.

## Execution

The listener attaches its own `ClientHandle` to the host's client hub. It
sends a protocol hello, requests a show snapshot, and follows committed
deltas. It subscribes again after a new engine hello. It sends parameter
sets and scene recall requests through that handle, not directly to the DSP
or to a copy of the model. Feedback comes from the same deltas, on the
listener's own thread.

The engine applies parameter sets with its normal smoothing and broadcasts
the result. Scene recall uses the engine's scene scope, recall safes and
ramp time. The listener waits for each request's response and committed
delta before it sends the next request. It does not read the socket while it
waits, so new datagrams wait in the operating system's receive buffer; a full
buffer drops them. Feedback goes on while it waits. While no engine runs
(architecture section 8.4), a sent request waits in the host for the next
engine. UDP itself does not guarantee arrival, order or delivery. There are
no acknowledgements or retransmissions.

## Rejected input and counters

The datagram limit is 1536 bytes. Bundles, scheduled timetags, arrays, multiple
messages in a datagram, additional arguments, trailing bytes and types other
than the exact int32 or float32 type above are not supported. They are
ignored. Malformed packets, unknown addresses or IDs, missing scene numbers,
NaN, positive infinity and out-of-range values are also ignored, and so is a
set message with no argument. Negative infinity is valid only for a fader
and a send level.

`OscServer::stats()` reports counters since the listener started:

- `received`: UDP datagrams received.
- `sent`: requests sent to the engine, not acknowledgements or guaranteed commits.
- `ignored`: malformed, unsupported, unknown or out-of-range datagrams, and
  subscribe messages beyond the 8 subscribers.
- `rejected`: requests that the engine rejected after local validation, for
  example if another client removed the target before the request arrived.
- `subscriptions`: subscribe and unsubscribe messages that the listener took.
- `replies`: feedback datagrams sent.

The fields are read independently and can cover slightly different instants.
Datagrams lost by UDP before receipt cannot be counted. Dropping the listener
stops its worker, releases the socket and detaches its engine client.

## Examples

```text
/lambda/channel/1/fader         ,f -6.0
/lambda/bus/1/mute              ,i 1
/lambda/channel/2/pan           ,f 0.25
/lambda/channel/2/send/3/level  ,f -10.0
/lambda/channel/2/solo          ,i 1
/lambda/scene/recall            ,i 42
/lambda/subscribe               ,i 9001
/lambda/unsubscribe             ,i 9001
```

These lines show an address, OSC type tag and argument. Send binary OSC
packets, not these text lines.
