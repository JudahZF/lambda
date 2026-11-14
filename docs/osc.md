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
argument. A trigger (a scene step or `/lambda/solo/clear`) and
`/lambda/subscribe` and `/lambda/unsubscribe` have none or one. Addresses
and parameter keys are case-sensitive. Wildcards do not match.

### Scenes

| Address | OSC type | Value | Feedback |
| --- | --- | --- | --- |
| `/lambda/scene/recall` | `i` (int32) | The stored scene number, 0 to 65535. This is `Scene.number`, not the scene's list position. | no |
| `/lambda/scene/go` | none, `i` or `f` | Recalls the next scene (`SceneRequest::Go`). | no |
| `/lambda/scene/next` | none, `i` or `f` | Moves the next scene one scene up, with no recall (`SceneRequest::Next`). | no |
| `/lambda/scene/previous` | none, `i` or `f` | Moves the next scene one scene down, with no recall (`SceneRequest::Previous`). | no |
| `/lambda/scene/undo` | none, `i` or `f` | Takes back the last recall (`SceneRequest::Undo`). | no |
| `/lambda/scene/pointer/next` | `i` | Feedback only: the number of the next scene, the one that Go recalls; -1 for none. | yes |
| `/lambda/scene/pointer/last` | `i` | Feedback only: the number of the scene that was recalled last; -1 for none. | yes |

A trigger (the four scene steps here and `/lambda/solo/clear`) acts on a
message with no argument, or with one int32 or float32 that is not 0
(control surfaces send a button as a float32). A value of 0 is a button's
release: it does nothing and counts as ignored. Any other argument is
ignored. Go with no next scene and Undo with no recall to take back do
nothing; the engine answers `Failed(NothingToRecall)`, and the listener
does not count that as rejected. The pointer numbers use -1 for none
because 0 is a valid scene number. The listener ignores a message to a
pointer address.

### Strips

`<s>` is `channel/<n>`, `bus/<n>` or `id/<uuid>` (see below). Each address
has feedback, in the numbered form.

| Address | OSC type | Value | Strips |
| --- | --- | --- | --- |
| `/lambda/<s>/fader` | `f` (float32) | Fader level in dB, at most +10. Negative infinity means off. | all |
| `/lambda/<s>/mute` | `i` | 0: unmute; 1: mute. | all |
| `/lambda/<s>/pan` | `f` | -1: left; 0: centre; +1: right. Stereo strips use balance. | all |
| `/lambda/<s>/trim` | `f` | Trim in dB, -24 to +24. On a bus, the trim of the summed sources. | all |
| `/lambda/<s>/polarity` | `i` | Polarity invert of the left (or mono) side: 0 normal; 1 inverted. | all |
| `/lambda/<s>/polarity/right` | `i` | Polarity invert of the right side, 0 or 1. A surround bus has one switch, `polarity`, for every channel. | stereo |
| `/lambda/<s>/solo` | `i` | 0: off; 1: PFL; 2: AFL. | all |
| `/lambda/<s>/align` | `f` | Alignment delay in ms, 0 to 340; the engine clamps it to its own maximum (capabilities key 15). | channels |
| `/lambda/<s>/source` | `i` | The active source: 0 A; 1 B. | channels |
| `/lambda/<s>/stereo/mode` | `i` | The stereo mode code, 0 to 5 (`StereoMode::code`). | stereo channels |
| `/lambda/<s>/stereo/width` | `f` | The stereo width in percent, 0 to 100. | stereo channels |
| `/lambda/<s>/delay` | `f` | Bus delay in ms, 0 to 680. | buses |
| `/lambda/<s>/followpan` | `i` | 1: a post-fader source arrives through the sending strip's pan (and position, into a surround bus); 0: not. | stereo and surround buses |
| `/lambda/<s>/position/azimuth` | `f` | The azimuth of the channel's position for surround sends, in degrees, -180 to 180, 0 at the front, positive to the right. | channels that send to a surround bus |
| `/lambda/<s>/position/elevation` | `f` | The elevation, in degrees, 0 to 90. | channels that send to a surround bus |
| `/lambda/<s>/position/divergence` | `f` | The divergence, in percent, 0 to 100. | channels that send to a surround bus |
| `/lambda/<s>/position/centre` | `f` | The centre share, in percent, 0 to 100 (also the LCR control with the pan). | channels that send to a surround bus |
| `/lambda/<s>/position/spread` | `f` | The spread of a stereo channel, in degrees, 0 to 90. | channels that send to a surround bus |
| `/lambda/<s>/send/<b>/level` | `f` | The level of the send to bus `<b>` in dB, at most +10. Negative infinity means off. | all |
| `/lambda/<s>/send/<b>/on` | `i` | The send to bus `<b>`: 0 off; 1 on. | all |

