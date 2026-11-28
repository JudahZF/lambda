# Amp + Cab

Status: **draft, PC only**, 28 November 2026. Kernel:
`crates/lambda-dsp/src/fx/amp_cab.rs`. FX kind: `AmpCab` (wire code 31),
family Colour. This follows the conventions and real-time rules in
[README.md](README.md). Qubit does not run this kind yet.

## Purpose

`AmpCab` is a guitar and bass amplifier with a speaker cabinet, for a DI
guitar or bass on a channel. A three-band tone stack shapes the signal
into a 2× oversampled preamp and power stage. Four amp models set the
input high-pass, the stage gains and the stage bias (the even-harmonic
asymmetry). A presence shelf follows the power stage. Four cabinets are
filter banks that model the speaker's low resonance, the cabinet's mid
colour and the cone's high roll-off; `Off` leaves the cabinet out, for an
external impulse response. The oversampler is the half-band pair of
[saturation.md](saturation.md), so the latency is fixed at 32 frames. The
dry path has the same delay, so the mix is phase aligned. The model names
describe circuit families; they name no product.

## Parameters

Unknown IDs MUST have no effect. Values inside the descriptor range are a
caller precondition. No parameter has a group.

| ID | key | name | unit | min | max | default | taper | kind | smoothing |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `amp` | Amp | none | 0 | 3 | 1 | Linear | choice: `Clean`, `Crunch`, `Lead`, `Bass` | Not smoothed: the model changes on the next frame |
| 2 | `drive_db` | Drive | dB | 0 | 36 | 12 | Linear | continuous | 20 ms linear ramp in dB; gain recomputed per frame while it ramps |
| 3 | `bass_db` | Bass | dB | −12 | 12 | 0 | Linear | continuous | 20 ms linear ramp in dB; shelf redesigned per frame while it ramps |
| 4 | `mid_db` | Mid | dB | −12 | 12 | 0 | Linear | continuous | As ID 3 |
| 5 | `treble_db` | Treble | dB | −12 | 12 | 0 | Linear | continuous | As ID 3 |
| 6 | `presence_db` | Presence | dB | −12 | 12 | 0 | Linear | continuous | As ID 3 |
| 7 | `cab` | Cab | none | 0 | 4 | 1 | Linear | choice: `Off`, `1x12 Open`, `2x12 Brit`, `4x12 Stack`, `4x10 Bass` | Not smoothed: the sections change on the next frame |
| 8 | `output_db` | Output | dB | −24 | 12 | 0 | Linear | continuous | 20 ms linear ramp in dB |
| 9 | `mix_percent` | Mix | % | 0 | 100 | 100 | Linear | continuous | Divide by 100; 20 ms linear ramp of the fraction |

A choice value is rounded to the nearest index and clamped. A model or cab
change keeps the filter and coupling states.

## Signal flow

For each frame, the shared controls advance once (drive gain, tone and
presence coefficients, output gain, mix), then each channel runs:

1. Store the input in a 32-frame dry delay; take the input of 32 frames
   ago as `dry`.
2. Multiply by the drive gain. Run the model's input high-pass, then the
   bass shelf, the mid bell and the treble shelf. The result `u`
   (flushed, `f32`) enters the oversampler and the drive meter.
3. Upsample `u` 2× with the half-band pair: an even and an odd
   high-rate sample.
4. Run the even, then the odd sample through the preamp and power stage.
5. Downsample 2× with the half-band pair: one base-rate sample `v`.
6. Run the presence shelf, then (unless `cab = Off`) the five cabinet
   sections in order.
7. `y = flush((1 - M) * dry + M * G_out * wet)`.

## Equations

### Numbers

Audio, the half-band histories, the stages and the coupling high-passes are
`f32`. The input high-pass, the tone stack, the presence shelf and the
cabinet sections are the TPT SVF of [eq.md](eq.md) with `f64` state;
their input is `f64(sample)` and the result is rounded once to `f32`.
Coefficients are designed in `f64`.

### Tone stack and presence

All TPT SVF sections of [eq.md](eq.md) (`Design::band`), with
`A = 10^(gain_dB / 40)`:

