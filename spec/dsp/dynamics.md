# Dynamics

Status: **implemented reference**, 3 October 2026. Kernels:
`Compressor` (wire code 5), `Gate` (6), and `Expander` (7), in
`crates/lambda-dsp/src/fx/dynamics.rs`.

**Added 7 November 2026** (status: draft, PC only until Qubit adopts it):
the compressor `type` parameter (ID 10) with the RMS, slow opto and punch
types; the gate key filter (IDs 7 and 8); and the `DualExpander` kernel
(wire code 18). Compressor type Peak and gate key filter Off are the
original behaviour, bit-identical. Qubit runs Compressor, Gate and Expander
from the baseline. The additions change the contract that the Qubit RTL
follows: each one is marked "Added 7 November 2026" below. None of them
uses oversampling or look-ahead.

**Added 10 November 2026** (status: draft, PC only until Qubit adopts it):
the external key (section "External key" under Signal flow) for the
compressor, the gate, the expander and the dual expander, and key listen.
Without an external key every kernel is bit-identical to before.

## Purpose

These kernels use feed-forward, log-domain gain control. The compressor reduces
levels above a threshold, with a quadratic soft knee, manual make-up gain and
parallel mix. Its optional high-pass affects the key signal, not the audio
signal. The gate attenuates levels below its threshold, with hysteresis and an
exact hold timer. The downward expander increases attenuation below its
threshold. Gate and expander attenuation is limited by a finite range.

All of them use the same decoupled peak detector. It follows the log-domain gain
control approach described by Giannoulis, Massberg and Reiss, *Digital Dynamic
Range Compressor Design—A Tutorial and Analysis*, JAES 60(6), 2012. This document,
including the equations below, is the normative contract. The detector operates
**after** the static gain computer. It smooths a dB control value, not the audio
waveform and not a linear-amplitude envelope. There is no look-ahead or
automatic make-up gain. *Added 10 November 2026:* the detector path can read
an external key in place of the audio (see "External key"); the gain path
always acts on the audio.

*Added 7 November 2026.* The compressor has four detector types, for channel
use: Peak (the original), RMS (a 10 ms mean-square key), Slow opto (the
mean-square key, a soft knee of at least 12 dB and a two-stage,
program-dependent release) and Punch (the peak key with an auto release that
is fast after short peaks and slower after long reduction, for drums and
bass). The gate has a key filter (high-pass, low-pass or band-pass) on its
detector path. `DualExpander` is a downward expander for spill control on
close microphones (the "dual-threshold expander" and "source expander"
categories): a gentle slope between an upper and a lower threshold, a steep
slope below the lower threshold, a range, a hold timer and a key high-pass
and low-pass.

## Parameters

IDs are scoped to each kind. All values MUST be finite and inside the listed
range. The caller validates them. An unknown ID MUST have no effect. Toggle
values are exactly 0 or 1. A Log taper is a UI mapping; it does not change the
parameter's units or the smoothing domain.

`Ramp` means a per-frame, 20 ms linear ramp. Its length is
`N = round(0.020 * fs)`: 960 frames at 48 kHz, 1920 at 96 kHz. A change starts
from the current value. The first following frame uses the first step. The Nth
frame uses the exact target. A new target during a ramp restarts a full N-frame
ramp from the current value. The reference stores the current value, target and
step in `f32`; intermediate values advance by addition, and the last frame
assigns the target. Reset jumps to all targets.

Attack and release do not have parameter ramps. A change replaces their
coefficient before the next frame, without clearing detector state. Their
recursive detector already gives continuous gain. All other smoothing is
listed explicitly.

### Compressor

| ID | Key | Name | Unit | Min | Max | Default | Taper | Kind | Smoothing |
| --- | --- | --- | --- | ---: | ---: | ---: | --- | --- | --- |
| 1 | `threshold_db` | Threshold | dB | -60 | 0 | -18 | Linear | Continuous | Ramp in dB |
| 2 | `ratio` | Ratio | Ratio | 1 | 20 | 4 | Log | Continuous | Ramp in ratio |
| 3 | `attack_ms` | Attack | ms | 0.1 | 100 | 10 | Log | Continuous | None; immediate time coefficient |
| 4 | `release_ms` | Release | ms | 10 | 2000 | 140 | Log | Continuous | None; immediate time coefficient |
| 5 | `knee_db` | Knee | dB | 0 | 24 | 3 | Linear | Continuous | Ramp in dB |
| 6 | `makeup_db` | Make-up gain | dB | 0 | 24 | 0 | Linear | Continuous | Ramp in dB |
| 7 | `mix_percent` | Mix | % | 0 | 100 | 100 | Linear | Continuous | Ramp in percent |
| 8 | `key_hp_enabled` | Key high-pass | None | 0 | 1 | 0 | Linear | Toggle | Ramp the key blend from 0 to 1 |
| 9 | `key_hp_freq_hz` | Key high-pass frequency | Hz | 20 | 2000 | 80 | Log | Continuous | Ramp filter coefficient b; not Hz |
| 10 | `type` | Type | None | 0 | 3 | 0 | Linear | Choice: Peak, RMS, Slow opto, Punch | None; immediate (added 7 November 2026) |

IDs 8–9 are in group `Key filter`, index 1. The other IDs have no group.

The high-pass always runs, including while disabled. Enabling it crossfades the
key from raw input to filtered input over 20 ms. Changing its frequency computes
a new coefficient immediately and ramps that coefficient over 20 ms. Neither
change clears filter history. This is a single-pole filter (6 dB/octave).

*Added 7 November 2026.* A `type` change takes effect before the next frame.
It replaces the detector release coefficient and the release-memory
coefficients. It clears no state: the mean-square key and the release memory
run in every type (see Equations), so a type change at a settled level does
not step the gain. The attack and release parameters apply in every type:

