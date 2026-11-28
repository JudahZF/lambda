# Base strip

Status: **reference contract**, 3 October 2026. Implementation:
`crates/lambda-dsp/src/base.rs`; the bus formats, the panner and the fold:
`crates/lambda-dsp/src/surround.rs`. These operations have no FX wire code.

## Purpose

The base operations provide trim, per-side polarity, whole-sample alignment
delay (and the longer bus delay), ramped mute, fader, mono pan, stereo
balance, sends, ordered summing and sample peak meters. The engine calls the operations directly so it can put
inserts and meter taps between them. `Base` is a convenience composition without
inserts or sends, not a replacement for the engine's tap schedule. Both the PC
and Qubit implementations MUST follow the sample equations and control timing
below. Finite audio above nominal full scale is permitted; there is no limiter.

## Parameters

This table is exactly `<Base as Kernel>::PARAMS`. All defaults apply at creation.
`-inf` is IEEE 754 negative infinity. A linear taper is descriptor metadata, not
a prescribed UI fader scale. The UI MUST NOT interpolate a dB value arithmetically
between `-inf` and a finite value. It selects off explicitly.

| ID | key | name | unit | min | max | default | taper | kind | smoothing |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `trim_db` | Trim | dB | -24 | +24 | 0 | linear | continuous | 10 ms, linear gain |
| 2 | `polarity_invert` | Polarity invert (mono/left) | none | 0 | 1 | 0 | linear | toggle | none |
| 3 | `delay_ms` | Alignment delay | ms | 0 | 340 | 0 | linear | continuous | whole-sample quantization, then 5 ms linear tap crossfade |
| 4 | `mute` | Mute | none | 0 | 1 | 0 | linear | toggle | 5 ms, linear gain |
| 5 | `fader_db` | Fader | dB | -inf | +10 | 0 | linear | continuous | 10 ms, linear gain |
| 6 | `pan_percent` | Pan or balance | percent | -100 | +100 | 0 | linear | continuous | 20 ms, linear position |
| 7 | `polarity_invert_right` | Polarity invert (right) | none | 0 | 1 | 0 | linear | toggle | none |

ID 2 controls mono or left only. ID 7 controls right only and has no signal
effect on a mono strip. Toggle values are exactly 0 or 1. Unknown IDs do
nothing. `Base::set_param` takes the table's units; it converts
`pan_percent / 100` to the direct primitive's position unit.

The direct operations do not have FX parameter IDs. Their controls are:

| Operation | Control | Range and default | Smoothing |
| --- | --- | --- | --- |
| `GainStage` | `set_gain_db(dB)` | -inf..+24 dB; creation chooses its settled initial gain | 10 ms linear gain |
| `Polarity` | `Normal` / `Inverted` | default normal | immediate sign change |
| `AlignmentDelay` | `set_delay_samples(n)` | Channel alignment, PC engine (340 ms ring): 0..16320 at 48 kHz, 0..32640 at 96 kHz; Qubit role (10 ms ring): 0..480 at 48 kHz, 0..960 at 96 kHz. Bus delay (680 ms ring): 0..32640 at 48 kHz, 0..65280 at 96 kHz. Default 0 | 5 ms linear tap crossfade |
| `Mute` | `set_muted(bool)` | default false | 5 ms linear gain |
| `StereoImage` | `set_mode(mode)`, `set_width(w)` | mode L/R, R/L, mono, L/L, R/R or M/S, default L/R; `w` 0..1, default 1 | mode: 5 ms linear crossfade, queued as the alignment delay; width: 20 ms linear |
| `Pan` | `set_position(p)` | -1..+1; default 0 | 20 ms linear position |
| `Send` | `gain`, `pan` controls above | default 0 dB, centre | each control has its own ramp |
| `sum_into` | linear gain argument | finite, not a dB value; no stored default | none |
| `PeakMeter` | width at creation | mono or stereo; initial peaks zero | none |

Direct gain controls clamp values above +24 dB. Finite negative dB values have
no lower bound; gains below the flush floor become zero. NaN and positive
infinity are ignored by `set_gain_db` and the Base trim and fader setters;
they select unity at `GainStage::new`. Direct delay controls clamp to the
rate's maximum. Pan controls clamp to
[-1,+1], including infinities; a NaN setter is ignored. Stateless `pan_gains`
and `balance_gains` treat NaN as centre. These guards are not a substitute for
model validation. All vector inputs and normal engine inputs MUST be valid.

For a gain, mute or pan ramp, a command with the same target does not restart
the ramp. A different target starts a full new ramp from the current value.
Commands take effect on the next processed frame. There is no block-rate
quantization. Alignment delay has the distinct queued-update rule below.

## Signal flow

The engine's channel order is:

1. Source selection (engine-owned, not part of this kernel).
2. Trim gain.
3. Polarity, independently per side.
3a. The preamp model, while its model is not Off
   ([preamp_model.md](preamp_model.md); PC only, 15 frames of latency).