| Section | Shape | Corner | Q | Gain |
| --- | --- | --- | --- | --- |
| Bass | low shelf | 120 Hz | 1/√2 | `bass_db` |
| Mid | bell | 650 Hz | 0.8 | `mid_db` |
| Treble | high shelf | 2 500 Hz | 1/√2 | `treble_db` |
| Presence (after the power stage) | high shelf | 4 500 Hz | 1/√2 | `presence_db` |

At 0 dB each section is an exact identity.

### Models

The model's input high-pass is a second-order TPT SVF high-pass
(`Q = 1/√2`). A **stage** with gain `g` and bias `b` is

```text
stage(x) = (tanh(g * x + b) - tanh_f32(b)) * s,   s = f32(1 / (1 - tanh(b)^2))
```

with `tanh_f32(b)` the binary32 `tanh` of the binary32 bias, so that
`stage(0) = 0` exactly; its slope at 0 is `g`. The high-rate path for one
sample `x`, with the coupling high-passes `hp1`, `hp2`, `hp3`:

```text
p = stage_1(x)
p = stage_2(hp1(p))           (Lead only)
q = stage_P(hp2(p))
z = trim * hp3(q)
```

| Model | Input HP | Stage 1 `g`, `b` | Stage 2 `g`, `b` | Power `g`, `b` | Trim |
| --- | --- | --- | --- | --- | --- |
| Clean | 40 Hz | 0.25, 0.05 | none | 0.8, 0.0 | 1.0 |
| Crunch | 60 Hz | 1.0, 0.3 | none | 0.8, 0.1 | 1.0 |
| Lead | 120 Hz | 2.0, 0.2 | 4.0, 0.35 | 0.8, 0.1 | 0.8 |
| Bass | 25 Hz | 0.5, 0.15 | none | 0.7, 0.05 | 1.0 |

Clean has low preamp gain and a symmetric power stage: much headroom and
odd harmonics when pushed. Crunch biases the preamp for even harmonics.
Lead cascades two biased stages after a tight input high-pass. Bass keeps
the low end with a 25 Hz input corner and mild bias.

Each coupling high-pass is the one-pole of the valve preamp's stage two
([saturation.md](saturation.md), "Stage two") at 10 Hz and the high rate `2 Fs`:

```text
k  = tan(pi * 10 / (2 Fs))
b0 = f32(1 / (1 + k)),  a1 = f32((k - 1) / (k + 1))
y  = flush(b0 * x + m);  m = flush(-b0 * x - a1 * y)
```

Each channel has its own three memories. `hp1` runs only for Lead.

### Oversampler

Steps 3 to 5 are those of [saturation.md](saturation.md), "Half-band FIR
coefficients" and "Polyphase interpolation and decimation",
with the same 65-tap half-band, the same history order and the same
32-frame delay: the even high-rate sample is `u` of 16 frames ago, the odd
one is `2 * sum(h_odd[t] * u[n - t])`; each shaped sample is flushed; the
base-rate output is `0.5 * even_shaped[n - 16] + sum(h_odd[t] *
odd_shaped[n - 1 - t])`. Only the shaping function differs: the model
path above in place of `tanh`.

### Cabinets

Five TPT SVF sections in series, `A = 10^(gain_dB / 40)` for the bells:

| Cab | High-pass | Low bell | Mid bell | Low-pass 1 | Low-pass 2 |
| --- | --- | --- | --- | --- | --- |
| 1x12 Open | 75 Hz, Q 0.9 | 110 Hz, +3 dB, Q 1.2 | 2 000 Hz, +3 dB, Q 1.0 | 5 500 Hz, Q 1/√2 | 8 000 Hz, Q 0.6 |
| 2x12 Brit | 85 Hz, Q 1.0 | 120 Hz, +4 dB, Q 1.4 | 2 300 Hz, +4 dB, Q 1.2 | 5 000 Hz, Q 0.75 | 6 500 Hz, Q 0.6 |
| 4x12 Stack | 90 Hz, Q 1.2 | 105 Hz, +5 dB, Q 1.5 | 650 Hz, −4 dB, Q 1.4 | 4 200 Hz, Q 0.8 | 5 500 Hz, Q 0.6 |
| 4x10 Bass | 45 Hz, Q 0.8 | 80 Hz, +4 dB, Q 1.0 | 450 Hz, −3 dB, Q 1.0 | 3 500 Hz, Q 1/√2 | 5 000 Hz, Q 0.6 |