| Type | Key level | Knee | Attack | Release |
| --- | --- | --- | --- | --- |
| 0 Peak | Peak | `knee_db` | Detector attack A | Detector release R |
| 1 RMS | Mean square, 10 ms | `knee_db` | Detector attack A, after the 10 ms key | Detector release R |
| 2 Slow opto | Mean square, 10 ms | `max(knee_db, 12)` | Detector attack A, after the 10 ms key | Fast stage R to half the reduction, then the memory: charge 4R, discharge 10R |
| 3 Punch | Peak | `knee_db` | Detector attack A | Fast stage R/4 after short peaks; the memory, charge and discharge R, after long reduction |

### Gate

| ID | Key | Name | Unit | Min | Max | Default | Taper | Kind | Smoothing |
| --- | --- | --- | --- | ---: | ---: | ---: | --- | --- | --- |
| 1 | `threshold_db` | Threshold | dB | -80 | 0 | -36 | Linear | Continuous | Ramp in dB |
| 2 | `range_db` | Range | dB | 0 | 80 | 18 | Linear | Continuous | Ramp in dB |
| 3 | `attack_ms` | Attack | ms | 0.05 | 50 | 4 | Log | Continuous | None; immediate time coefficient |
| 4 | `hold_ms` | Hold | ms | 0 | 2000 | 60 | Linear | Continuous | Ramp in ms; timer snapshots the current value |
| 5 | `release_ms` | Release | ms | 5 | 4000 | 120 | Log | Continuous | None; immediate time coefficient |
| 6 | `hysteresis_db` | Hysteresis | dB | 0 | 24 | 3 | Linear | Continuous | Ramp in dB |

| 7 | `key_filter` | Key filter | None | 0 | 3 | 0 | Linear | Choice: Off, High-pass, Low-pass, Band-pass | None; immediate (added 7 November 2026) |
| 8 | `key_freq_hz` | Key filter frequency | Hz | 20 | 20000 | 1000 | Log | Continuous | Ramp the warped frequency g; not Hz (added 7 November 2026) |

IDs 7–8 are in group `Key filter`, index 1. The other IDs have no group.

`threshold_db` is the opening threshold. The closing threshold is
`threshold_db - hysteresis_db`. A hold change does not rescale a timer that is
already counting down. A qualifying sample reloads it from the current smoothed
hold value.

*Added 7 November 2026.* The key filter is a 12 dB/octave state-variable
filter on the detector path only. `key_freq_hz` is the high-pass or low-pass
corner (-3 dB) or the band-pass centre (0 dB, one octave wide between its
-3 dB points). The filter runs in every mode, including Off, so a mode change
starts from warm state. A mode change takes effect before the next frame and
is not ramped: the gate state and detector smooth it.

### Expander

| ID | Key | Name | Unit | Min | Max | Default | Taper | Kind | Smoothing |
| --- | --- | --- | --- | ---: | ---: | ---: | --- | --- | --- |
| 1 | `threshold_db` | Threshold | dB | -80 | 0 | -40 | Linear | Continuous | Ramp in dB |
| 2 | `ratio` | Ratio | Ratio | 1 | 8 | 2 | Log | Continuous | Ramp in ratio |
| 3 | `range_db` | Range | dB | 0 | 60 | 20 | Linear | Continuous | Ramp in dB |
| 4 | `attack_ms` | Attack | ms | 0.05 | 50 | 2 | Log | Continuous | None; immediate time coefficient |
| 5 | `release_ms` | Release | ms | 5 | 4000 | 150 | Log | Continuous | None; immediate time coefficient |

The expander has a hard knee. Its ratio is the **output dB slope** below the
threshold: 2:1 means an input fall of 10 dB gives an output fall of 20 dB, until
the attenuation reaches the range. Attack opens the expander; release closes
it. The same convention applies to the gate.

### Dual-threshold expander

*Added 7 November 2026.* Kind `DualExpander`, wire code 18. Operators see
it as `Source Expander` (renamed 28 November 2026; the wire code, IDs and
keys did not change).

| ID | Key | Name | Unit | Min | Max | Default | Taper | Kind | Smoothing |
| --- | --- | --- | --- | ---: | ---: | ---: | --- | --- | --- |
| 1 | `upper_threshold_db` | Upper threshold | dB | -80 | 0 | -30 | Linear | Continuous | Ramp in dB |
| 2 | `upper_ratio` | Upper ratio | Ratio | 1 | 4 | 1.5 | Log | Continuous | Ramp in ratio |
| 3 | `lower_threshold_db` | Lower threshold | dB | -80 | 0 | -50 | Linear | Continuous | Ramp in dB |
| 4 | `lower_ratio` | Lower ratio | Ratio | 1 | 10 | 4 | Log | Continuous | Ramp in ratio |
| 5 | `range_db` | Range | dB | 0 | 80 | 40 | Linear | Continuous | Ramp in dB |
| 6 | `attack_ms` | Attack | ms | 0.05 | 50 | 1 | Log | Continuous | None; immediate time coefficient |
| 7 | `hold_ms` | Hold | ms | 0 | 2000 | 50 | Linear | Continuous | Ramp in ms; timer snapshots the current value |
| 8 | `release_ms` | Release | ms | 5 | 4000 | 200 | Log | Continuous | None; immediate time coefficient |
| 9 | `key_hp_enabled` | Key high-pass | None | 0 | 1 | 0 | Linear | Toggle | None; immediate |
| 10 | `key_hp_freq_hz` | Key high-pass frequency | Hz | 20 | 4000 | 100 | Log | Continuous | Ramp the warped frequency g; not Hz |
| 11 | `key_lp_enabled` | Key low-pass | None | 0 | 1 | 0 | Linear | Toggle | None; immediate |
| 12 | `key_lp_freq_hz` | Key low-pass frequency | Hz | 200 | 20000 | 8000 | Log | Continuous | Ramp the warped frequency g; not Hz |

IDs 9–12 are in group `Key filter`, index 1. The other IDs have no group.