4. Stereo mode and width, a stereo channel only
   ([Stereo mode and width](#stereo-mode-and-width)).
5. Alignment delay, independently per side, with a common delay setting.
6. Ordered inserts (engine-owned).
7. Mute gain, with the strip's groups ([DCA groups and mute
   groups](#dca-groups-and-mute-groups)).
8. Fader gain, with the strip's DCA groups.
9. Pan for mono to stereo, or balance for stereo to stereo.
10. Bus contributions, with each send reading its engine-selected pre/post-fader
   tap and applying its own gain and pan/balance. The strip's mute also
   applies to a pre-fader tap ([Engine signal widths](#engine-signal-widths)).

The engine's bus order is:

1. The sum of the bus sources (engine-owned, [Engine signal widths](#engine-signal-widths)),
   then the signal generator and talkback where the bus is their
   destination ([generator.md](generator.md), "Where they enter").
2. Trim gain, -24 to +24 dB, default 0 dB, with the 10 ms gain ramp.
3. Polarity, independently per side.
4. Ordered inserts (engine-owned).
5. Delay, independently per side, with a common delay setting: the
   alignment delay of [Alignment delay](#alignment-delay) with a 680 ms
   ring, 0 to 680 ms, default 0.
6. Mute gain, with the bus's groups.
7. Fader gain, with the bus's DCA groups.
8. Pan for a mono bus (it has no effect on the bus output), or balance for
   a stereo bus.
9. Bus contributions, as for a channel.

`Base::process` implements steps 2, 3, 5, 7, 8, 9 of the channel order in
place; it has no stereo mode or width. Its mono case stops
before applying pan because an in-place mono slice cannot become stereo.
The pan position still advances once per mono frame. Its stereo case applies
balance, without crossfeed. `Base::process_mono_to_stereo` implements these same
steps for a mono input and writes, rather than adds, two output buffers. It
MUST only be used on a mono-configured `Base`.

`Base::meter` measures the post-fader, pre-pan sample for each source side.
Other fixed taps use independent `PeakMeter` objects placed by the engine.
A send does not contain mute or select its source tap. It adds to the current
destination contents. `sum_into` adds one contribution without pan or a ramp.

All stereo-linked controls advance once per frame, not once per side. All
slices in one operation MUST have equal lengths. A `Base` block has 1..1024
frames, no more than the configured maximum. Processing, control changes,
reset and meter reads MUST NOT allocate, free, lock, block or perform I/O.
Construction is the only allocation point; each alignment delay owns a ring.
The engine MUST keep destruction off the real-time thread.

## Equations

### Number representation and rounding

Samples and stored control values are `f32`. dB coefficients, trigonometric
coefficients, interpolation fractions and crossfade arithmetic are computed
in `f64`, then rounded once to `f32`. Products and destination additions are
separate `f32` operations. Implementations MUST NOT fuse a multiply and an add,
reorder contributions or use a different accumulator precision when checking
bit-identical CPU determinism. FPGA comparisons use the tolerances below.

Define `F(x) = 0` for `abs(x) < 1e-20`, otherwise `F(x) = x`. The reference
flushes gain coefficients, intermediate gain/mute/pan ramp values, samples
written into a delay ring, delay outputs, each `Base` stage's audio output and
meter sample magnitudes. Polarity is only sign reversal. `Send` and `sum_into`
do not flush the destination or each contribution: they preserve the ordered
`f32` multiply/add result. There is no recursive send or summing state.

### Linear ramps

For a time `T` milliseconds, `N = Fs * T / 1000` frames. At the two supported
rates, these lengths are exact integers:

| Ramp | T | N at 48 kHz | N at 96 kHz |
| --- | --- | --- | --- |
| Trim, fader, send gain | 10 ms | 480 | 960 |
| Insert bypass crossfade | 10 ms | 480 | 960 |
| Mute / unmute, strip fade | 5 ms | 240 | 480 |
| Alignment tap crossfade | 5 ms | 240 | 480 |
| Pan / balance position | 20 ms | 960 | 1920 |

For gain, mute and pan, flush the stored target with `F` first. Let `s` be
the current value immediately before that new target `t`, and let `k` count
processed frames after the command, starting at 1:

```text
v[k] = F(clamp(round_f32(s + (t-s) * (k/N)), min(s,t), max(s,t))), 1 <= k < N
v[N] = t, exactly
v[k] = t, k > N
```

The interpolation expression is evaluated in `f64`; `s` and `t` are stored
`f32` values. `v[0] = s`. The next audio sample uses `v[1]`, not `v[0]`.
Retargeting uses the last returned `v` as the new `s`. The ramp is evaluated
from its start, not by repeated step addition. It is monotonic and cannot
overshoot. The flush only changes values far below vector resolution.

### Trim, fader and send gain

For a finite dB control `d`, the target is
`G = F(round_f32(10^(d/20)))`; `G = 0` for `d = -inf`. The direct primitive
clamps `d` to +24 dB before conversion; the Base fader clamps to +10 dB.
The dB conversion is in `f64`. Ramp `G`, not `d`, with the 10 ms rule.
For a single gain stage, `y[n] = F(x[n] * G[n])`.

The 10 ms rule limits an isolated coefficient step to `abs(t-s)/N` apart from
rounding. It suppresses an abrupt control discontinuity; it does not promise
that arbitrary audio, arbitrarily large gain jumps or polarity changes are
inaudible. There is no exponential time constant or hidden attack/release.

### Polarity

`y[n] = x[n]` when normal, and `y[n] = -x[n]` when inverted. Left and right
are independent. Polarity changes are immediate; they can click on nonzero
audio. They are deliberately not represented as a gain ramp or delay. The
engine's strips crossfade a polarity change ([Engine
switches](#engine-switches)); this operation and `Base` do not.

### Alignment delay

The Base millisecond control becomes
`D = floor(clamp(delay_ms,0,Max) * Fs / 1000 + 0.5)` samples, computed in
`f64`, with `Max` the engine's channel alignment maximum for a channel and
680 ms for a bus delay. Thus ties round upward.

The channel maximum belongs to the engine, and the engine states it in its
capabilities (`Capabilities` key 15, in ms; see `spec/protocol.cddl`). The
PC engine and `Base` run 340 ms (`MAX_ALIGNMENT_MS`). An engine that does
not state a maximum runs 10 ms: the Qubit role keeps 10 ms and its memory
size. An engine clamps a larger show value to its own maximum. For every
value up to 10 ms, both maximums give the same samples, so a show made
for 10 ms sounds the same on both. The PC helper `delay_samples(rate, delay_ms, max_ms)`
implements this rule for both the executor and the compiler. It maps NaN to
zero and clamps infinities to the range endpoints. The Base delay setter
ignores nonfinite controls. The direct delay API already receives whole samples.

Each channel side has a zeroed circular buffer of `Dmax+1` samples. At input
frame `n`, write `F(x[n])` into the current ring slot before reading any tap.
The tap `D` is then `x[n-D]`; samples before frame 0 are zero. Increment the
write position once after the output is computed. In a settled state:

```text
y[n] = F(x[n-D])
```

When the requested delay changes while settled, the next frame begins a fade
from old tap `a` to new tap `b`. Both taps read the same ring. For the next
`Nfade` frames, with `k=1..Nfade`:

```text
alpha = k / Nfade
u = x[n-a]
v = x[n-b]
y[n] = F(round_f32(u + (v-u) * alpha)), k < Nfade
y[n] = F(v), k = Nfade
```

The interpolation arithmetic is `f64`. At the final frame, tap `b` becomes the
settled current tap. The weights sum to one; there is no equal-power gain
bump when the two taps contain the same signal.

A request during a fade MUST NOT replace either active tap or restart that
fade. Store only the latest requested delay. Complete the current fade, then
begin another fade on the next frame if the latest request differs from the
completed tap. A request equal to the completed tap starts no further fade.
A request for the old tap differs from the completed tap, so it starts a fade
back on the next frame. There is no allocation or list of queued transitions.
Arbitrarily fast automation can postpone reaching
a final target, but it cannot interrupt a fade. Once requests stop, the last
target is reached within at most two fade lengths.

For tap samples bounded by `abs(x) <= A`, the change caused only by advancing
the fade weight is at most `2*A/Nfade`, plus `f32` rounding. If each tapped
signal also changes by at most `L` per frame, total adjacent output steps are
bounded by `L + 2*A/Nfade`, plus rounding. No small total-step guarantee is
possible for discontinuous input. The constant-tap vector below tests the
control-only bound of `2/Nfade + 2e-7` for `A=1`.

### Stereo mode and width

A stereo channel has a mode and a width. They act on the two sides `l, r`
after trim and polarity. First the mode gives the pair `a, b`:

| Mode | Code | `a` | `b` |
| --- | --- | --- | --- |
| L/R | 0 | `l` | `r` |
| R/L | 1 | `r` | `l` |
| Mono | 2 | `m` | `m`, with `m = round_f32(0.5 * round_f32(l + r))` |
| L/L | 3 | `l` | `l` |
| R/R | 4 | `r` | `r` |
| M/S | 5 | `round_f32(l + r)` | `round_f32(l - r)`: `l` is mid and `r` is side |

Then the width `w` (0 to 1; the model's 0 to 100 % divided by 100) scales
the side signal `(a - b) / 2` and keeps the mid `(a + b) / 2`. With
`n = round_f32((1 + w) / 2)` and `f = round_f32((1 - w) / 2)`, computed in
`f64` from the `f32` value of `w`:

```text
yL = F(round_f32(round_f32(a * n) + round_f32(b * f)))
yR = F(round_f32(round_f32(b * n) + round_f32(a * f)))
```

So `w = 1` keeps `a, b`, and `w = 0` gives both sides the mean `(a + b) / 2`.
In L/R mode with a settled width of 1, the stage does nothing: the samples
pass unchanged, with no flush. A mono channel has no mode or width.

The width ramps in linear value over 20 ms with the common ramp rule. A mode
change crossfades, with the queue rule of the alignment delay: the next frame
begins a fade from the old pair `u` (old mode) to the new pair `v` (new
mode), for `k = 1..Nfade` with `Nfade` the 5 ms crossfade length:

```text
alpha = k / Nfade
p = round_f32(u + (v-u) * alpha), k < Nfade     (each side, f64 arithmetic)
p = v, k = Nfade
```

The width then applies to `p`. A request during a fade is stored and starts
the next fade after the current one ends, as for the alignment delay. For
input bounded by `abs(x) <= A`, a mode change alone moves a sample by at
most `3*A/Nfade` per frame (an M/S side can reach `2*A`), plus `f32`
rounding.

### Mute

The target is `M=0` when muted and `M=1` when unmuted. Ramp `M` in linear
amplitude over 5 ms, with the common ramp rule, and apply `y[n]=F(x[n]*M[n])`.
A mute reaches exact zero on frame `N`; an unmute reaches exact unity on frame
`N`. A mid-ramp toggle starts a full 5 ms ramp from the current gain.

### Mono pan and stereo balance

The direct position `p` is -1 at left, 0 at centre and +1 at right. Ramp `p`
in linear position over 20 ms, then calculate the gains for that frame.
For mono pan:

```text
theta = (p+1) * pi/4
L = cos(theta)
R = sin(theta)
yL = x * L
yR = x * R
```

Compute `theta`, sine and cosine in `f64`, then round gains to `f32`. At the
endpoints use exactly `[1,0]` and `[0,1]`, not a trigonometric residual.
At centre both gains are `round_f32(1/sqrt(2)) = 0.7071067690849304`.
The exact mathematical centre attenuation is -3.010299956639812 dB per side,
commonly called the -3 dB law. `L^2 + R^2 = 1` mathematically.

For stereo balance, there is no crossfeed or centre attenuation:

```text
p < 0: L = 1;   R = 1+p
p >=0: L = 1-p; R = 1
yL = xL * L
yR = xR * R
```

Balance gain arithmetic is `f32`. Only the far side is attenuated. Centre is
exactly `[1,1]`; hard left is `[1,0]`; hard right is `[0,1]`.

### Sends and deterministic summing

For a mono send to stereo, evaluate one common gain `G` and one pan position
per frame. Apply gain before pan and add, in this exact operation order:

```text
s = round_f32(x * G)
destinationL = round_f32(destinationL + round_f32(s * L))
destinationR = round_f32(destinationR + round_f32(s * R))
```

For a stereo send, use balance gains with no crossfeed:

```text
destinationL += round_f32(round_f32(xL * G) * L)
destinationR += round_f32(round_f32(xR * G) * R)
```

Each addition also rounds to `f32`. A mono-to-mono send uses a `GainStage`
with an engine buffer and `sum_into`. The engine's width rules, including
its stereo-to-mono downmix, are in [Engine signal widths](#engine-signal-widths).

`sum_into(source, gain, destination)` processes increasing frame indices and
performs `destination[n] = round_f32(destination[n] + round_f32(source[n]*gain))`.
The gain argument is linear and unsmoothed. The engine MUST serialize each
source contribution to a destination in a stable, compiled source order.
Helpers do not sort sources or synchronize threads. Addition is not
associative; reassociation, parallel reduction and fused multiply/add are
forbidden for bit-identical worker-count determinism.

### Peak meter

For each source side independently, start `P=0` and update
`P=max(P,F(abs(x[n])))` for every observed sample. `read_and_reset` returns
`[left,right]` and clears both peaks to zero. A mono meter's right value is
always zero. A meter made for N channels (1 to 12, a bus format) keeps one
peak per channel the same way and reads them in channel order. The read occurs between blocks on the engine's scheduled owner,
not concurrently with accumulation. There is no decay, window, RMS, dB
conversion, true-peak oversampling or clamp at 1.0. A value of 1.25 is a valid
sample peak. Reset also clears both peaks.

## Latency

| Operation | Fixed algorithmic latency at 48 kHz | At 96 kHz |
| --- | --- | --- |
| Gain, polarity, mute, pan/balance, send, sum, meter | 0 frames | 0 frames |
| `Base::latency` | 0 frames | 0 frames |
| Alignment storage beyond the requested offset | 0 frames | 0 frames |

**The requested alignment offset is separate from fixed FX latency.** Unlike
an FX kind, alignment delay is intentionally variable: its settled signal
offset is `D` frames, up to the channel maximum (16320 frames at 48 kHz and
32640 at 96 kHz on the PC engine; 480 and 960 on the Qubit role). During a crossfade
there are two taps and no single group delay. `Base::latency` reports no fixed
algorithmic latency.

Alignment delay and bus delay are the operator's deliberate offset. The
engine compiler does not compensate them: they are not part of any path's
latency, not part of the declared engine latency, and a change to them does
not recompile the plan. A channel with offset `D` reaches its buses and
outputs `D` frames after the other paths, as the operator asked; a bus with
delay `D` plays and sends `D` frames after its sources arrive. The delay
memory of every bus exists from the plan's start: `680 ms * Fs + 1` samples
per side. The alignment memory of every channel also exists from the plan's
start: `Max * Fs + 1` samples per side (on the PC engine 16321 samples,
65 284 bytes, at 48 kHz and 32641 samples, 130 564 bytes, at 96 kHz). The compiler compensates only fixed FX
latency (`FxKind::latency`, also while an insert is bypassed), so that every
output plays at the declared latency. These operations do not insert block
latency. Ramp duration and crossfade duration are transition times, not
audio latency.

## Stereo behaviour

Trim, mute, fader, position, stereo mode and width are linked: one control
advance per frame is shared by both sides. Polarity and alignment histories are independent.
`Base` applies the same whole-sample delay to both sides and starts their
crossfades on the same frame. Independent `AlignmentDelay` primitives allow
the engine to align separate source paths. Mono pan expands one input to two
outputs; stereo balance never crossfeeds. Sends preserve stereo identity.
Meters are independent per side, with no maximum-of-stereo linkage.

## Engine signal widths

These are the width rules of the PC engine compiler
(`crates/lambda-engine/src/plan`). A Qubit engine MUST follow the same rules.
A channel is mono or stereo. A bus has a format ([Bus formats](#bus-formats)):
mono, stereo, or one of the formats with more than two channels, whose rules
are in that section. This section holds for mono and stereo buses. A stereo
input patch reads two consecutive I/O inputs; an output patch of a strip
with N channels writes N consecutive I/O outputs.

Each strip has these taps:

| Tap | Position | Width |
| --- | --- | --- |
| Pre-insert | Before the inserts: after trim, polarity, stereo mode and width, and alignment of a channel; after the sum, trim and polarity of a bus | Strip width |
| Pre-fader (PFL) | After the inserts (and the delay of a bus) and the strip fade (section Structure changes), before mute | Strip width |
| Post-fader | After mute and fader, before pan | Strip width |
| Panned (AFL) | After mono pan or stereo balance | Always stereo (a bus with more than two channels has no panned tap: [Bus formats](#bus-formats)) |

Each bus has a **pre-fader point**, for every pre-fader send to it: after
the inserts (the default) or before the inserts. A pre-fader send to a bus
with the point before the inserts reads the sending strip's pre-insert tap;
otherwise it reads the pre-fader tap. Each stereo bus has a **follow pan**
switch, for every post-fader send to it: on (the default), the send reads
the panned tap; off, it reads the post-fader tap before pan and the rule of
a pre-fader tap applies (only the send's own pan or balance). A mono bus
keeps follow pan on; it reads the tap before pan anyway. A change of the
send tap or of follow pan dips the send ([Engine
switches](#engine-switches)).

A send reads its tap. A tap before the mute (pre-insert or pre-fader) then passes the
sending strip's mute gain: the same 5 ms ramp value `M[n]` that the strip's
post-fader signal uses on that frame, stereo-linked, `y = F(x*M)`. So the
mute of a strip stops every send of the strip, pre-fader and post-fader,
with the 5 ms mute ramp. While the strip's mute is settled at unity, this
step does nothing (the tap passes unchanged). Then the bus source's
compensation delay (one delay per side), then the send's on/off gate (the
5 ms mute ramp, stereo-linked, `y = F(x*M)`). Then the rule for its
destination width applies:

| Destination | Tap | Source | Rule |
| --- | --- | --- | --- |
| Stereo bus | Pre-fader | Mono | `Send::add_mono`: send gain, then send pan with the mono pan law |
| Stereo bus | Pre-fader | Stereo | `Send::add_stereo`: send gain, then send pan as balance |
| Stereo bus | Post-fader, follow pan on | Mono or stereo | The panned tap, then `Send::add_stereo`: send gain, then send pan as balance. A mono strip's send follows the strip pan |
| Stereo bus | Post-fader, follow pan off | Mono or stereo | The post-fader tap before pan, then the pre-fader rule of its width above |
| Mono bus | Pre-fader or post-fader | Mono | The tap before pan. `s = F(x*G)`, then `sum_into(s, 1, bus)` |
| Mono bus | Pre-fader or post-fader | Stereo | The tap before pan. `m = round_f32(L + R)`, `s = F(m*G)`, then `sum_into(s, 0.5, bus)`: the bus receives `(L + R) / 2` |

`G` is the send gain. Into a mono bus, the send pan has no effect. A bus sums
its sources in the compiled source order: the show order of the sending
strips, channels first, then buses; then the generator and talkback, each
with `sum_into` at unity into every side and with no compensation delay
([generator.md](generator.md)). They are not sends: they have no gain, pan,
tap or on/off of their own in the bus.

The compensation delay of a source aligns the sources of a bus. The
arrival latency of a bus is the largest fixed FX latency up to the
post-fader tap of any of its sources (a send may change its tap without a
recompile). A source's delay is the arrival latency minus the latency of
the tap that it reads. The pre-fader and post-fader taps have the strip's
latency; the pre-insert tap has the strip's input latency (0 for a channel,
the arrival latency of its own sources for a bus). So a pre-insert source
gets a longer delay. A source keeps the delay of both taps; a change of
its send tap starts the delay of the new tap empty, inside the dip of
[Engine switches](#engine-switches).

The mute does not change three readers of the pre-fader tap: PFL on the
cue bus, the strip's pre-fader meter, and a channel direct output (at its
pre-insert, pre-fader or post-fader tap; a post-fader direct output is
after the mute as before). So an operator can listen to and meter a muted
strip, and a direct output (for example to a recorder) does not follow the
mute.

A bus output plays the bus's output signal: the post-fader tap before pan
for a mono bus (its pan has no effect on its output), the panned tap for a
stereo bus. The output compensation delay follows.

A show has two cue buses, Cue A and Cue B, so that two operators (front
of house and monitors) each solo on their own bus. Each has its own
output patch, monitor values, idle source, external input and solo state
per strip; everything below holds for each one alone. An engine computes a
cue bus only while an output plays it.

A cue bus is stereo. While any strip is soloed on it, it is the sum of
the soloed strips, in strip order, with `sum_into` at unity gain:

| Solo | Signal |
| --- | --- |
| PFL | The pre-fader tap. A mono tap feeds both sides at unity |
| AFL of a channel | The panned tap |
| AFL of a bus | The bus output signal. A mono bus feeds both sides at unity, before pan |

With no solo, the cue bus is a copy of its idle source (a bus output
signal, mono to both sides) or silence. Each cue source passes through its
own cue compensation delay first. A solo never changes a bus or a bus
output. A solo that starts, ends or changes between PFL and AFL, and the
change between the idle source and the solos, fade ([Engine
switches](#engine-switches)).

The monitor section acts in this order:

1. **PFL trim**, on each PFL source before its solo gate and its cue
   compensation delay: a stereo-linked `GainStage` (−24 to 0 dB, default
   0 dB, the 10 ms gain ramp), `y = F(x*G[n])`. One ramp serves every PFL
   source: it advances once per frame, also while no strip is soloed. AFL
   sources and the idle source do not pass it. While it is settled at
   unity, the step does nothing.
2. **Mono**, on the summed cue bus: the stereo width of [Stereo mode and
   width](#stereo-mode-and-width) in L/R mode, width 1 when off and 0 when
   on, with its 20 ms width ramp. On, both sides carry
   `F(round_f32(round_f32(L * 0.5) + round_f32(R * 0.5)))`. Off and
   settled, it passes the samples unchanged.
3. **Cue level**: a stereo-linked `GainStage` (−inf to +10 dB).
4. **Dim**: a stereo-linked `GainStage` at the dim level (−40 to 0 dB,
   default −20 dB) while dim acts and 0 dB while not, with the 10 ms gain
   ramp. Dim acts while the Dim switch is on, or while talkback is on with
   its dim option set and the client that talks uses this cue bus
   ([generator.md](generator.md), "Dim on talkback"). A change of the dim
   level while dim acts ramps to the new level. While it is settled at
   unity, the step does nothing.
5. **Output delay**: each side passes an `AlignmentDelay` of 0 to 680 ms
   (the bus delay of [Alignment delay](#alignment-delay): whole samples,
   the 5 ms tap crossfade on a change), after the cue meter. It is the
   operator's offset that aligns headphones or a wedge with the PA at the
   mix position, not compensation. At 0 it passes the samples unchanged.

Between the key listen stage of [Engine switches](#engine-switches) and
mono, the **external input** (two backend inputs, not show channels: a
second console's cue, a comms feed or a reference player) joins the bus,
with no compensation delay:

`bus += F(x * round_f32(G[n] * M[n]))`, where `G` is its level (a
stereo-linked `GainStage`, −inf to +10 dB, the 10 ms gain ramp) and `M`
its on gate (the 5 ms mute ramp). Off and settled at zero, it adds
nothing. An input that the backend does not have plays nothing.

So a show with every monitor value at its default gives the cue bus of
the rules above, bit for bit.

The solo mode is the engine's rule, not a DSP stage. In additive mode
solos add up. In exclusive mode, when a parameter set turns a solo on,
the engine also turns every other solo of that cue bus off in the same
commit, for every sender (a client, MIDI, OSC). A clear request turns
every solo of the sender's cue bus off in one commit.

### Solo in place and input priority

Both are engine rules on the control side; neither is a DSP stage, and
neither is in scenes.

- **Solo in place** (SIP) is a switch of a cue bus that the operator
  arms. While it is armed and a channel is soloed on that bus, every
  other channel that is not solo-safe is muted: the mute folds into the
  channel's acting mute as a mute group does, so it uses the 5 ms mute
  ramp and the channel's own mute value does not change. When the last
  channel solo ends, or SIP is disarmed, the acting mutes return to the
  show's values. A bus solo stays a cue solo, and SIP never mutes a bus.
  A channel can be solo-safe; buses (FX returns among them) are never
  muted. The engine clears the switch in a show that it loads or starts
  with, and turns off the solos of a client that goes while SIP is
  armed on their cue bus.

  One cue bus at a time holds SIP: the main mix has one audience, so one
  operator decides what it hears. While one cue bus has SIP armed, a set
  that arms it on the other is refused (`SoloInPlaceHeld`, naming the
  cue bus that holds it); disarm it there first. Only the solos of the
  holder count: a channel soloed on the other cue bus is muted like any
  other channel, and the other cue bus's solos stay cue solos. So two
  operators can never mute the whole mix between them.
- **Input priority** is a switch of a cue bus: while it is on and a
  channel is soloed on that bus, every bus solo of that bus is held: the
  bus's cue source plays as if its solo were off (it fades out as a solo
  that ends). When the last channel solo ends, the held bus solos fade
  back in. The solo states in the show do not change.


## Engine switches

*Added 25 November 2026.* No parameter change of an engine strip, send or
the cue bus steps the audio. Gains, positions, the stereo mode, delays and
the insert bypass have their own ramps or crossfades above. Each switch
below fades with the 5 ms length `Nfade` of the alignment tap crossfade
(240 frames at 48 kHz, 480 at 96 kHz). A "block start" is the first frame
of an engine block; an engine without blocks uses the next frame.

- **Source side** (A or B) of a channel: the input crossfades from the old
  side to the new side with the arithmetic and the queue rule of the
  alignment tap crossfade ([Alignment delay](#alignment-delay)): `u` is the
  old side's input sample and `v` the new side's. A side with no input
  patch reads silence, so a change to or from it fades out or in. Settled,
  the input passes unchanged.
- **Polarity** of a strip side: the same crossfade from `u` (the sample
  with the old sign) to `v = -u` (the new sign), so the sample passes
  through zero. Settled, it is the sign reversal of [Polarity](#polarity).
- **Send tap and follow pan**: the send dips. A route gate (the 5 ms mute
  ramp, stereo-linked) acts after the compensation delay together with the
  on/off gate, `y = F(x * round_f32(M_on * M_route))`. A change of the tap,
  or of follow pan for a post-fader send, closes the route gate. At the
  first block start with the gate at zero, the send takes the new tap and
  follow pan, its compensation delay is cleared and set to the new tap's
  delay `D`, and the gate stays at zero for `D` frames, then opens. So the
  send falls over 5 ms, waits for its delay to fill, and rises over 5 ms.
  A follow pan change does not touch a pre-fader send.
- **Solo**: each strip's cue source has a solo gate (the 5 ms mute ramp,
  stereo-linked) after the PFL trim and before its cue compensation delay.
  At a block start: a solo that starts clears the delay and opens the gate
  from zero; a solo that ends, or a change between PFL and AFL, closes the
  gate on the old tap. A change between PFL and AFL takes the new tap at
  the first block start with the gate at zero, and opens it. A solo that
  ends is summed until its delay holds only silence.
- **Idle source**: a gate (the 5 ms mute ramp) after its cue compensation
  delay closes while any strip is soloed and opens when none is, so the
  idle source and the solos crossfade. A change of the idle source (to
  another bus, to silence or from it) closes the gate on the old source
  before the change takes effect; the new source's delay starts empty, and
  the gate opens from zero once the delay is full. So the change dips
  over 5 ms out and 5 ms in, with no step.
- **Key listen** (the filtered key of one instance in place of the solos
  and the idle source, on the cue bus of the client that asks): each cue
  bus has its own listen. The sum of its solos and its idle source passes
  a gate that closes while a listen is asked for on that bus; the key
  passes a gate that opens while the listen that runs is the one asked
  for. A listen that ends or moves to another instance closes its gate
  first; the next one runs after that gate is at zero. Both cue buses may
  listen to the same instance: each plays the same key.
- **External input** of a cue bus: its on gate (the 5 ms mute ramp)
  above.
- **Solo in place**: the mutes fade with the 5 ms mute ramp of
  [Mute](#mute).


## Bus formats

*Added 14 November 2026 (faults and console features plan, package E1).*
A bus has a format. A channel stays mono or stereo, and an FX kernel stays
mono or stereo. A bus of any format is one object: one ID, one trim,
polarity, delay, mute and fader, one place in scenes, layers, DCA groups and
the output patch.

| Format | Code | Channels, in order |
| --- | --- | --- |
| Mono | 1 | M |
| Stereo | 2 | L R |
| LCR | 3 | L R C |
| 5.1 | 6 | L R C LFE Ls Rs |
| 7.1 | 8 | L R C LFE Lss Rss Lrs Rrs |
| 5.1.4 | 10 | L R C LFE Ls Rs Ltf Rtf Ltr Rtr |
| 7.1.4 | 12 | L R C LFE Lss Rss Lrs Rrs Ltf Rtf Ltr Rtr |

The code is the channel count. The order is fixed: an output patch of a bus
writes its channels in this order to consecutive I/O outputs. A
**surround bus** is a bus with more than two channels (LCR included).

### Loudspeaker directions

The panner places each channel (except LFE) at a nominal direction.
Azimuth `a` is in degrees, −180 to +180, 0 at the front, positive to the
**right** (the ITU tables count positive to the left; the signs below are
turned). Elevation is in degrees above the ear layer. Source: ITU-R
BS.2051-3 (05/2022) Table 1 and the tables of Sound Systems B (0+5+0),
I (0+7+0), D (4+5+0) and J (4+7+0), nominal values; ITU-R BS.775 for the
5.1 surrounds (110°, inside its 100° to 120° range). Checked against the
BS.2051-2 and -3 PDFs on 14 November 2026 for the upper layer of System J
(U±045 and U±135 at 30° elevation); the other values are the same
recommendation's nominal values from memory.

| Channel | Azimuth | Elevation | Side | Formats |
| --- | --- | --- | --- | --- |
| L, R | −30, +30 | 0 | left, right | all but mono |
| C | 0 | 0 | centre | LCR and up |
| LFE | none | none | LFE | 5.1 and up |
| Ls, Rs | −110, +110 | 0 | left, right | 5.1, 5.1.4 |
| Lss, Rss | −90, +90 | 0 | left, right | 7.1, 7.1.4 |
| Lrs, Rrs | −135, +135 | 0 | left, right | 7.1, 7.1.4 |
| Ltf, Rtf | −30, +30 (5.1.4); −45, +45 (7.1.4) | 30 | left, right | 5.1.4, 7.1.4 |
| Ltr, Rtr | −110, +110 (5.1.4); −135, +135 (7.1.4) | 30 | left, right | 5.1.4, 7.1.4 |

The **ear layer** holds the channels at elevation 0, the **height layer**
those at 30. LCR's ear layer is L, C, R and is not a ring: L and R are its
ends. Every other ear layer and every height layer is a ring: its last
loudspeaker is next to its first across the back.

### Position

A channel has a position, and a send to a surround bus has its own:

| Value | Range | Default | Meaning |
| --- | --- | --- | --- |
| Azimuth `a` | −180 to +180° | 0 | The direction of a mono source; of the centre of a stereo source |
| Elevation `e` | 0 to 90° | 0 | 0 the ear layer; 30 and above the height layer. Ignored by a format with no height layer |
| Divergence `d` | 0 to 100 % | 0 | How much of the source spreads to the directions 30° to each side |
| Centre share `c` | 0 to 100 % | 100 | 100: a source between L and R uses C as a loudspeaker; 0: C is not used, and a centred source is a phantom centre on L and R |
| Spread `w` | 0 to 90° | 30 | A stereo source only: its left side is at `a − w`, its right side at `a + w` |

The engine divides `d` and `c` by 100. Each value ramps in linear value
over 20 ms with the common ramp rule (the pan ramp). An azimuth ramp is
linear in degrees and does not wrap: a ramp from +170 to −170 passes the
front. While every value of a source is settled, its gains do not change.

**Moving positions.** On every format but LCR the panner computes its
gains once per segment of 16 frames (`PAN_SEGMENT_FRAMES`): at the start
of a segment the values advance 16 frames (fewer where every ramp ends
sooner, which ends the segment there), and the gains `g1` of those values
are computed. Over the `n` frames of the segment each gain moves linearly
from its value before, `g0`: frame `i` (1 to `n`) uses
`round_f32(g0 + (g1 − g0) * i / n)`, computed in `f64`, and the last frame
exactly `g1`. So a settled position has the exact gains of
[Panner gains](#panner-gains); during a move the power sum may stay below 1
by the bend of the gain curves over one segment. A segment carries over
block boundaries. LCR computes its gains on every frame, so it matches a
stereo bus also while its pan ramps. A width change of the source takes
the gains of the current values at once. A panner whose gains are not in
use (a send's own position under follow pan, the channel's copy without
it) advances its values only.

**Which control.** On a mono or stereo bus nothing of this section acts;
the pan or balance rules above hold. On an LCR bus the control is the pan
or balance position `p` (the send's or, with follow pan, the channel's)
and the centre share `c`; azimuth, elevation, divergence and spread are not
used. With follow pan the send's own pan still acts, as balance on L and R
after the send gain, as on a stereo bus (see the LCR row of the table
below). On every other surround bus the control is the position; the pan is
not used. **Follow pan.** A post-fader send to a surround bus with follow
pan on uses the sending channel's pan and position; with follow pan off,
and for every pre-fader send, it uses its own. A bus that sends to a
surround bus has no position: its send always uses its own.

### Panner gains

The panner gives one gain `g_k` per channel `k` of the bus, LFE excluded
(its gain is 0). All arithmetic is `f64`; each gain is rounded once to
`f32`. A gain vector of one direction on one layer:

**Pair gains.** Let the layer's loudspeakers (with C or without it, see
below) be sorted by azimuth, `a_0 < a_1 < … < a_(K−1)`. On a ring, bring `a`
into `[a_0, a_0 + 360)` by adding or subtracting 360, and let the pair after
`a_(K−1)` be `(a_(K−1), a_0 + 360)`. Find the pair `(a_i, a_j)` with
`a_i <= a < a_j`. Then

```text
t   = (a - a_i) / (a_j - a_i)        0 <= t < 1
g_i = cos(t * pi/2)
g_j = sin(t * pi/2)
```

and every other gain of the layer is 0. At `t = 0` the gains are exactly
`g_i = 1, g_j = 0`. `G(a)` is this vector; `P(a)` is its squares.

**Centre share.** On the ear layer of a format with C: `G_C(a)` is `G(a)`
with C in the layer, `G_N(a)` without C. The layer power is

```text
P_c(a) = c * P_C(a) + (1 - c) * P_N(a)
```

On the height layer, and with no C, `P_c(a) = P(a)`.

**Divergence.**

```text
P_d(a) = (1 - 2d/3) * P_c(a) + (d/3) * P_c(a - 30) + (d/3) * P_c(a + 30)
```

At `d = 1` a source at C on 5.1 plays with equal power from L, C and R.

**Elevation.** For a format with a height layer, `h = min(e / 30, 1)`,
`u = cos(h * pi/2)`, `v = sin(h * pi/2)` (exactly 1 and 0 at `h = 0`, 0 and 1
at `h = 1`), and

```text
P = u^2 * P_d,ear(a) + v^2 * P_d,height(a)
```

Without a height layer, `P = P_d,ear(a)`.

**Gains.** `g_k = sqrt(P_k)`. **Exact terms:** where every weight in the
sums above is 0 or 1 (for example `d = 0`, `c` 0 or 1, `h` 0 or 1), `g` is
the one term's gain vector `G`, not the square root of its squares. So a
source exactly at a loudspeaker's azimuth, with `d = 0` and `h` 0 or 1,
plays from that loudspeaker alone with gain exactly 1.

**LCR.** The ear layer is L, C, R with the pan position `p` (−1 to +1):
`G_N` is the mono pan law of [Mono pan and stereo
balance](#mono-pan-and-stereo-balance) on L and R, bit for bit (C 0), and
`G_C` is the pair law on the line L, C, R with `t = p + 1` between L and C
for `p < 0` and `t = p` between C and R for `p >= 0` (at `p = +1`, exactly
R alone). Then the centre
share as above. At `c = 0` an LCR bus's L and R get exactly the gains of a
stereo bus; at `c = 1` and `p = 0` C alone plays, gain exactly 1.

**Power.** Each term is a unit power vector and the weights of each sum add
to 1, so `sum_k g_k^2 = 1` for every position, up to rounding: within
`1e-6` of 1 after the rounding of each gain to `f32`.

### Sends to a surround bus

A send reads its tap, passes the strip's mute (taps before the mute), its
compensation delay and its on/off gate as above. Then, with the send gain
`G` and the destination channels `y_k`:

| Source | Rule |
| --- | --- |
| Mono, into LCR or a surround format | `s = round_f32(x * G)`; for each channel `k` but LFE, `y_k = round_f32(y_k + round_f32(s * g_k))` with the panner gains of the source |
| Mono or stereo, post-fader with follow pan, into LCR | The order of a stereo bus: for each side and each channel `k`, `q = round_f32(F(x * g_k) * G)` with the channel's panner gains, then `y_k = round_f32(y_k + round_f32(q * b_k))` on L and R with `b` the send pan as balance, and `y_C = round_f32(y_C + q)` on C. At `c = 0`, L and R are bit-identical to the same send into a stereo bus |
| Stereo, into LCR | The stereo rule into a stereo bus on L and R (send gain, then the position `p` as balance); C gets nothing |
| Stereo, into another surround format | Each side as a mono source: the left at azimuth `a − w`, the right at `a + w`, with the same `e`, `d` and `c`; the left side's contributions first |
| Surround bus, into a bus of the same format | Channel for channel, LFE included: `s_k = F(x_k * G)`, then `sum_into(s_k, 1, y_k)`. No pan |
| Surround bus, into a stereo bus | The [fold](#fold-to-stereo), then the stereo rule (send gain, send pan as balance) |
| Surround bus, into a mono bus | The fold, then the stereo-to-mono rule: the bus receives `(Lo + Ro) / 2` |
| Surround bus, into a surround bus of another format | Not valid: validation refuses the show |
| Mono or stereo bus, into a surround bus | As a channel of its width, with the send's own position |

**LFE.** A send to a format with LFE has an LFE level (dB, −inf to +10,
default −inf: off) with the 10 ms gain ramp, `L[n]`. The main channels of a
source reach LFE only through it:

```text
m = x                                  (mono source)
m = round_f32(0.5 * round_f32(xL + xR))  (stereo source)
s = round_f32(m * G)
y_LFE = round_f32(y_LFE + round_f32(s * L[n]))
```

The LFE contribution comes after the source's main channels. While `L` is
settled at 0 (off), it adds nothing. A same-format send carries LFE channel
for channel and has no LFE level.

### Fold to stereo

A surround bus plays as stereo where a stereo signal is needed: PFL and
AFL of the bus and its idle-source path on the cue bus, the analyser, the
metered taps ([meters.md](meters.md)), a side-chain key from the bus, and a
send from the bus to a stereo or mono bus. The fold is ITU-R BS.775's
downmix with every surround and height channel at the same gain:

```text
k  = round_f32(1/sqrt(2)) = 0.7071067690849304
Lo = L, then for each further channel x of the bus in channel order:
     C:          Lo = round_f32(Lo + round_f32(k * x))
     left side:  Lo = round_f32(Lo + round_f32(k * x))
Ro likewise with R and the right side
```

LFE is dropped. There is no normalising gain and no flush. A mono fold is
the stereo-to-mono rule applied to `Lo, Ro`. LCR folds to
`Lo = L + k·C, Ro = R + k·C`.

### The bus stages of a surround bus

The bus order holds with N channels. Trim, the strip fade, mute and fader
are linked: one gain per frame on every channel. **Polarity** is one switch
for the whole bus (the left switch); a surround bus has no right switch.
The delay runs per channel with a common setting. A surround bus has no
pan stage: its pan has no effect, and its output signal (outputs, AFL,
the idle source) is the post-fader tap, as for a mono bus.

**Inserts.** A native FX instance on a surround bus has the stereo width
in the model. The engine runs it on **channel groups**: each left and right
pair (L R, Ls Rs, Lss Rss, Lrs Rrs, Ltf Rtf, Ltr Rtr) as a stereo kernel, C
and LFE each as a mono kernel, every kernel with the same parameters and
bypass. The groups are consecutive channels in the format's order. Each
group has its own dry path and bypass crossfade, with one wet share `g[n]`
for every group. The latency is the kind's; the plan compensates it once.
A kind that takes a key ([dynamics.md](dynamics.md), "Linked groups") keys
every group from the same signal, so the groups act as one processor.
A plug-in on a surround bus is a placeholder: its settings stay, the audio
passes, it does not run (the worker ABI has two channels).

**Meters.** Each meter of a surround bus has one peak per channel, in the
format's order (at most 12).

**Capabilities.** An engine states the formats that it runs. An engine that
states none runs mono and stereo, as the Qubit role. A show with a bus in
a format that the engine does not run is not admitted; it is never folded
silently.


## DCA groups and mute groups

A DCA group has a fader `d` (dB, −inf to +10, default 0) and a mute. A
mute group has one switch. Each holds a set of member strips (channels and
buses); a strip may be in several groups. A group has no audio path, no
meter and no state in a plan: it changes the fader and mute targets of
its members.

The fader target of a strip `s` with its own fader `d_s` and DCA faders
`d_1 … d_k` (its DCA groups in show order) is

```text
d = round_f32(d_s + d_1 + ... + d_k)        (the sum in f64, in that order)
```

and the fader stage runs on `d` with the rule of [Trim, fader and send
gain](#trim-fader-and-send-gain): `G = F(round_f32(10^(d/20)))`, clamped
to +24 dB, and the 10 ms gain ramp. A dB sum is the product of the linear
gains, rounded once. With no DCA, `d = d_s` exactly. With one DCA, the
strip gives the samples of a strip whose own fader holds
`round_f32(d_s + d_1)`, bit for bit. A −inf term makes `d` −inf (off).

The mute target of a strip is on when its own mute is on, or any of its
DCA groups is muted, or any mute group that holds it is on. The mute
stage runs on it with the 5 ms mute ramp. So a group mute stops every send
of the member, pre-fader and post-fader, as the strip's own mute does
([Engine signal widths](#engine-signal-widths)), and PFL, the pre-fader
meter and direct outputs before the mute still play.

A DCA fader acts where the strip's fader acts: post-fader sends, AFL and
post-fader direct outputs follow it; pre-fader sends, PFL and pre-fader
or pre-insert direct outputs do not.

A change of a group value, or of membership, is a change of these targets,
with the ramps of the fader and mute stages; it needs no new plan. A ramp
of a DCA fader (a set with a ramp, or a scene recall) steps `d_1` on the
control side, as a ramp of a strip fader steps `d_s`.

## Engine meters

These are the meter points of the PC engine. A Qubit engine that has a meter
MUST measure it at the same point. Every meter is a `PeakMeter` per side
(section Peak meter). The engine keeps the largest peak of the blocks between
two reads, and a meter frame gives it in dBFS, `20 log10(P)`; a zero peak is
`-inf`.

| Meter | Point | Width |
| --- | --- | --- |
| Strip input | Channel: after source selection, before trim. Bus: the summed sources, before the inserts | Strip width |
| Strip pre-fader | After the inserts, before mute: the pre-fader tap | Strip width |
| Strip post-fader | After mute and fader: before pan on a mono strip, after balance on a stereo strip | Strip width |
| Insert input and output | Before and after one insert. A bypassed insert's output is its delayed dry signal once the bypass crossfade ends. A plug-in insert reads the input and output of its rack | Strip width |
| Cue | The cue bus, after mono, the cue level and dim | Stereo |
| (Any of the above on a surround bus) | As above | One per channel of the format |
| Output | Each I/O output channel, as the engine writes it (after the output patch) | One per channel |

The engine computes the cue bus only while an output plays it; otherwise the
cue meter reads silence. An output channel that no patch entry writes reads
silence.

The analyser reads the strip taps and the cue bus at the same points. A
tap of a surround bus is its fold to stereo ([Fold to
stereo](#fold-to-stereo)). It analyses a stereo tap as the mean of its sides, `round_f32(0.5 * round_f32(L
+ R))` per frame. `docs/architecture.md` section 5.2 and `spec/protocol.cddl`
(`spectrum`) give its bands.

## Reset and warm-up

Construction selects the default parameters, settles every ramp, zeroes all
alignment histories and meter peaks, and selects tap zero. A gain primitive's
constructor instead settles at its requested initial dB value. There is no
startup fade. Default in-place `Base` audio passes through bit-identically for
samples at or above the flush floor; default mono-to-stereo output has the
centre pan attenuation.

Reset preserves every requested parameter and polarity. A stereo image
jumps to the requested mode and width. It jumps gain, mute
and position ramps to their targets. Delay reset zeroes the ring, chooses the
latest requested tap immediately, cancels any fade and resets the write index.
Meter reset clears peaks. No memory is reallocated. A reset with delay `D`
requires `D` frames to replace the initial zero history. A settled zero-delay
strip is valid on the first frame. A configured muted strip is silent on the
first frame after reset. Reset can create an audible discontinuity and is not
a substitute for a real-time parameter transition.

Processing MUST be independent of block splits, including 1-frame blocks and
crossfades spanning block boundaries. A ramp state is advanced only by samples,
never by a call count. Controls issued at the same sample indices produce the
same result for every block partition.

## Vector tolerances

Run all vectors at both rates. Run Base vectors at both widths unless a vector
explicitly needs mono expansion. Reference input is finite. Normal vectors use
`abs(x)<=1`; meter and summing tests may explicitly exceed this range. Sample
alignment, final ramp frame, queue timing, endpoint zeros, and reset zeros MUST
match exactly. Do not shift vectors to hide a latency difference.

| Check | Stimulus and control points | Required result and tolerance |
| --- | --- | --- |
| Gain endpoints and curve | Constant 1; gain targets +24, -6, -inf, 0 dB, starting from the preceding settled target | Within `2e-6 * max(1,abs(reference))` per sample; monotonic, no overshoot; target reached on frame 480/960, not one frame earlier; off exactly zero |
| Gain retarget | Unity to off; after half the ramp retarget to unity; repeat that target each frame | Full new 480/960-frame ramp from the current value; repeated target does not delay completion; same sample tolerance |
| Pan law | Positions -1, -0.5, 0, +0.5, +1 | Endpoint gains exactly [1,0] / [0,1]; centre within 2e-7 of 1/sqrt(2); power sum within 5e-7 of 1 |
| Balance | Positions -1, -0.5, 0, +0.5, +1 | Near side and centre exactly unity; far-side gain within 2e-7 of the stated linear law |
| Position ramp | Constant mono or stereo input; centre to both endpoints, retarget halfway | Position reaches target on frame 960/1920; rendered gains within 2e-6 per sample; no crossfeed in stereo |
| Integer delay | Reset at delays 0, 1, 23, maximum; unit impulse followed by zeros | Exactly one unit sample at index D, zero elsewhere, including after ring wrap |
| Bus delay | The 680 ms ring; reset at delays 0, 1, 23 and its maximum; unit impulse, then -0.5 one ring length later | Exactly one unit sample at index D and -0.5 one ring length after it, zero elsewhere |
| Delay quantization | Millisecond targets corresponding to D+0.49 and D+0.51 samples, away from range edges | Reset impulse lands at D and D+1, respectively |
| Delay crossfade and queue | Fill ring with -1; output one +1 at tap zero; request maximum delay, continue +1 for the fade; request zero halfway through | Constant active taps during first fade; each adjacent step <= 2/Nfade + 2e-7; first fade ends on -1 exactly at frame 240/480; next fade starts on the following frame; vector residual <=2e-6 |
| Mute | Constant 1; mute then unmute, including a halfway retarget | Linear ramp within 2e-7; exact silence/unity at frame 240/480; linked sides |
| Polarity | Different signed left/right samples; invert either side independently | Exact sign reversal only on the selected side, no latency |
| Stereo mode | Constant left 0.5 and right -0.25 after reset in each mode, width 1 | Within 2e-7 of the mode table; no latency |
| Stereo width | The same input, L/R mode, widths 0, 0.5 and 1 after reset; then a width change from 1 to 0 | Within 2e-6 of the width rule; width 0 gives both sides the mean; the change reaches its target on frame 960/1920 |
| Stereo mode change | The same input; a change from L/R to R/L, and a second request (mono) halfway through the fade | Within 2e-6; the first fade ends exactly at frame 240/480; the queued fade starts on the next frame |
| Send | Nonzero destination; mono and stereo source; gain -6 dB; centre and hard positions after reset | Addition, not overwrite; stated gain-before-pan order; residual <=2e-6 per sample; unaffected side unchanged at hard pan |
| Ordered sum | Sources [2^24, 1, -2^24] in that order, then [2^24, -2^24, 1], unit gain | CPU results exactly 0 then 1; FPGA arithmetic may differ but each vector MUST use one declared fixed source order and meet its separately declared fixed-point precision budget |
| Meter | Left peaks -0.75 then 0.5; right 0.2 then -0.9; mono -1.25; read twice and reset | Peak magnitude within 2e-7; second read and reset read exactly [0,0]; mono right exactly zero |
| Flush | Values of +/-1e-25 in gain output, delay storage and meter input | Exactly zero; no stored subnormal state |
| Panner gains | Every surround format; the named points of [Panner gains](#panner-gains) (each loudspeaker's azimuth, between pairs, the back of the ring, centre share 0, 50, 100, divergence 0, 50, 100, elevation 0, 15, 30, 60); LCR at `p` −1, −0.5, 0, +0.5, +1. In `panner.cbor` | Gains within `2e-7` of the stored values; exact 0 and 1 where the exact-terms rule applies; LCR at `c = 0` bit-identical to the pan law; power sum within `1e-6` of 1 |
| Fold | Each surround format; one frame per channel with distinct values. In `panner.cbor` | Within `2e-7` of the stored `Lo, Ro`; LFE has no effect |
| Block determinism | Mixed trim, polarity, delay, fader and pan automation at fixed sample indices; compare up to 1024-frame blocks with repeated [1,31,480,512] and 1-frame blocks; cut each partition at the control indices | PC output and meter peaks bit-identical; FPGA output independent of block splits within its precision tolerance |

The `2^24` summing vector documents CPU rounding, not a requirement that the
FPGA use `f32` accumulators. Ordinary bounded FPGA summing vectors MUST declare
a finite fan-in and an error budget derived from that fan-in and accumulator
precision; this helper cannot set a graph-wide precision budget. There is no
allocation-checking allocator in this module because the workspace forbids
unsafe code. The engine's allocation-checking tests cover these operations.

## Insert bypass

An insert runs its kernel and its latency-matched dry path on every block,
bypassed or not. Bypass does not freeze or reset either history or any
parameter smoother, and a bypassed insert keeps its latency.

The output is a crossfade with the wet share `g`:

```text
y[n] = F(w[n] * g[n] + d[n] * (1 - g[n]))
```

`w` is the kernel's output, `d` the dry path (the input delayed by the
kernel's latency) and `F` the flush. `g` is a linear ramp with the common
ramp rule (section Linear ramps) over 10 ms: target 1 while the insert is
not bypassed, 0 while it is. One `g[n]` acts on both sides of a frame. While
`g` is settled at 1 the output is `w`, and at 0 it is `d`, bit for bit: a
steady insert plays as a hard select did. A toggle during a ramp starts a
full 10 ms ramp from the current `g`. Each sample is evaluated in `f32`.

A plug-in rack applies the same rule to its whole output, with `d` the
rack's dry signal delayed to the declared latency: `g` goes to 0 while every
plug-in of the rack is bypassed. The bypass of a single plug-in is the
plug-in's own: the worker receives it as an event.

Before 13 November 2026 the PC engine selected `d` at once (decision 1 of
the faults and console features plan). Only the 10 ms after a toggle
differ.

## Structure changes

A structure change (an FX enabled, disabled, added, removed or moved; a
strip added or removed; a width change; a send, an output patch entry or
a side-chain key added, removed or changed; a pre-fader point) makes a
new plan (a change of a bus's format is a width change). The PC engine
makes it click-free with the rules below; a Qubit
engine SHOULD follow them.

- **Inserts with no latency.** A new instance of a kind with no latency
  starts at `g = 0` and crosses to wet with the bypass rule. One that goes
  crosses to dry first (`g` to 0 over 10 ms, whatever its bypass), so a
  reverb tail fades and is not cut; then the new plan takes effect.
- **The strip fade.** Each strip has one more ramp, with the mute rule
  (5 ms, linear, `y = F(x*M)`, stereo-linked), after the inserts and the
  delay of a bus, before the pre-fader tap. So every send, direct output,
  key and solo after the inserts follows it. It also acts on the
  pre-insert tap when the change reaches that tap (a new strip, a width
  change, or a delay that reads that tap and starts empty). Every other
  change of a strip's path uses it: an FX with latency or a plug-in comes
  or goes, an FX moves, the strip is removed or changes width, or a delay
  that reads the strip (a bus source, an output, a cue source) changes its
  memory size and starts empty, a send changes between the pre-insert tap
  and the tap after the inserts (then the fade acts on the pre-insert tap
  too), or the side-chain key of an instance of the strip changes. The
  old plan fades the strip to 0. The new plan takes effect when every
  delay after the fade that it drops holds only silence. The new path stays at 0 until its new delays (its insert
  latency, a new alignment or bus delay) are full, then fades to 1.
- **New and removed paths.** A new bus source and a new output patch
  entry apply one more 5 ms ramp from 0 to 1 (the mute rule) at the input
  of their delay, so the delay fills with silence first. A bus source that
  the new plan leaves out closes its on/off gate (the 5 ms mute ramp after
  its delay) before the new plan takes effect. An output entry that the
  new plan leaves out ramps to 0 at the input of its delay, and the new
  plan takes effect when that delay holds only silence.
- **Keys.** A new key delay starts empty. Until it holds only key, the
  instance's detector reads the instance's own input, as with no key.

While these ramps are settled at unity they pass samples unchanged, so a
show with no structure change renders as before, bit for bit.