A strip that does not have the parameter (a stereo-only value on a mono
strip, a channel value on a bus) ignores the message and sends no
feedback for it.

`<n>` is the **1-based operator order** in the current show's channel or bus
list, and `<b>` is the 1-based order of the bus that receives the send.
Reordering a strip changes its numbered address. The ID form
`/lambda/id/<uuid>` uses the strip's stable UUID and does not change when
the strip moves or is renamed. The ID must name a channel or a bus (or a
group, see "Groups"); it cannot name an FX instance or scene. In the ID
form, the bus of a send is its UUID too:
`/lambda/id/<uuid>/send/<bus uuid>/level`. A send address works only for a
send that exists.

### Groups

`<g>` is `dca/<n>`, `mutegroup/<n>` or `id/<uuid>`. Each address has
feedback, in the numbered form.

| Address | OSC type | Value | Groups |
| --- | --- | --- | --- |
| `/lambda/<g>/fader` | `f` | The DCA fader in dB, at most +10. Negative infinity means off. It adds to each member's own fader. | DCA |
| `/lambda/<g>/mute` | `i` | The DCA mute: 0 off; 1 mutes every member. | DCA |
| `/lambda/<g>/on` | `i` | The mute group: 0 off; 1 mutes every member. | mute group |

`<n>` is the 1-based position in the show's DCA list or mute group list,
as for strips. The ID form uses the group's stable UUID; `/lambda/id/<uuid>`
names a channel, a bus, a DCA or a mute group. A key that the group does
not have (`on` on a DCA, `fader` on a mute group) is ignored. A group
address does not change the members' own fader or mute values: they keep
their own feedback.

### FX, cue, solo and subscriptions

| Address | OSC type | Value | Feedback |
| --- | --- | --- | --- |
| `/lambda/fx/<instance uuid>/<param key>` | `f` | An FX parameter, in its catalogue units and range. | yes |
| `/lambda/fx/<instance uuid>/bypass` | `i` | FX bypass: 0 in; 1 bypassed. | yes |
| `/lambda/cue/level` | `f` | The cue bus level in dB, at most +10. Negative infinity means off. | yes |
| `/lambda/cue/dim` | `i` | Cue dim: 0 off; 1 on. | yes |
| `/lambda/cue/dim/level` | `f` | The dim level in dB, -40 to 0. | yes |
| `/lambda/cue/mono` | `i` | Cue mono: 0 off; 1 on. | yes |
| `/lambda/cue/pfltrim` | `f` | The PFL trim in dB, -24 to 0. | yes |
| `/lambda/generator/on` | `i` | The signal generator: 0 off; 1 on. It is off when the engine starts or loads a show. | yes |
| `/lambda/generator/kind` | `i` | The signal: 0 sine; 1 white noise; 2 pink noise. | yes |
| `/lambda/generator/freq` | `f` | The sine frequency in Hz, 20 to 20000. | yes |
| `/lambda/generator/level` | `f` | The level in dBFS, -60 to -18: the peak of the sine, the RMS of noise. | yes |
| `/lambda/talkback/on` | `i` | Talkback: 0 off; 1 on. It stays on until a message turns it off, or the OSC input stops. | yes |
| `/lambda/talkback/level` | `f` | The talkback level in dB, at most +10. Negative infinity means off. | yes |
| `/lambda/solo/clear` | none, `i` or `f` | A trigger: clears every solo (`Request::ClearSolo`). The solos' own feedback shows the result. | no |
| `/lambda/subscribe` | none, or `i` | Starts or renews feedback. The optional int32 is the reply port, 1 to 65535. | — |
| `/lambda/unsubscribe` | none, or `i` | Ends feedback to the sender's IP address and that port. | — |