Both ratios are output dB slopes, as for the expander. The upper ratio sets
the gentle slope between the thresholds. The lower ratio sets the steep slope
below the lower threshold. A lower threshold above the upper threshold acts at
the upper threshold. The two key filters are 12 dB/octave Butterworth
sections in series (high-pass, then low-pass) on the detector path only. Both
run while off. A toggle change takes effect before the next frame.

## Signal flow

Operations are per frame. Smoothed parameters advance once per frame, not once
per channel. A parameter update takes effect before the following frame.

### Compressor

1. Advance key coefficient and key blend. Update one high-pass history per
   channel. Blend each channel's raw and filtered key samples.
2. Rectify the key samples. Take their maximum magnitude. Convert it to dB.
3. Advance threshold, ratio and knee. Compute the instantaneous desired
   reduction from the compressor curve.
4. Run the shared decoupled detector on that nonnegative reduction.
5. Advance make-up gain and mix. Convert the smoothed reduction and make-up
   gain to one linear wet gain. Mix dry and wet gains.
6. Apply the same gain to all original audio channels. The high-pass does not
   appear in this audio path.
7. Accumulate the largest smoothed reduction in the block for the meter.

### Gate

1. Rectify raw input channels. Take their maximum magnitude. Convert it to dB.
2. Advance threshold, range, hold and hysteresis. Update the gate state and hold
   timer using this raw level.
3. Select a desired lift of range dB for open, or zero dB for closed. Run the
   shared decoupled detector on the lift, with both states limited to range.
4. Subtract the smoothed lift from range. Clamp negative reduction to zero.
5. Convert reduction to a linear gain. Apply it to all audio channels.
6. Accumulate the largest applied reduction in the block for the meter.

### Expander

1. Rectify raw input channels. Take their maximum magnitude. Convert it to dB.
2. Advance range, threshold and ratio. Compute the instantaneous desired
   reduction from the expander curve. Limit it to range.
3. Subtract that desired reduction from range to obtain desired lift. Run the
   shared decoupled detector on the lift, with both states limited to range.
4. Subtract the smoothed lift from range. Clamp negative reduction to zero.
5. Convert reduction to a linear gain. Apply it to all audio channels.
6. Accumulate the largest applied reduction in the block for the meter.

### Changes to the compressor and gate flow

*Added 7 November 2026.*

- Compressor, after step 1: update the per-channel mean square of the blended
  key samples, in every type. In step 2, types RMS and Slow opto use the
  largest mean square as the level; Peak and Punch use the peak, as before.
  In step 3, Slow opto uses a knee of at least 12 dB. In step 4, Slow opto and
  Punch also update the release memory from the instantaneous desired
  reduction and combine it with the detector output. Peak and RMS copy the
  detector output into the memory.
- Gate, step 1: advance the key frequency ramp once per frame. Update one key
  filter state per channel from the raw input. Rectify the selected key
  (raw for Off, else the filter output), take the maximum and convert it to dB.

### Dual-threshold expander

*Added 7 November 2026.*

1. Advance both key frequency ramps. Per channel, update the high-pass from
   the raw input, then the low-pass from the high-pass output if the
   high-pass is on, else from the raw input. The key is the low-pass output
   if the low-pass is on, else the low-pass input.
2. Rectify the key samples. Take their maximum magnitude. Convert it to dB.
3. Advance upper threshold, upper ratio, lower threshold, lower ratio, range
   and hold. Update the open state and hold timer from the key level and the
   upper threshold.
4. If open, the desired reduction is zero. Else compute it from the
   dual-slope curve and limit it to range.
5. Subtract it from range to obtain desired lift. Run the shared decoupled
   detector on the lift, with both states limited to range.
6. Subtract the smoothed lift from range. Clamp negative reduction to zero.
   Convert it to a linear gain. Apply it to all audio channels.
7. Accumulate the largest applied reduction in the block for the meter.

### External key

*Added 10 November 2026.* Compressor, Gate, Expander and DualExpander take an
external key (`FxKind::takes_key`); so do CharacterCompressor
([character.md](character.md)) and, from 28 November 2026, DeEsser
([deesser.md](deesser.md)), DynamicEq and Multiband
([multiband.md](multiband.md)), with the rules below. A compressor keyed from an announcer is a
ducker: there is no separate ducker kind. `Kernel::process_keyed` gives the
kernel the audio channels (in place, as `process`), the key channels
(read only) or none, and a listen output or none.

- **Key in use.** With key channels, the detector path reads them in place of
  the audio: in every step and equation of this document where the detector
  path reads `x_c[n]` (the key high-pass, the mean square, the gate and dual
  expander key filters, the rectifier), it reads the key sample `e_c[n]` of
  key channel c. Without key channels, `e_c[n] = x_c[n]` and the kernel is
  bit-identical to `process`. The gain path, the gain law, the mix and the
  flush act on the audio `x_c[n]` as before.
- **Key width.** The key has 1 or 2 channels, whatever the width of the
  instance. The key filters keep one state per key channel (each kernel
  keeps two). The level is `v[n] = max_c(abs(key_c[n]))` over the key
  channels, so a mono key drives both sides of a stereo instance with one
  gain, and a stereo key on a mono instance uses the larger side, as the
  stereo link does.
- **Switching.** The engine changes the key between blocks. Filter states and
  the detector continue: the first frames after a change filter the new key
  from the old key's history, a transient no longer than the key filter
  warm-up below. Nothing is reset.
- **Alignment.** The kernel uses key frame n for audio frame n. It adds no
  delay to either. The engine aligns the key before the call
  (`docs/architecture.md` section 5, "Side-chain keys").
