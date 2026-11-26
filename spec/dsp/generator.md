# Signal generator and talkback

Status: **reference contract**, 10 November 2026. Implementation:
`crates/lambda-dsp/src/generator.rs` (the generator) and the engine
compiler `crates/lambda-engine/src/plan` (where both enter a bus). Neither
has an FX wire code. Vectors: `spec/vectors/generator.cbor` (kind code 256).

## Purpose

The generator makes one mono test signal for line checks: a sine, white
noise or pink noise, at a level, with an on switch. Talkback takes one
backend input (a microphone) to chosen buses. Both are sources of
destination buses: they pass through each bus's processing, fader and mute
to wherever the bus goes ([Where they enter](#where-they-enter)).

A test tone at full level can damage loudspeakers and hearing. So the
generator is off at creation and at every engine start, its default level
is −20 dBFS, and no kind reaches full scale at its top level.

## Parameters

This table is exactly `Generator::PARAMS`. The engine uses the IDs; the
show model holds the same values (`spec/protocol.cddl`, `generator`).

| ID | key | name | unit | min | max | default | taper | kind | smoothing |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `kind` | Kind | none | 0 | 2 | 0 | linear | choice: Sine, White noise, Pink noise | through off, see [Kind](#kind) |
| 2 | `freq_hz` | Frequency | Hz | 20 | 20000 | 1000 | log | continuous | none: the next frame, phase continuous |
| 3 | `level_db` | Level | dB | -60 | -18 | -20 | linear | continuous | 10 ms, linear gain |
| 4 | `on` | On | none | 0 | 1 | 0 | linear | toggle | 5 ms, linear gain (the mute ramp) |

The level is in dBFS: the peak of the sine, the RMS of the noise. The
frequency acts on the sine only. Setters clamp to the ranges and ignore
NaN. A kind value that is not 0, 1 or 2 does nothing; an on value at or
above 0.5 is on.

Talkback has two parameters in the engine; it is not a kernel:

| Value | Range | Default | Smoothing |
| --- | --- | --- | --- |
| Level | −inf to +10 dB | 0 dB | 10 ms, linear gain (`GainStage`) |
| On | off or on | off | 5 ms, linear gain (`Mute`) |

## Signal flow

Generator, once per frame:

1. If a kind change waits and the on ramp is settled at zero, the kind
   changes, and the on ramp's target becomes the on switch.
2. The level gain `G[n]` and the on gain `M[n]` advance one frame.
3. The kind's unit sample `u` (sine, white or pink, below), and the advance
   of that kind's state.
4. `y = F(round_f32(round_f32(u * G[n]) * M[n]))`.

`F` is the flush of `spec/dsp/base.md`. The level ramp is `GainStage` and
the on ramp is `Mute`, with the common ramp rule of `base.md`.

Talkback, once per frame: the input sample `x`, then
`y = F(round_f32(F(round_f32(x * G[n])) * M[n]))`: the level stage, then the
on stage.

## Equations

### Sine

The phase `p` is an unsigned 64-bit integer; one turn is `2^64`. The step
of a frequency `f` at rate `Fs` is

```text
s = round(f * 2^64 / Fs)        (f64, round half away from zero, to u64)
```

For each frame, `u = round_f32(sin(2*pi * f64(p) / 2^64))`, with `f64(p)`
the round-to-nearest conversion and the sine in `f64`; then
`p = (p + s) mod 2^64`. The phase starts at 0. A frequency change sets `s`
for the next frame and keeps `p`, so the waveform has no jump: no step
between frames is larger than `A * 2*pi * f_max / Fs` (plus rounding), with
`A` the level gain and `f_max` the higher of the two frequencies.

The played frequency is exactly `s * Fs / 2^64`: its error is below
`Fs / 2^65` (1.3e-15 Hz at 48 kHz), and the integer phase does not drift:
after any run the phase is exactly `n * s mod 2^64`.

### White noise

The noise source is Marsaglia's 32-bit xorshift with shifts 13, 17 and 5,
seeded with `0x6C616D62` at creation:

```text
x = x XOR (x << 13);  x = x XOR (x >> 17);  x = x XOR (x << 5)    (u32)
w = round_f32(i32(x)) * 2^-31
```

`i32(x)` reads the 32 bits as a two's complement number. So `w` lies in
`[-1, 1]` (`-2^31` gives −1, and `2^31 - 1` rounds to 1), uniform, with RMS
`1/sqrt(3)`. The period is `2^32 - 1` samples: 24.9 hours at 48 kHz, 12.4
hours at 96 kHz. The white kind's unit sample is
`u = round_f32(w * 1.7320508)`, `round_f32(sqrt(3))`: unit RMS.

### Pink noise

Pink noise is the white noise `w` through Paul Kellet's refined pink filter:
six one-pole sections, a direct term and a term one frame late. All
arithmetic is `f32`, each product and sum rounded, in this order:

```text
b_i = F(round_f32(round_f32(a_i * b_i) + round_f32(c_i * w))),  i = 0..5
q   = b_0 + b_1 + b_2 + b_3 + b_4 + b_5        (left to right, from 0)
q   = round_f32(q + d)                          d: the late term
q   = round_f32(q + round_f32(0.5362 * w))
d   = round_f32(0.115926 * w)                   for the next frame
u   = round_f32(q * 0.5674153)
```

| i | `a_i` (pole) | `c_i` (input) |
| --- | --- | --- |
| 0 | 0.99886 | 0.0555179 |
| 1 | 0.99332 | 0.0750759 |
| 2 | 0.96900 | 0.1538520 |
| 3 | 0.86650 | 0.3104856 |
| 4 | 0.55000 | 0.5329522 |
| 5 | −0.7616 | −0.0168980 |

The coefficients are the same at both rates. The states and `d` start at
zero. `0.5674153` is `round_f32(sqrt(3) / L2)`, with `L2 = 3.0525275` the
energy norm `sqrt(sum h[n]^2)` of the filter's impulse response, so `u` has
unit RMS. The magnitude response is −3 dB per octave within ±0.25 dB from
20 Hz to 20 kHz at 48 and 96 kHz, relative to 1 kHz (computed from the
filter: within ±0.06 dB at the points of the vector tolerances).

The white and the pink kind both advance the noise source and the pink
filter on each frame they play. So the pink filter always sees the
unbroken white sequence from the seed, and the peak bound below holds
after any change of kind.

### Kind

A kind change while the generator is not silent goes through off: the on
ramp falls to zero (5 ms), on the next frame the kind changes, and the ramp
rises again (5 ms) if the generator is on. Only the playing kind advances
its state: the sine keeps its phase while noise plays, and the noise keeps
its state while the sine plays. A request for the playing kind during the
fall cancels the change: the ramp rises again. While the generator is
silent, a kind change acts at once.

### On and silence

On starts the 5 ms mute ramp up, off the ramp down: off reaches exact zero
on frame 240 (480 at 96 kHz). The generator is **silent** while the on ramp
is settled at zero and no kind change waits. A silent generator writes
nothing and advances nothing: no phase, noise, filter or ramp state. So off
costs one check per block.

### Level and peak bound

The level `L` (−60 to −18 dBFS) gives the gain `G = round_f32(10^(L/20))`
with the 10 ms ramp of `base.md`. No output sample reaches full scale, for
any kind, at any level in range, during any ramp (a ramp never passes its
target):

| Kind | Level means | Peak / level | Largest peak at −18 dBFS |
| --- | --- | --- | --- |
| Sine | peak | 1 | 0.126 (−18.0 dBFS) |
| White | RMS | `sqrt(3)` = 1.732 (crest 4.8 dB) | 0.218 (−13.2 dBFS) |
| Pink | RMS | at most 5.66 (crest 15.1 dB) | 0.712 (−2.9 dBFS) |

The pink bound is measured, not derived: over the first `2^33` samples
from the seed (two full periods of the noise source; the filter is
settled after the first) the largest `|u|` is 5.6536. The sequence then
repeats, so the bound holds for every sample. The bound of the filter for
any input (the sum of `|h[n]|`, 39.2 times the RMS) is far larger; it is
not reached by this sequence.

## Where they enter

The generator and talkback are sources of the buses that the show names as
their destinations (`generator.buses`, `talkback.buses`). In each
destination bus they add to the sum of the bus's sources (the bus order,
step 1, of `base.md`), after the strip sources, generator then talkback:

```text
bus[side][n] = round_f32(bus[side][n] + round_f32(y[n] * 1))    (sum_into, gain 1)
```

for every side: into a stereo bus both sides get the signal at unity, into
a mono bus the one side. Then the bus's trim, polarity, inserts, delay,
mute, fader and pan act on it as on any source, and the bus's sends,
outputs and its cue paths carry it. So a generator into a bus with an EQ
reaches the bus's outputs through that EQ.

Neither has latency, and neither enters through a compensation delay:
they have no relation in time to programme audio, so they need no
alignment with it. A bus's arrival latency does not include them.

Talkback reads its input channel from the backend input block of the
current block, as a channel reads its patch: an input that the backend
does not have reads silence. It is not a show channel: it has no strip, no
inserts and no meter.

While talkback is off and its on ramp is settled at zero, it adds nothing
to any bus. A destination bus sums each source only in the blocks where
that source is not silent.

## Dim on talkback

While talkback is on and its dim option is set (the default), the cue bus
of the client that talks (Cue A or Cue B; Cue A for the host's own MIDI
and OSC) is dimmed by its dim level, exactly as the Dim switch does (`base.md`,

"Engine signal widths", monitor step 4): the dim stage's target is the dim
level when the Dim switch is on **or** dim on talkback acts, else 0 dB,
with the 10 ms gain ramp. The engine folds the two into the target of the
one dim stage; there is no second stage.

## Latency

| Operation | At 48 kHz | At 96 kHz |
| --- | --- | --- |
| Generator | 0 frames | 0 frames |
| Talkback | 0 frames | 0 frames |

## Stereo behaviour

Both are mono. A stereo destination gets the same samples on both sides,
at unity: there is no pan law.

## Reset and warm-up

A new generator is off and silent: sine, 1 kHz, −20 dBFS, phase 0, the
noise at its seed, the pink filter at zero, the level settled. Reset
jumps the level and on ramps to their targets and ends a waiting kind
change; the phase, the noise and the pink filter go on. Every engine plan holds one generator and one talkback state, also
a plan in which no bus reads them, and a new plan takes them over from the
plan before it, so a recompile does not click a running tone and does not
restart the noise. A plan built with no plan before it (an engine start)
starts both off, whatever the show holds.

Processing is independent of block splits: every state advances per frame,
and the silent check is per block only because a silent block changes
nothing.

## Vector tolerances

Run all vectors at both rates. The cases have no input plane; the output is
mono.

| Check | Stimulus and control points | Required result and tolerance |
| --- | --- | --- |
| Sine | 1 kHz at −20 dBFS, on from frame 0 | Within `1e-6` per sample; the on ramp reaches unity on frame 240/480 |
| Sine steps | 100 Hz; 10 kHz after 50 ms; −40 dBFS after 75 ms; 20 Hz after 100 ms; off after 125 ms | Within `1e-6`; exact zero from the end of the off ramp |
| White, pink | −20 dBFS, 8192 frames at 48 kHz (16384 at 96 kHz) | Within `1e-6`; a fixed-point implementation states its own bound for the pink filter |
| Pink at the top level | −18 dBFS | Every sample below 1.0 in magnitude |
| Kind changes | Sine, then pink after 25 ms, white after 50 ms, off after 75 ms | Within `1e-6`; the last frame of each fall is exact zero and the new kind starts on the next frame; exact zero after off |
| Frequency | 997 Hz and 19 999 Hz for 60 s | Rising zero crossings within 1 of `f * t` (kernel test) |
| Pink slope | Filter impulse response | Within ±0.25 dB of −3 dB/octave at 20, 50, 100, 315, 3150, 10 000 and 20 000 Hz relative to 1 kHz (kernel test) |
| Noise RMS | White over 2^20, pink over 2^21 frames | White within 0.05 dB and pink within 0.1 dB of the level (kernel test) |

The sine uses the platform's `f64` sine: bit identity across math libraries
is not promised; the `1e-6` bound covers it.