A high-pass with `Q` above 1/√2 gives the speaker's low resonance bump.
`Off` runs no section.

### Output and mix

`G_out = 10^(output_dB / 20)` of the ramped value; `M` is the ramped mix
fraction clamped to `[0, 1]`. At `M = 0` the output is exactly the input
of 32 frames ago (`0 * wet` adds an exact zero).

## Meters

| ID | key | name | unit | read | group |
| --- | --- | --- | --- | --- | --- |
| 1 | `drive_level_db` | Drive level | dB | max | none |

`drive_level_db` is `20 log10(max(P, 1e-20))`, where `P` is the largest
`|u|` of the block over every channel: the peak level into the
oversampled stages, after the drive and the tone stack, in dBFS.

## Latency

The reported latency MUST be **32 frames** at 48 kHz and at 96 kHz for
every amp, cab and mix. The dry path is delayed by exactly 32 frames. With
the cab off and a small impulse, the wet output peaks at frame 32; a cab's
filters add their own phase, as a speaker does.

## Stereo behaviour

The two channels are independent and identical: each has its own dry
delay, filter states, histories and coupling memories, with shared
controls. A stereo instance with the same input on both channels gives
the same output on both, and a mono instance gives the left channel's
output.

## Reset and warm-up

`reset` clears every channel's state, jumps every ramp to its target and
recomputes the controls from the settled values; the model and cab stay.
Creation sets every parameter to its default, then resets. No allocation,
release, lock or I/O occurs in `process`, `set_param` or `reset`; all
state is in fixed arrays. The output is the half-band pre-ring for the
first 32 frames; the input high-pass and the 10 Hz couplings settle in
about 100 ms. Outputs MUST NOT depend on block boundaries.

## Vector tolerances

The vectors are in `spec/vectors/amp_cab.cbor`. Every case runs at both
rates and both widths. Set the listed parameters, reset, then present the
input, except where an event list says otherwise.

| Case | Stimulus and points | Checks |
| --- | --- | --- |
| `defaults-*` | All five stimuli at the defaults (Crunch, 12 dB, 1x12 Open; 512 frames at 48 kHz) | Sample error ≤ 1e-5 + 1e-4 · \|reference\|; every output finite and below 8 |
| `lead_stack_boosts-*` | Impulse and sine; Lead, drive 30 dB, bass, treble and presence +6 dB, 4x12 Stack | As above |
| `clean_no_cab_mix50-*` | Impulse and sine; Clean, drive 0, cab Off, mix 50 % | As above |
| `bass_4x10_mid_cut-*` | Impulse and sine; Bass, mid −9 dB, 4x10 Bass | As above |
| `latency32-mix0`, `latency32-mix100` | Impulse of 1e-4 on the left, 128 frames; cab Off | As above; peak at frame 32; stereo right channel exactly 0 |
| `automation` | 1 kHz sine of peak 0.25, 4 096 frames at 48 kHz; 2x12 Brit. At frame 0: drive 30, bass +9, presence −6, mix 70 %. At 10 ms: drive 6, treble +9 | As above |

The bound follows the valve preamp: `tanh` of the platform maths library
differs in the last bits.

The kernel tests also check, at both rates and widths: mix 0 is the input
delayed by exactly 32 frames for every amp and cab; with the cab off the
fully wet impulse peaks at frame 32, and with a cab it peaks no sooner
with only the half-band pre-ring (below 2 % of the peak) before it; the
harmonic distortion of a 500 Hz sine of peak 0.1 rises from drive 0 to 18
to 36 dB for every amp; Crunch adds a second harmonic above 2 % at 24 dB
and Clean at 0 dB keeps the third below 0.1 %; each cab is more than 6 dB
down at 7 kHz against Off and the four cabs differ by more than 1.5 dB at
one of 60, 110, 650, 2 200 and 7 000 Hz; the bass, mid, treble and
presence controls move their bands by about their gain; the meter reads
the driven peak within 0.05 dB and about −400 dB in silence; full drive
with every boost on loud noise stays finite and below 100; block splits
do not change the output; and reset gives the output of a fresh instance.