`<instance uuid>` is the stable UUID of an allocated FX instance, not its
insert position. `<param key>` is the exact `ParamDesc.key` from that FX
kind's `lambda-dsp` catalogue, for example `threshold_db` for a compressor.
`bypass` is not a catalogue key; it is the bypass of the instance. FX
switches and choices also use float32 arguments, but their values must be
whole numbers accepted by the catalogue. OSC pan values are converted to the
model's -100 to +100 scale.

OSC cannot address a send's pan and tap, a send's own surround position
and LFE level, or plug-in parameters. MIDI and the WebSocket protocol can.

The strip keys are one table in `lambda-host` (`osc::KEYS`): key, channel
parameter, bus parameter and argument type. Both the parsing of an address
and the feedback use it, so a new strip parameter needs one row there. The
group keys (`osc::GROUP_KEYS`: key, DCA parameter, mute group parameter)
and the cue keys (`osc::CUE_KEYS`) are tables of the same kind.

## Feedback

A sender asks for feedback with `/lambda/subscribe`. The subscriber is the
sender's IP address and the port that the message names, or the sender's
source port when it names none.

- **First burst.** Each subscribe message queues the current value of every
  address that has feedback, for every strip in order (the channels, then
  the buses; each with its base parameters, its sends, the FX in insert
  order and its solo), then each DCA's fader and mute and each mute
  group's switch (in show order), then the cue level, dim, dim level, mono
  and PFL trim, the generator's and talkback's values, and the two scene
  pointers.
- **Changes.** Then the listener sends every change of those values, from
  any cause: an OSC sender, MIDI, a client, a scene recall. A recall, Go,
  Next, Previous or Undo sends the scene pointers that changed. A scene recall
  with a ramp sends each target value once: the numbers and a mute that
  turns on when the recall starts, the other switches when the ramp ends
  (the engine commits them then). After a
  structural change or a new show (an engine restart, a show load), it
  sends each value that differs from the last one that it sent to that
  subscriber.
- **Numbers follow positions.** Feedback always uses the numbered form.
  When a strip, a DCA or a mute group is added, removed or moved, the
  numbers of others in its list can change. The subscriber then gets each
  numbered address whose value differs from the last one that the
  listener sent there, so each number shows the object that now has it. A
  number that no longer exists (the last one, after a removal) gets no
  message: the subscriber keeps its last value. A sender that must follow
  one object across moves sets it by its ID form.
- **Form.** Each feedback message is the message that sets that value: the
  numbered form for strips, sends and groups, the UUID form for FX, with
  the argument type of the tables above. A fader that is off sends
  negative infinity; pan sends -1 to +1; mute, polarity, follow pan, send
  on, bypass, a DCA mute, a mute group, cue dim and cue mono send 0 or 1;
  the source sends 0 or 1; the stereo mode sends 0 to 5; solo sends 0, 1
  or 2. The scene pointers are feedback only.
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
sets and scene requests through that handle, not directly to the DSP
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
(of a strip or a DCA), a send level and the cue level. A whole number (the
source, the stereo mode) must be an int32, not a float32.

`OscServer::stats()` reports counters since the listener started:

- `received`: UDP datagrams received.
- `sent`: requests sent to the engine, not acknowledgements or guaranteed commits.
- `ignored`: malformed, unsupported, unknown or out-of-range datagrams,
  triggers with a value of 0, and subscribe messages beyond the 8
  subscribers.
- `rejected`: requests that the engine rejected after local validation, for
  example if another client removed the target before the request arrived,
  or a set, a scene request or a clear solo while the engine follows in a
  protected group. Go and Undo with nothing to recall are not rejections.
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
/lambda/channel/3/stereo/mode   ,i 2
/lambda/bus/2/polarity/right    ,i 1
/lambda/scene/recall            ,i 42
/lambda/scene/go
/lambda/scene/next              ,i 1
/lambda/dca/1/fader             ,f -3.0
/lambda/mutegroup/2/on          ,i 1
/lambda/cue/dim                 ,i 1
/lambda/solo/clear
/lambda/subscribe               ,i 9001
/lambda/unsubscribe             ,i 9001
```

These lines show an address, OSC type tag and argument. Send binary OSC
packets, not these text lines.