- **Listen.** With a listen output, the kernel writes the key after its key
  filter, `key_c[n]`, to listen channel c for each key channel (the
  instance's own channels without a key): the blended key of the compressor,
  the selected key of the gate (raw for Off), the raw key of the expander and
  the output of the dual expander's filter chain. Listen does not change the
  audio, the state or the meters. The engine plays it on the cue bus
  (key listen).
- **Latency** stays 0 frames: an external key does not change it.

### Linked groups

*Added 14 November 2026.* On a surround bus the engine runs one instance as
several kernels, one per channel group (`base.md`, "Bus formats"): a
stereo kernel per left and right pair, a mono kernel for C and one for
LFE, each with the same parameters. For a kind that takes a key (`FxKind::takes_key`), every
group's kernel is keyed from the **same** key: the instance's external key
when it has one (and its delay is full), otherwise the fold to stereo of
the instance's input (`base.md`, "Fold to stereo": LFE is not in it). By
"Key width" above, every kernel then has the same level `v[n]`, the same
detector and gain computer history and the same gain on every frame: one
loud channel reduces the gain of every channel by the same amount, as one
processor. Key listen plays the first group's key. The groups' gain
reduction meter is the first group's.

Dynamics kinds that do not take a key (limiter, transient shaper) run
their groups **unlinked** on a surround bus in this version: each group
reacts only to its own channels. A linked detector for them needs a key
input that they do not have. The de-esser, the dynamic EQ and the
multiband compressor take a key from 28 November 2026, so their groups
are linked by the rule above.

## Equations

### Numbers, level conversion and flush

`fs` is 48000 or 96000 Hz. `x_c[n]` is the original sample of channel c at
frame n. Audio and gain-computer arithmetic use `f32`. Coefficients are computed
in `f64`, then stored in `f32`. **Exception:** the two detector states (and,
added 7 November 2026, the compressor release memory) use `f64` to avoid a
large steady-state rounding error at long time constants. Qubit MAY
use a different numeric representation if it meets the vector tolerances.

The magnitude floor is `F = 1e-20`. For key samples `k_c[n]`,

```text
v[n] = max_c(abs(k_c[n]))
L[n] = fast_gain_to_db(max(v[n], F))   // dBFS; silence is ≈ -400 dBFS
```

Per-sample level and gain conversions in the dynamics kernels (`20 * log10`
and `10^(x / 20)`) use the shared degree-5 minimax `fast_gain_to_db` and
`fast_db_to_gain` polynomials (`math.rs`, within 1.2e-4 dB and 1e-5 dB of
exact binary64 over the audio range, exact at `1.0 <-> 0 dB`, and monotonic).

Compressor keys are defined below. Gate and expander use `k_c[n] = x_c[n]`.
The floor prevents infinities in curve arithmetic. Samples above nominal full
scale are not clipped. Inputs MUST be finite.

`flush(z)` sets z to positive zero when `abs(z) < F`, and otherwise returns z.
The reference flushes high-pass input and output histories after each frame.
It flushes both detector states after both updates in each frame. It flushes
each output sample, except for the compressor's fully dry path, which returns
input bits unchanged. There is no block-boundary state flush.

### Compressor key high-pass

For the target frequency f, compute in `f64`, then round b to `f32`:

```text
t = tan(pi * f / fs)
b = 1 / (1 + t)
```

Use the current smoothed b for every channel in a frame:

```text
h_c[n] = b[n] * (x_c[n] - previous_input_c)
         + (2 * b[n] - 1) * previous_output_c
previous_input_c = flush(x_c[n])
previous_output_c = flush(h_c[n])

w[n] = current smoothed key_hp_enabled       // 0..1
k_c[n] = x_c[n]                              // when w == 0, exact raw key
k_c[n] = (1 - w[n]) * x_c[n] + w[n] * previous_output_c  // otherwise
```

At a fixed coefficient, the transfer function is
`H(z) = b * (1 - z^-1) / (1 - (2*b - 1)*z^-1)`.
It has a DC zero and a stable real pole. Its magnitude at the specified cutoff
is `1/sqrt(2)`, or -3.0102999566 dB. It has zero explicit delay. While bypassed,
its histories still follow the input. Its output does not replace the audio.

### Shared static gain computer

Let T be the threshold, r the ratio and W the knee width, all at their current
smoothed values. Define a knee function, with the W=0 branch evaluated first:

```text
K(d, 0) = max(d, 0)
K(d, W) = 0                            if d <= -W/2
K(d, W) = (d + W/2)^2 / (2*W)           if -W/2 < d < W/2
K(d, W) = d                            if d >= W/2
```

The compressor's instantaneous desired reduction, positive in dB, is

```text
D_comp[n] = (1 - 1/r[n]) * K(L[n] - T[n], W[n])
```

Its steady-state wet output level is `L - D_comp + makeup_db`. For example,
T=-20 dBFS, r=4, W=0 and L=-10 dBFS give D=7.5 dB. For W=6, at L=T the
reduction is 0.5625 dB. r=1 gives zero reduction, including in the knee.

The downward expander uses the same knee function with W fixed at zero:

```text
D_exp[n] = min(range[n], (r[n] - 1) * K(T[n] - L[n], 0))
U_exp[n] = range[n] - D_exp[n]          // desired lift above attenuation floor
```

Its steady-state output level is `L - D_exp`. With T=-40 dBFS and r=2,
L=-50 dBFS gives 10 dB reduction. r=1 or range=0 is unity after the detector
settles. A positive range at reset can cause an opening transient even at r=1.

### Compressor types

*Added 7 November 2026.* Let `t` be the `type` value. The mean square runs in
every type. With the blended key samples `k_c[n]` of the key high-pass
section, and `beta_M = -expm1(-1000 / (10 * fs))` computed in `f64` and rounded
to `f32` (a 10 ms time constant), the reference computes in `f32`:

```text
m_c[n] = flush(m_c[n-1] + beta_M * (k_c[n]^2 - m_c[n-1]))   // m_c starts at 0
L[n] = 20 * log10(max(v[n], F))          // t = Peak or Punch, as before
L[n] = 10 * log10(max(max_c(m_c[n]), F)) // t = RMS or Slow opto
```

For a constant input the mean square settles to `x^2`, so the static curve at
constant levels is the same in all types. For a sine, the RMS level is
3.0103 dB below the peak level.

The knee width is `W[n]` for Peak, RMS and Punch, and `max(W[n], 12)` for
Slow opto. The gain computer gives `D_comp[n]` as before. The detector of the
shared section runs on `D_comp[n]` with attack A and the fast release
`R_f = R` for Peak, RMS and Slow opto, and `R_f = R / 4` for Punch. Its output
is `B_f[n]`.

The release memory is one state `M`, stored in `f64` and starting at zero.
For charge time `T_c` and discharge time `T_d`, compute `beta_c` and `beta_d`
with the same `expm1` formula as the detector. The products `R/4`, `4R` and
`10R` are computed in `f32`.

| Type | T_c | T_d | Weight w |
| --- | --- | --- | --- |
| Slow opto | 4R | 10R | 0.5 |
| Punch | R | R | 1 |

```text
// Peak and RMS:
M[n] = f64(B_f[n])
B[n] = B_f[n]
// Slow opto and Punch, with C = f64(D_comp[n]):
beta = beta_c if C > M[n-1] else beta_d
M[n] = M[n-1] + beta * (C - M[n-1])
M[n] = flush(M[n])
B[n] = max(B_f[n], w * f32(M[n]))
```

The compressor gain law and meter use this `B[n]` as `R_comp[n]`. At a
settled level `M = D_comp = B_f`, so `B = B_f`: the memory does not change the
static curve. Slow opto: after a long reduction the gain recovers
with R to half the reduction, then with 10R. After a reduction shorter than
4R, the memory holds less, so the release is mostly fast: the release depends
on the program. Punch: after a peak much shorter than R, the gain recovers
with R/4. After a reduction longer than about 3R, the memory follows the
reduction and the gain recovers as one pole with time constant R. The memory
is driven from `D_comp`, not from `B_f`, so its discharge is exactly one pole.

### Key state-variable filter

*Added 7 November 2026.* The gate key filter and both dual-expander key
filters use this topology-preserving-transform state-variable filter
(Zavalishin, *The Art of VA Filter Design*, 2012). For target frequency f,
compute `g = tan(pi * f / fs)` in `f64` and round it to `f32`. The smoother
ramps g. Each frame, compute in `f32` from the current smoothed g and the
damping k:

```text
a1 = 1 / (1 + g * (g + k))
a2 = g * a1
a3 = g * a2
```

Per channel, with states `s1` and `s2` starting at zero:

```text
v3 = x - s2
v1 = a1 * s1 + a2 * v3
v2 = s2 + a2 * s1 + a3 * v3
s1 = flush(2 * v1 - s1)
s2 = flush(2 * v2 - s2)
low  = v2
band = k * v1                       // unity gain at the centre
high = x - k * v1 - v2
```

High-pass and low-pass use `k = sqrt(2)` (Q = 0.7071, Butterworth): -3.0103 dB
at f. Band-pass uses `k = 1/sqrt(2)` (Q = 1.4142): 0 dB at f and -3.0103 dB at
`f/sqrt(2)` and `f*sqrt(2)` in the analogue prototype, one octave. The bilinear
transform keeps the corner and centre exact; band edges move toward fs/2 at
high f. The gate uses `k = 1/sqrt(2)` in every frame where the mode is
Band-pass, else `k = sqrt(2)`, including Off.

Gate key per channel: `x_c` for Off, `high` for High-pass, `low` for Low-pass,
`band` for Band-pass. Then `v[n] = max_c(abs(key_c[n]))` and L as before.

### Dual-threshold curve

*Added 7 November 2026.* Let `T_u`, `r_u`, `r_l` be the smoothed upper
threshold and ratios, and `T_l = min(lower_threshold_db[n], T_u)`. With the
knee function K above:

```text
D_dual[n] = min(range[n],
                (r_u - 1) * K(T_u - max(L[n], T_l), 0)
              + (r_l - 1) * K(T_l - L[n], 0))
```

This is zero at and above `T_u`, `(r_u - 1) * (T_u - L)` between the
thresholds and `(r_u - 1) * (T_u - T_l) + (r_l - 1) * (T_l - L)` below
`T_l`. For example, `T_u=-30`, `r_u=2`, `T_l=-50`, `r_l=4` give 10 dB at
-40 dBFS, 20 dB at -50 dBFS and 50 dB at -60 dBFS.

The dual expander has the gate open state and hold timer, with
`T_open = T_close = T_u` (no hysteresis):

```text
if L[n] >= T_u:
    open = true
    remaining = H[n]
else if open:
    if remaining == 0: open = false
    else: remaining = remaining - 1

U_dual[n] = range[n] if open, otherwise range[n] - D_dual[n]
```

The hold keeps the expander fully open for H frames after the key falls below
the upper threshold. Then the curve applies. The shared detector runs on
`U_dual` with both states limited to range, and the gain law is the gate and
expander law below.

### Gate state and hold timer

The gate has `open: bool` and an unsigned frame count `remaining`. Initial
values are false and zero. Define current thresholds and hold count:

```text
T_open[n]  = threshold_db[n]
T_close[n] = threshold_db[n] - hysteresis_db[n]
H[n] = round(hold_ms[n] * fs / 1000)    // nearest integer; half rounds upward
```

For each frame, in this order:

```text
if L[n] >= T_open[n] or (open and L[n] >= T_close[n]):
    open = true
    remaining = H[n]
else if open:
    if remaining == 0:
        open = false
    else:
        remaining = remaining - 1

U_gate[n] = range[n] if open, otherwise 0
```

A qualifying sample reloads the timer. The next H below-closing-threshold
samples retain `open=true`. Closure starts on the following sample, H+1.
H=0 closes on the first below-closing-threshold sample. Threshold equality
qualifies: a closed gate opens at T_open, and an open gate stays open at T_close.
A closed gate does not open in the hysteresis band. The finite-range gain
transition continues after the state changes; the timer does not measure that
transition.

### Shared decoupled peak detector

This is a **gain-control detector**. Its nonnegative dB input C is D_comp for
the compressor, U_gate for the gate, U_exp for the expander, or U_dual for the
dual expander. Increasing C
uses attack. Decreasing C uses release followed by the attack stage. Thus,
increased compressor reduction uses attack; gate/expander opening uses attack,
and gate/expander closure uses release.

For attack A and release R in ms, compute these step coefficients in `f64`
with `expm1`, then round to `f32`:

```text
beta_A = -expm1(-1000 / (A * fs))
beta_R = -expm1(-1000 / (R * fs))
```

The effective recurrence coefficients are
`alpha_A = 1 - f64(beta_A)` and `alpha_R = 1 - f64(beta_R)`.
The detector stores release peak P and output envelope E in `f64`. Convert C
and both beta coefficients to `f64` before these updates:

```text
P[n] = max(C[n], P[n-1] + beta_R * (C[n] - P[n-1]))
E[n] = E[n-1] + beta_A * (P[n] - E[n-1])
// Gate and expander only, after both updates and before flush:
P[n] = min(P[n], range[n])
E[n] = min(E[n], range[n])
P[n] = flush(P[n])
E[n] = flush(E[n])
B[n] = f32(E[n])                        // smoothed dB control
```

P and E start at zero. The max operation has no hold timer. It lets a rising
control step immediately update P; the attack stage smooths that step. A
falling control step moves P toward the **new target**, not toward zero unless
that target is zero. This distinction is normative.

For a constant upward step from 0 to C with n=1 at the first changed frame,
`E[n] = C * (1 - alpha_A^n)` before flush and rounding. Attack is the 63.212%
step time, or one e-fold time, not a time to reach the final gain exactly.

For a downward step C to zero from settled state,

```text
P[n] = C * alpha_R^n
E[n] = C * (alpha_A^n
       + beta_A * sum(k=1..n, alpha_A^(n-k) * alpha_R^k))
```

Release is the release-stage e-fold time. The following attack stage adds lag.
The complete falling response is NOT a single exponential when attack is
significant. In particular, a long attack and short release close a gate or
expander more slowly than the release parameter alone. Implementations MUST
match this decoupled response, not substitute a branching single-state filter.
The time-step tests use A=2 ms, R=100 ms, where that added lag is less than 10%.

### Audio gain and meter

For the compressor, with smoothed make-up gain M and mix p=percent/100:

```text
R_comp[n] = B[n]
g_wet[n] = 10^((M[n] - R_comp[n]) / 20)
g_audio[n] = (1 - p[n]) + p[n] * g_wet[n]
y_c[n] = flush(x_c[n] * g_audio[n])
```

If p=0 exactly, `y_c[n]` MUST instead retain the input bits unchanged. The key
and detector continue to run while dry. Parallel mix is linear-amplitude mix,
not equal-power mix. Make-up affects only the wet contribution.

For gate, expander and dual expander:

```text
R[n] = max(range[n] - B[n], 0)
g_audio[n] = 10^(-R[n] / 20)
y_c[n] = flush(x_c[n] * g_audio[n])
```

The lower clamp also applies while range changes. The detector limits P and E
to the current range after both updates and before flush. This keeps B in
`[0, range]`, so reduction cannot exceed range. The range ramp changes the state
ceiling each frame. The compressor has no state ceiling. No output limiter is
applied.

For all four, `gain_reduction_db()` returns `max(R[n])` across the most recent
process block, as a positive `f32` dB value. It is reset to zero at the start of
each block and on creation/reset. Compressor metering excludes make-up and mix:
a fully dry compressor can report reduction. Gate and expander metering reports
the clamped reduction actually applied. A block maximum need not be the final
sample's reduction. Audio and recursive state MUST be invariant to block
partition; a meter maximum is necessarily scoped to the requested block.

## Meters

*Added 9 November 2026* (PC only until Qubit adopts it). These values add to
`gain_reduction_db()`; they do not change it or the audio.

| Kind | ID | key | name | unit | read | group |
| --- | --- | --- | --- | --- | --- | --- |
| Compressor, Gate, Expander, DualExpander | 1 | `detector_db` | Detector level | dB | max | none |
| Gate | 2 | `open` | Open | none | last | none |

- `detector_db` is `max(L[n])` over the frames of the last block, in dBFS:
  the level that the gain computer, the gate state or the dual-slope curve
  reads. With an external key it reads the key in use (added 10 November
  2026). For the compressor it is the peak key level (types Peak and Punch)
  or the mean-square key level (types RMS and Slow opto), after the key
  high-pass blend. For the gate and the dual expander it is the level of the
  selected key. For the expander it is the linked input peak. Silence reads
  the level floor (`20 * log10(F)`, -400 dB, or `10 * log10(F)`, -200 dB,
  for the mean-square types). A view places this level on the static
  transfer curve. For a sine of peak amplitude A, the peak level is
  `20 * log10(A)` within the sample-peak error, and the mean-square level is
  3.0103 dB lower.
- `open` is 1 if `open` is true after the last frame of the block, else 0.
  The hold time counts as open.

After creation and after reset, `detector_db` reads -inf and `open` reads 0
until the next block. The reference vectors do not hold meter values; the `lambda-dsp` tests
check them.

## Latency

| Kind | 48 kHz | 96 kHz |
| --- | ---: | ---: |
| Compressor | 0 frames | 0 frames |
| Gate | 0 frames | 0 frames |
| Expander | 0 frames | 0 frames |
| DualExpander | 0 frames | 0 frames |

There is no sample delay, look-ahead or block buffering. A sample affects the
control and gain applied to that same sample. Envelope response time is not
reported latency. The key filters, the mean-square key and the compressor
type do not change reported latency.

## Stereo behaviour

Stereo is always linked. Rectify each key channel independently, then take the
maximum of the two magnitudes. Do not sum or average them. There is one gain
computer, one detector and, for a gate, one open state and hold timer per
instance. Apply exactly the same computed gain to left and right. This preserves
the image. Mono uses the same equations with one channel.

The compressor has separate high-pass histories for left and right. Filtering
and key blending occur **before** maximum selection. Neither left nor right
has priority. Swapping channels MUST swap outputs without changing reduction.

*Added 7 November 2026.* The compressor keeps one mean square per channel and
takes the maximum of the two. It has one release memory. The gate and the
dual expander keep one key filter state per channel and filter before the
maximum. The dual expander has one open state and hold timer.

*Added 10 November 2026.* With an external key, "channel" in this section
means key channel: the link takes the maximum over the key channels, and the
same gain still goes to every audio channel. A mono key on a stereo instance
drives both sides; a stereo key on a mono instance reads the larger side.

## Reset and warm-up

Creation uses descriptor defaults with settled smoothers. Reset retains all
parameter targets, jumps all smoothers to their targets, clears high-pass
histories, sets detector P=E=0, closes the gate and clears its timer. The meter
is zero until another block is processed. Attack/release coefficients retain
the currently selected times. Frequency and enable targets are retained.

*Added 7 November 2026.* Reset also clears the compressor mean squares and
release memory, the key filter states, and the dual-expander open state and
timer. It keeps the compressor type, the gate key mode and the dual-expander
key toggles. Warm-up: add `12 * 10 ms` for the mean-square key, and for Slow
opto and Punch, `12 * T_d` for the release memory after a level fall. For a
key filter, add `12 / (2*pi*f)` seconds. The dual expander starts closed at
its range, like the expander.

From reset, compressor gain starts at no reduction and follows attack when the
key exceeds threshold. Gate starts closed at its range. Expander starts at its
range and follows attack toward the level's static curve. These start-up
transients are part of the reference vectors and MUST NOT be discarded for
reset/transient comparisons.

For steady-state measurements, set parameters, reset to commit the targets,
then warm up at the measured constant level. Use at least
`12 * max(attack_ms, release_ms)` ms. With the largest supported range, residual
control error is then below 0.01 dB, including equal attack/release times. For
an enabled key high-pass, add at least `12 / (2*pi*f)` seconds of filter
warm-up to the detector warm-up. This conservative sum covers the filter
transient followed by detector release in DC/cutoff measurements. If a test changes parameters without reset, include
the 20 ms parameter ramp before the steady-state warm-up. Response during the
ramp remains part of any parameter-transition vector.

## Vector tolerances

Run all vectors at both rates, mono and stereo where applicable. Input samples
are finite. For static curves and time steps, use signed constant-amplitude
samples, not sinusoids: the peak detector has no separate waveform peak-hold.
Parameter setters occur at the same absolute frame positions in every run.

| Check | Stimulus and parameter points | Required tolerance |
| --- | --- | --- |
| Compressor hard knee | T=-20, r=4, W=0; constant L=-30, -20, -10 dBFS; warm-up above | Reduction 0, 0, 7.5 dB, within 0.2 dB |
| Compressor soft knee | T=-20, r=4, W=6; L=-23, -20, -17, -10 dBFS | Reduction 0, 0.5625, 2.25, 7.5 dB, within 0.1 dB |
| Expander slope and range | T=-40, r=2, range=20; L=-30, -40, -50; then r=4 at L=-50 | Reduction 0, 0, 10, 20 dB, within 0.2 dB |
| Unity limits | Expander r=1 or range=0; compressor r=1 with M=0 | Settled gain 0 dB, within 0.02 dB |
| Compressor attack | T=-20, r=4, W=0, A=2 ms, R=100 ms; settled L=-40 to L=-10 | First frame reaching `7.5*(1-exp(-1))` dB reduction at 2 ms, within 10% or one frame, whichever is larger |
| Compressor release | Same parameters; settled L=-10 to L=-40 | First frame reaching `7.5*exp(-1)` dB reduction at 100 ms, within 10% or one frame |
| Gate and expander opening | Range=20, A=2 ms, R=100 ms; gate hold=0, hysteresis=0; start at full attenuation then step above threshold | First frame at or below `20*exp(-1)` dB reduction at 2 ms, within 10% or one frame |
| Gate and expander closure | Same parameters; settled open state then step to full-attenuation region | First frame at or above `20*(1-exp(-1))` dB reduction at 100 ms, within 10% or one frame |
| Range decrease | Gate T=-30, hold=0, hysteresis=6, range=80; expander T=-40, r=2, range=60; both A=2 ms, R=4000 ms; settled L=-20, ramp range to 10 over 20 ms, then step L=-80 | At 4 s after the level step, reduction is `10*(1-exp(-1))` dB within 10% |
| Gate hold | T=-30, hysteresis=6, range=48, hold=5 ms, A=0.05 ms, R=5 ms; settled L=-20 to L=-60 | Stay open for exactly round(0.005*fs) below-threshold frames; start closure on the next frame; settled attenuation 48 dB within 0.2 dB |
| Gate hysteresis | T=-30, hysteresis=6, hold=0; L=-33 from reset, then -29, -33, -37 | Closed, open, open, closed; exact state sequence away from threshold rounding |
| Key high-pass DC | Compressor T=-30, A=1, R=10, W=0, key enabled, f=200; constant x=0.5 after warm-up | Reduction below 0.01 dB; audio remains 0.5 within 1e-5 |
| Key high-pass cutoff | f=20, 80, 2000 Hz; a sine at f, after filter warm-up | Key filter magnitude -3.0102999566 dB within 0.05 dB; compare the detector/audio against the full reference recurrence |
| Stereo link | Unequal channel levels with loud side swapped; also compressor key enabled | Both channels receive equal gain within 1e-6; detector equals mono on the louder key; output follows channel swap |
| Make-up and parallel gain | Compressor T=-20, r=4, W=0, L=-10; M=0, 6, 24 dB and p=0, 0.25, 0.5, 1 | Settled gain `(1-p) + p*10^((M-7.5)/20)` within 0.02 dB; meter remains 7.5 dB within 0.05 dB |
| Parallel dry | Compressor p=0, nonzero reduction and M=24; include samples below F | Input/output bits identical; meter continues to report detector reduction |
| Long release | Expander T=-40, r=2, range=60, A=50 ms, R=4000 ms; settled L=-20 then L=-50 for 40 s | Settled reduction 10 dB within 0.02 dB |
| Meter | Compare each block's reported reduction with the maximum of one-frame reference reductions over the same frames | Within 0.05 dB; reset reports exactly zero |
| Reset and partition | Identical input and parameter schedule, block sizes 1, 17, 512, 1024; active ramps, hold and filter history | PC audio bit-identical; reset replays from the stated initial state; unknown IDs have no effect |

*Added 7 November 2026:*

| Check | Stimulus and parameter points | Required tolerance |
| --- | --- | --- |
| Type static curve | Compressor T=-20, r=4, W=0, A=1, R=10; constant L; types RMS, Slow opto, Punch | Same reduction as Peak (0 and 7.5 dB at -30 and -10 dBFS); Slow opto at L=T gives 1.125 dB (12 dB knee); within 0.2 dB |
| RMS level | Type RMS, T=-20, r=4, W=0, R=1000; 1 kHz sine at -10 dBFS peak | Reduction `0.75 * (10 - 3.0103)` dB within 0.1 dB; type Peak gives 7.5 dB |
| Slow opto release | T=-20, r=4, W=0, A=1, R=50; 3 s at -4 dBFS (12 dB), then -60 dBFS | The ratio of reduction at 800 ms to 300 ms after the step is `exp(-1)` within 0.005; at 300 ms it is between `6*exp(-0.6)` and `6*exp(-0.5)` dB; after a 20 ms burst it is below 0.15 of that |
| Punch release | T=-20, r=4, W=0, A=1 or 0.5, R=200 or 100; burst at -10 dBFS, then -40 dBFS | `7.5*exp(-1)` dB crossing after R (burst of 5R or more) and after R/4 (burst of R/5 or less), within 10% or one frame |
| Type change | Settled 7.5 dB reduction; change type each frame | Reduction stays within 0.001 dB |
| Key filter response | g ramp settled; sine at f | High-pass and low-pass -3.0103 dB, band-pass 0 dB at f and -3.0103 dB at `f/sqrt(2)`, `f*sqrt(2)` for f up to 1 kHz; within 0.05 dB |
| Gate key filter | T=-30, range 40, hold 0, hysteresis 0; 0.1 peak sine | High-pass 1 kHz: 100 Hz stays closed, 5 kHz opens; low-pass 200 Hz: 5 kHz closed, 50 Hz opens; band-pass 1 kHz: 1 kHz opens, 100 Hz and 10 kHz closed; within 0.2 dB of 0 or 40 dB |
| Dual curve | T_u=-30, r_u=2, T_l=-50, r_l=4, range 80 or 40, hold 0; constant L | 0, 0, 10, 20, 50 dB at -20, -30, -40, -50, -60 dBFS; 40 dB with range 40; with `T_l > T_u` the lower slope starts at T_u; within 0.2 dB |
| Dual hold and timing | As the gate hold and opening/closure checks, with T_u in place of T | Same tolerances |
| Dual key filters | T_u=-30, T_l=-40, r_l=10, range 40, hold 0; 0.1 peak sine | High-pass 1 kHz: 100 Hz expands fully, 5 kHz passes; low-pass 1 kHz: 10 kHz expands fully, 100 Hz passes; within 0.2 dB |
| Stability | Gate key filter at 20 Hz and 20 kHz, all modes; uniform noise of peak 4 for 3 s | All outputs and filter states finite |

*Added 10 November 2026* (external key; the `lambda-dsp` tests check these,
the reference vectors do not hold keyed cases):

| Check | Stimulus and parameter points | Required tolerance |
| --- | --- | --- |
| Keyed static curve | Compressor T=-20, r=4, W=0; audio constant at -40 dBFS; key constant at -10 dBFS | Reduction 7.5 dB (the curve at the key level), within 0.02 dB; with the key at -40 dBFS, none |
| Unkeyed identity | Every kind and parameter set; `process` and `process_keyed` with no key | Output bit-identical |
| Keyed gate | T=-30, range 40, hold 0; quiet audio, key step from -60 to -20 dBFS | Opens at the key step frame (exact state); audio level falls by the range when the key is quiet |
| Key filter on the key | Gate high-pass 1 kHz; key a 100 Hz sine at 0.1 peak | Stays closed; with a 5 kHz key it opens |
| Mono key, stereo instance | Stereo compressor, mono key | Both sides get the same gain, equal to a mono instance on the same key |
| Listen | Each kind, a listen output | The listen output is the filtered key of each frame; the audio is bit-identical with and without listen |
| Partition | Block sizes 1 and 1024 with the same key | Audio bit-identical |

For a Qubit implementation, compare complete transient and parameter-ramp
vectors, not only static endpoints. Per audio sample, require
`abs(y_test - y_reference) <= 1e-5 + 2e-3 * abs(y_reference)`.
For nonzero constant inputs, applied reduction MUST also agree within 0.05 dB
throughout a transient, excluding a frame where a threshold's numeric rounding
changes the gate state. Gate switching and timer comparisons use inputs at
least 0.01 dB away from thresholds to avoid that ambiguity. Timer duration and
explicit latency have no extra-frame tolerance. P and E MAY use fixed-point
state; all public outputs, response times and meter checks still apply.

The focused Rust tests use tighter static tolerances (0.02 dB). They cover the
curves, both time constants for all three kernels, hold, hysteresis, stereo max
link, make-up and parallel gain, dry mix, key DC and cutoff, reset/partition,
block metering, state flush, long release and closure after a range decrease
with a 4 s release. They also cover the additions in the table above, and the
stereo link, reset/partition and meter checks for each compressor type, the
gate key filter and the dual expander. Kernel processing, parameter changes, reset and meter reads
use no heap allocation, lock, I/O or blocking call.
