# Dynamics

Status: **implemented reference**, 3 October 2026. Kernels:
`Compressor` (wire code 5), `Gate` (6), and `Expander` (7), in
`crates/lambda-dsp/src/fx/dynamics.rs`.

## Purpose

These kernels use feed-forward, log-domain gain control. The compressor reduces
levels above a threshold, with a quadratic soft knee, manual make-up gain and
parallel mix. Its optional high-pass affects the key signal, not the audio
signal. The gate attenuates levels below its threshold, with hysteresis and an
exact hold timer. The downward expander increases attenuation below its
threshold. Gate and expander attenuation is limited by a finite range.

All three use the same decoupled peak detector. It follows the log-domain gain
control approach described by Giannoulis, Massberg and Reiss, *Digital Dynamic
Range Compressor Design—A Tutorial and Analysis*, JAES 60(6), 2012. This document,
including the equations below, is the normative contract. The detector operates
**after** the static gain computer. It smooths a dB control value, not the audio
waveform and not a linear-amplitude envelope. There is no RMS detector,
look-ahead, external key input or automatic make-up gain.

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

The high-pass always runs, including while disabled. Enabling it crossfades the
key from raw input to filtered input over 20 ms. Changing its frequency computes
a new coefficient immediately and ramps that coefficient over 20 ms. Neither
change clears filter history. This is a single-pole filter (6 dB/octave).

### Gate

| ID | Key | Name | Unit | Min | Max | Default | Taper | Kind | Smoothing |
| --- | --- | --- | --- | ---: | ---: | ---: | --- | --- | --- |
| 1 | `threshold_db` | Threshold | dB | -80 | 0 | -36 | Linear | Continuous | Ramp in dB |
| 2 | `range_db` | Range | dB | 0 | 80 | 18 | Linear | Continuous | Ramp in dB |
| 3 | `attack_ms` | Attack | ms | 0.05 | 50 | 4 | Log | Continuous | None; immediate time coefficient |
| 4 | `hold_ms` | Hold | ms | 0 | 2000 | 60 | Linear | Continuous | Ramp in ms; timer snapshots the current value |
| 5 | `release_ms` | Release | ms | 5 | 4000 | 120 | Log | Continuous | None; immediate time coefficient |
| 6 | `hysteresis_db` | Hysteresis | dB | 0 | 24 | 3 | Linear | Continuous | Ramp in dB |

`threshold_db` is the opening threshold. The closing threshold is
`threshold_db - hysteresis_db`. A hold change does not rescale a timer that is
already counting down. A qualifying sample reloads it from the current smoothed
hold value.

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

## Equations

### Numbers, level conversion and flush

`fs` is 48000 or 96000 Hz. `x_c[n]` is the original sample of channel c at
frame n. Audio and gain-computer arithmetic use `f32`. Coefficients are computed
in `f64`, then stored in `f32`. **Exception:** the two detector states use `f64`
to avoid a large steady-state rounding error at long time constants. Qubit MAY
use a different numeric representation if it meets the vector tolerances.

The magnitude floor is `F = 1e-20`. For key samples `k_c[n]`,

```text
v[n] = max_c(abs(k_c[n]))
L[n] = 20 * log10(max(v[n], F))        // dBFS; silence is -400 dBFS
```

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
the compressor, U_gate for the gate, or U_exp for the expander. Increasing C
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

For gate and expander:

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

For all three, `gain_reduction_db()` returns `max(R[n])` across the most recent
process block, as a positive `f32` dB value. It is reset to zero at the start of
each block and on creation/reset. Compressor metering excludes make-up and mix:
a fully dry compressor can report reduction. Gate and expander metering reports
the clamped reduction actually applied. A block maximum need not be the final
sample's reduction. Audio and recursive state MUST be invariant to block
partition; a meter maximum is necessarily scoped to the requested block.

## Latency

| Kind | 48 kHz | 96 kHz |
| --- | ---: | ---: |
| Compressor | 0 frames | 0 frames |
| Gate | 0 frames | 0 frames |
| Expander | 0 frames | 0 frames |

There is no sample delay, look-ahead or block buffering. A sample affects the
control and gain applied to that same sample. Envelope response time is not
reported latency. The optional key filter does not change reported latency.

## Stereo behaviour

Stereo is always linked. Rectify each key channel independently, then take the
maximum of the two magnitudes. Do not sum or average them. There is one gain
computer, one detector and, for a gate, one open state and hold timer per
instance. Apply exactly the same computed gain to left and right. This preserves
the image. Mono uses the same equations with one channel.

The compressor has separate high-pass histories for left and right. Filtering
and key blending occur **before** maximum selection. Neither left nor right
has priority. Swapping channels MUST swap outputs without changing reduction.

## Reset and warm-up

Creation uses descriptor defaults with settled smoothers. Reset retains all
parameter targets, jumps all smoothers to their targets, clears high-pass
histories, sets detector P=E=0, closes the gate and clears its timer. The meter
is zero until another block is processed. Attack/release coefficients retain
the currently selected times. Frequency and enable targets are retained.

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
with a 4 s release. Kernel processing, parameter changes, reset and meter reads
use no heap allocation, lock, I/O or blocking call.
