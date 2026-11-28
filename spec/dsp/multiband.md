# Dynamic EQ and multiband compressor

Status: **draft, PC only**, 7 November 2026; the external key is a
**draft**, 28 November 2026. Kernels: `DynamicEq` (wire
code 15) and `Multiband` (16), in `crates/lambda-dsp/src/fx/multiband.rs`.
Qubit does not run these kinds yet.

The two kinds reuse parts of two other specs. [eq.md](eq.md) defines the
TPT state-variable filter (SVF) section, the band design and the shape morph.
[dynamics.md](dynamics.md) defines the static gain computer, the shared
decoupled peak detector, the level floor and the flush rule. This document
refers to those sections by name and does not change them. An operator can
chain the two kinds to get four bands of dynamic EQ and four bands of
multiband compression on one channel.

## Purpose

`DynamicEq` is four EQ bands in series, as in `Eq4`. Each band also has a
detector. The detector listens to the band's own frequency region of the
kernel input. When that level goes above the threshold, the band gain moves
away from its static gain by up to the signed dynamic range: a negative range
cuts, a positive range boosts. Below the threshold the band stays at its
static gain.

`Multiband` splits the signal into four bands with three 4th-order
Linkwitz-Riley crossovers, compresses each band with its own feed-forward
compressor, and sums the bands. The bands sum to an all-pass, so with every
band at unity the magnitude response is flat and the phase is the same for
every band.

Both kinds are feed-forward, have zero latency, and link stereo with the
larger channel level. Both can read an external key in place of the input
on the detector path (see "External key" under Signal flow).

## Parameters

All values MUST be finite and inside the listed range. The caller validates
them. An unknown ID MUST have no effect. A band ID is `band * 16 + n`, band
1 to 4. Toggle and choice values are whole numbers. A Log taper is a UI
mapping; it does not change the units or the smoothing domain.

`Ramp` is the 20 ms linear per-frame ramp of [dynamics.md](dynamics.md),
section Parameters: `N = round(0.020 * fs)` frames, 960 at 48 kHz and 1920
at 96 kHz. A new target restarts a full ramp from the current value. Reset
jumps every ramp to its target. Attack and release have no ramp: a change
replaces the detector coefficient before the next frame and keeps the
detector state, as in the dynamics kernels.

### DynamicEq

Each band has these ten parameters. Replace `N` with the band number.

| ID | Key | Name | Unit | Min | Max | Default | Taper | Kind | Smoothing |
| --- | --- | --- | --- | ---: | ---: | ---: | --- | --- | --- |
| N·16+1 | `bandN_shape` | Band N shape | None | 0 | 2 | 0 | Linear | Choice: Bell, Low shelf, High shelf | Ramp each shape weight 0..1 (eq.md shape morph) |
| N·16+2 | `bandN_freq_hz` | Band N frequency | Hz | 20 | 20000 | see below | Log | Continuous | Ramp in Hz |
| N·16+3 | `bandN_gain_db` | Band N gain | dB | -18 | 18 | 0 | Linear | Continuous | Ramp in dB |
| N·16+4 | `bandN_q` | Band N Q | None | 0.1 | 10 | 0.707 | Log | Continuous | Ramp in Q |
| N·16+5 | `bandN_enabled` | Band N enabled | None | 0 | 1 | 1 | Linear | Toggle | Ramp the wet weight 0..1 |
| N·16+6 | `bandN_threshold_db` | Band N threshold | dB | -60 | 0 | -30 | Linear | Continuous | Ramp in dB |
| N·16+7 | `bandN_ratio` | Band N ratio | Ratio | 1 | 20 | 3 | Log | Continuous | Ramp in ratio |
| N·16+8 | `bandN_range_db` | Band N dynamic range | dB | -18 | 18 | 0 | Linear | Continuous | Ramp in dB |
| N·16+9 | `bandN_attack_ms` | Band N attack | ms | 0.1 | 100 | 5 | Log | Continuous | None; immediate time coefficient |
| N·16+10 | `bandN_release_ms` | Band N release | ms | 10 | 2000 | 100 | Log | Continuous | None; immediate time coefficient |

Default frequencies: band 1 120 Hz, band 2 480 Hz, band 3 2000 Hz, band 4
8500 Hz, as `Eq4`. The IDs are 17 to 26, 33 to 42, 49 to 58 and 65 to 74.
The descriptors put band `N` in group `Band N`, index `N`.

`bandN_gain_db` is the static gain. `bandN_range_db` is the largest dynamic
move from the static gain. Its sign selects the direction: negative cuts and
positive boosts, both when the band level is above the threshold. Range 0
turns the dynamics off. The total band gain is in -36..+36 dB.

At the defaults every band is flat (gain 0, range 0), so the kind is
bit-exact pass-through.

### Multiband

| ID | Key | Name | Unit | Min | Max | Default | Taper | Kind | Smoothing |
| --- | --- | --- | --- | ---: | ---: | ---: | --- | --- | --- |
| 1 | `xover1_freq_hz` | Crossover 1 | Hz | 20 | 20000 | 120 | Log | Continuous | Ramp in Hz |
| 2 | `xover2_freq_hz` | Crossover 2 | Hz | 20 | 20000 | 1000 | Log | Continuous | Ramp in Hz |
| 3 | `xover3_freq_hz` | Crossover 3 | Hz | 20 | 20000 | 6000 | Log | Continuous | Ramp in Hz |
| 4 | `knee_db` | Knee | dB | 0 | 24 | 3 | Linear | Continuous | Ramp in dB |
| 5 | `output_db` | Output | dB | -24 | 24 | 0 | Linear | Continuous | Ramp in dB |

Each band has these six parameters. Replace `N` with the band number. The
IDs are 17 to 22, 33 to 38, 49 to 54 and 65 to 70. The descriptors put
band `N` in group `Band N`, index `N`. IDs 1 to 5 have no group.

| ID | Key | Name | Unit | Min | Max | Default | Taper | Kind | Smoothing |
| --- | --- | --- | --- | ---: | ---: | ---: | --- | --- | --- |
| N·16+1 | `bandN_threshold_db` | Band N threshold | dB | -60 | 0 | -20 | Linear | Continuous | Ramp in dB |
| N·16+2 | `bandN_ratio` | Band N ratio | Ratio | 1 | 20 | 2 | Log | Continuous | Ramp in ratio |
| N·16+3 | `bandN_attack_ms` | Band N attack | ms | 0.1 | 100 | 10 | Log | Continuous | None; immediate time coefficient |
| N·16+4 | `bandN_release_ms` | Band N release | ms | 10 | 2000 | 150 | Log | Continuous | None; immediate time coefficient |
| N·16+5 | `bandN_gain_db` | Band N gain | dB | -18 | 18 | 0 | Linear | Continuous | Ramp in dB |
| N·16+6 | `bandN_bypass` | Band N bypass | None | 0 | 1 | 0 | Linear | Toggle | Ramp the bypass weight 0..1 |

Band 1 is below crossover 1, band 2 is between crossovers 1 and 2, band 3 is
between crossovers 2 and 3, and band 4 is above crossover 3. The kernel does
not sort the crossovers. If they are out of order, the bands overlap, but the
sum stays an all-pass (see Equations). A UI SHOULD keep them in order.

`bandN_gain_db` is a band make-up or trim; it applies after the band's gain
reduction. A bypassed band passes at unity: no reduction and no band gain.
Its detector keeps running, so a bypass change is smooth.

The defaults (ratio 2:1 above -20 dBFS in every band, 3 dB knee) are a
gentle, useful start. They are not transparent: the crossovers always add
their all-pass phase, so there is no bit-exact setting.

## Signal flow

Operations are per frame. Each smoothed value advances once per frame, not
once per channel. A parameter update takes effect before the next frame.

### DynamicEq

1. Store the kernel input `x_c` of each channel.
2. For band 1, then 2, 3 and 4:
   1. Advance the band's ramps. If frequency, Q or a shape weight was moving
      at the start of this frame, update the shape weights, the tangent and
      the key section.
   2. **Detector path.** Filter each `x_c` (the kernel input, not the band
      input) with the band's key section. Take the largest magnitude over the
      channels and convert it to dB.
   3. Compute the desired dynamic amount from the curve, limited to the range
      magnitude. Run the shared decoupled detector on it.
   4. Give the smoothed amount the sign of the range. Add the static gain to
      get the total band gain.
   5. If the filter moved in step 1 or the total gain changed, design the EQ
      section for the total gain.
   6. **Gain path.** Filter each channel's running sample (the output of the
      band before) with the EQ section, then apply the enabled weight.
   7. Keep the band's dynamic cut for the meter.
3. The meter is the largest cut over the bands and frames of the block.

### Multiband

1. Advance the crossover ramps. If one was moving at the start of this
   frame, design all three splits again. Advance knee and output.
2. Split each channel into four bands with the crossover tree.
3. **Detector path,** for each band: take the largest band magnitude over
   the channels, convert it to dB, compute the compressor curve with the
   shared knee, and run the band's detector.
4. **Gain path,** for each band: convert make-up gain minus reduction to a
   linear gain, then mix it with unity by the bypass weight.
5. Sum the four weighted bands of each channel, apply the output gain, and
   write the sample.
6. The meter is the largest non-bypassed band reduction over the block.

### External key

*Added 28 November 2026.* Both kinds take an external key
(`FxKind::takes_key`); the common rules are in [dynamics.md](dynamics.md),
"External key". Without key channels both kinds are bit-identical to
`process`.

- **DynamicEq.** With key channels, step 1 stores the key samples `e_c`
  (1 or 2 channels) in place of `x_c`, and step 2.2 filters each `e_c` with
  the band's key section, key state `c`. The gain path does not change. A
  band thus moves by the key's level in that band's region.
- **Multiband.** With key channels, a second crossover tree, one per key
  channel with its own state and the same split coefficients, divides each
  key channel `e_c` into four bands. Step 3 takes the largest key band
  magnitude over the key channels in place of the audio band magnitude.
  Step 2 still splits the audio for the gain path. The key trees run only
  in frames with a key: when the key starts, its trees continue from their
  last state (zero after creation or reset), a transient no longer than the
  crossover warm-up. Reset zeros them.
- **Listen.** A listen output gets the raw key channels (the input channels
  without a key). Each band filters the key on its own, so there is no one
  filtered key.

## Equations

### Numbers

Audio is binary32. As in [eq.md](eq.md), section Numbers and frequency
mapping, filter coefficients, filter state and filter outputs are binary64.
Smoothed parameters, levels, curves, detector outputs and linear gains are
binary32, as in [dynamics.md](dynamics.md). The two detector states are
binary64, as there.

`F = 1e-20` is the level floor and flush floor. `flush(z)` sets z to zero
when `abs(z) < F`. SVF states are flushed every frame (eq.md). Detector
states are flushed every frame (dynamics.md). The written output sample is
flushed, except in the DynamicEq dry case below.

`tan_f = tan(pi * min(f, 0.49 * fs) / fs)`, from eq.md.

`SVF(g, k, [m0, m1, m2])` is the TPT SVF section of eq.md, section Shared
TPT SVF section, with one state pair per channel and per use. In this
document `v1` is its band-pass and `v2` its low-pass value.

`level(s_0, s_1) = fast_gain_to_db(max(max_c(abs(f32(s_c))), F))`, over the
channels of the instance. Each value is rounded to binary32 before the
magnitude. Per-sample `10^(x / 20)` gain conversions use `fast_db_to_gain`
(`math.rs`, degree-5 minimax polynomial, exact at `0 dB -> 1.0`).

`C(L; T, r, W) = (1 - 1/r) * K(L - T, W)` is the compressor curve of
dynamics.md, section Shared static gain computer, with the knee function
K of that section.

`Det(C, ceiling)` is the shared decoupled peak detector of dynamics.md, with
the band's attack and release. It returns the binary32 smoothed value B.
The ceiling limits both states after their update, as for the gate and
expander there.

### DynamicEq band

Let `w_bell`, `w_low`, `w_high` be the normalized shape weights (eq.md
shape morph: each smoothed weight clamped to 0..1, then divided by their
sum), `g0 = tan_f(frequency)` and `Q` the smoothed Q.

**Key section.** A fixed-gain SVF with the band frequency and Q:

```text
k_key = 1 / Q
key = SVF(g0, k_key, [w_high, k_key * (w_bell - w_high), w_low - w_high])
```

At a settled shape this is the band-pass `k * v1` (unity gain at the
centre) for Bell, the low-pass `v2` for Low shelf, and the high-pass
`x - k * v1 - v2` for High shelf. Each response is 2nd order with the band
Q. Update its design when frequency, Q or a shape weight moves.

**Curve and detector.** With smoothed threshold T, ratio r and range R:

```text
L      = level(key(x_0), key(x_1))         // the kernel input
depth  = abs(R)
A      = Det(min(depth, C(L; T, r, 0)), depth)
Delta  = -A   if R < 0
         +A   otherwise
G_tot  = G + Delta                          // G: smoothed static gain
```

The knee is hard (W = 0). Steady state: `Delta = sign(R) * min(|R|,
(1 - 1/r) * max(L - T, 0))`. For example T = -20, r = 20 and a -6 dBFS
level give `min(|R|, 13.3)`, so R = -12 gives a 12 dB cut. Attack is the
e-fold time of a growing dynamic move; release is the e-fold time of its
return to the static gain. When R ramps through zero, the ceiling also goes
through zero, so the move stays continuous.

**EQ section.** Design one section with the band design of eq.md, section
Band design and shape morph, at gain `G_tot`, the same weights, g0 and Q.
This includes the override: if `G_tot` is exactly 0, the output mix is
`[1, 0, 0]`. Redesign only on the frame-counted 8-frame control grid (frames
`0, 8, 16, …` after construction or `reset`, independent of block size), and
only when the filter moved since the last design or `G_tot` differs from the
gain of the last design (`applied_db`, any bit difference).

**Band output.** For each channel, with running sample s (binary32) and
smoothed enabled weight E clamped to 0..1:

```text
y = EQ_c(f64(s))                 // always update the state
if E != 0 and applied_db != 0:
    s = flush(f32(s + E * (y - s)))
else:
    s unchanged                  // keep the input bits
```

This dry case keeps signed zeros and values below F unchanged. It is a
deliberate difference from `Eq4`, which flushes every band output. A band
that is off, or flat, is therefore bit-exact pass-through. The kind with
every band off, or every band at gain 0 and range 0, is bit-exact.

**Meter.** Each band gives `E * max(-Delta, 0)`. A boost meters as zero: the
meter shows cuts only. `gain_reduction_db()` is the largest value over the
four bands and the frames of the last block; it starts at zero on each block,
on creation and on reset.

### Multiband crossovers

For crossover j (1, 2, 3) with smoothed frequency `f_j`:

```text
g_j = tan_f(f_j)
k   = sqrt(2)                               // Butterworth, Q = 1/sqrt(2)
LP_j = SVF(g_j, k, [0, 0, 1])
HP_j = SVF(g_j, k, [1, -k, -1])
AP_j = SVF(g_j, k, [1, -2k, 0])
```

The 4th-order Linkwitz-Riley split is two cascaded sections of each kind,
each section with its own state:

```text
LR4_j(x) = (LP_j(LP_j(x)), HP_j(HP_j(x)))   // four SVF states
```

The tree of one channel has three LR4 splits (12 SVF states) and two
all-pass states:

```text
(lo, hi)  = LR4_2(x)
lo'       = AP_3(lo)
hi'       = AP_1(hi)
(b1, b2)  = LR4_1(lo')
(b3, b4)  = LR4_3(hi')
```

**All-pass sum.** In the analog prototype with `s` normalized to the
crossover, `LP4 + HP4 = (1 + s^4) / (1 + sqrt(2) s + s^2)^2 =
(1 - sqrt(2) s + s^2) / (1 + sqrt(2) s + s^2)`, the 2nd-order all-pass
`AP_j`. The bilinear transform with the same prewarped `g_j` keeps this
identity exactly, so in the digital domain `LP4_j + HP4_j = AP_j`. Then

```text
b1 + b2 + b3 + b4 = LP4_2 * AP_3 * AP_1 + HP4_2 * AP_1 * AP_3
                  = AP_1 * AP_2 * AP_3 * x
```

The magnitude is 1 at every frequency. Each half of split 2 passes the
all-pass of the split it does not have, so every band has the phase of all
three crossovers and the bands add coherently. All SVF sections are linear
and time-invariant at fixed coefficients, so the identity does not need the
crossovers in order. The only error is rounding.

### Multiband band gain

For band i, with smoothed threshold T_i, ratio r_i, shared knee W, band gain
M_i and bypass weight beta_i clamped to 0..1:

```text
L_i   = level(b_i,0, b_i,1)
B_i   = Det(C(L_i; T_i, r_i, W), +infinity)
wet_i = 10^((M_i - B_i) / 20)                     // binary32
gain_i = beta_i + (1 - beta_i) * wet_i            // binary32
meter_i = (1 - beta_i) * B_i
```

At ratio 1 and M = 0, `gain_i` is exactly 1. At beta = 1, `gain_i` is
exactly 1.

**Output.** With smoothed output O in dB, `o = f64(f32(10^(O / 20)))`:

```text
y_c = flush(f32((gain_1 b1_c + gain_2 b2_c + gain_3 b3_c + gain_4 b4_c) * o))
```

The sum is binary64, in band order, each gain promoted to binary64.
`gain_reduction_db()` is the largest `meter_i` over the four bands and the
frames of the last block.

## Meters

*Added 9 November 2026.* These values add to `gain_reduction_db()`; they do
not change it or the audio. Both kinds have one value per band.

| ID | key | name | unit | read | group |
| --- | --- | --- | --- | --- | --- |
| N | `bandN_change_db` | Band N gain change | dB | last | Band N |

Replace `N` with the band number, 1 to 4.

- DynamicEq: `E * Delta` of band N at the last frame of the block, with its
  sign: positive for a dynamic boost, negative for a dynamic cut. It
  excludes the static gain G.
- Multiband: `-(1 - beta_N) * B_N` of band N at the last frame of the block:
  zero or negative. It excludes the band gain M and the output trim. A
  bypassed band reads 0.

After creation and after reset every value reads 0 until the next block.
The reference vectors do not hold meter values; the `lambda-dsp` tests
check them.

## Latency

| Kind | 48 kHz | 96 kHz |
| --- | ---: | ---: |
| DynamicEq | 0 frames | 0 frames |
| Multiband | 0 frames | 0 frames |

There is no look-ahead and no block buffering. The crossover all-pass phase
is filter group delay, not reported latency.

## Stereo behaviour

Both kinds are linked. Each detector takes the larger magnitude of the two
channels' detector signals (the key outputs for DynamicEq, the band signals
for Multiband; of the key channels with an external key), not the sum or
mean. There is one detector per band per
instance, and both channels get the same band gain. The filters have one
state per channel, so the channels stay independent signals. Swapping the
channels swaps the outputs and does not change the meter. Mono uses the same
equations with one channel.

## Reset and warm-up

Creation uses the descriptor defaults with settled ramps. Reset keeps every
target, jumps every ramp to its target, clears every SVF state and both
states of every detector, clears the meter, and designs every filter at the
current values. A DynamicEq band starts at its static gain with no dynamic
move. A Multiband band starts with no reduction.

For a steady-state measurement, set the parameters, reset, then warm up for
at least `12 * max(attack_ms, release_ms)` ms (dynamics.md), plus the filter
settling time: `12 * Q / (pi * f)` seconds for a DynamicEq key or band at
frequency f, and `3 / f_min` seconds for the Multiband crossovers, where
`f_min` is the lowest crossover. If the test changes parameters without
reset, add the 20 ms ramp first.

## Vector tolerances

The vectors are in `spec/vectors/dynamic_eq.cbor` and
`spec/vectors/multiband.cbor`. All cases run at both rates. The named
points run mono and stereo; the level-step cases and the Multiband flat
cases are mono only. Ordinary stereo stimuli use a right input of -0.5
times the left.

| Check | Stimulus and parameter points | Required tolerance |
| --- | --- | --- |
| DynamicEq defaults | All five stimulus families | Output bits equal the input bits |
| DynamicEq points | `bell_1khz_cut12` (T=-30, r=4, R=-12, A=1, Rel=50, 1 kHz, Q=2); `low_shelf_200hz_boost6` (G=-3, T=-40, r=2, R=+6); impulse and sine | Every sample within `1e-5 + 2e-3 * abs(r)`; each block meter within 0.05 dB |
| DynamicEq settled cut | 1 kHz bell, Q=2, T=-20, r=20, R=-12, A=1, Rel=2000; -6 dBFS 1 kHz sine, 0.1 s | As for the points. The settled cut is the full range, -12 dB at the bell centre, and the meter reads 12 dB |
| DynamicEq time constants | Low shelf 5 kHz, Q=0.5, T=-20, r=4, R=-18, A=2 ms, Rel=100 ms; constant -40, -10, -40 dBFS | Settled reduction 7.5 dB within 0.2 dB at the end of the -10 dBFS step; attack crossing `7.5*(1-exp(-1))` at 2 ms, within 10% or one frame. There is no release crossing check: after the step down, the filters' own transient passes at once, so output/input is not the band gain. The Rust tests check release on the meter |
| Multiband points | `defaults` (all five stimuli); `four_band_squeeze` (all bands T=-40, r=4, A=1, M=+3; impulse and sine) | Every sample within `1e-5 + 2e-3 * abs(r)`; each block meter within 0.05 dB |
| Multiband flat sum | Every band r=1, default crossovers; 1 kHz and 10 kHz sines; measure the second half (whole periods) | Response within 0.01 dB of the reference; the ideal is 0 dB |
| Multiband static curve | Band 1 T=-20, r=4, W=0, A=1, Rel=10; bands 2-4 at r=1; constant -10 dBFS (all in band 1) | Reduction 7.5 dB within 0.2 dB over the last 64 frames |
| Multiband level steps | Crossovers 4, 8, 16 kHz; band 1 T=-20, r=4, W=0, A=2 ms, Rel=100 ms; bands 2-4 at r=1; constant -40, -10, -40 dBFS | Settled reduction 7.5 dB within 0.2 dB at the end of the -10 dBFS step. No crossing check: at each step the crossover all-pass makes output/input differ from the band gain. The Rust tests check attack and release on the meter |
| Live automation | DynamicEq: shape, frequency and gain change, then range and frequency retarget at half the ramp; Multiband: crossover 2, output and band 2 threshold, then crossover 2, band 2 gain and bypass retarget | As for the points of the kind |

For a Qubit implementation, compare complete transient and ramp vectors, not
only static end points, with the per-sample bound above. Do not discard
start-up samples.

The focused Rust tests are tighter. They check: bit-exact pass-through at
the defaults, with every band off, and with flat bands, including signed
zeros and values below F; DynamicEq at range 0 equal to `Eq4` sample for
sample; settled dynamic cut and boost against an `EqBand` at the expected
total gain (within 0.1 dB), the boost meter at zero, and no action outside
the key region for bell, low-shelf and high-shelf keys; attack and release
time constants of both kinds within 10%; the Multiband magnitude flat within
0.001 dB at 31 log-spaced frequencies from 20 Hz to 20 kHz, for three
crossover sets (one out of order), with every band at ratio 1 and with every
band bypassed; band selectivity at the centre of each band; static curves on
band 1 (constant input) and band 4 (alternating input at fs/2) within 0.02
dB, including the soft knee; bypass at exact unity with a zero meter; the
stereo link; block-size independence (1, 17, 512 and 1024 frames) with live
changes; reset equal to a new instance; and finite, bounded output with loud
noise at the parameter extremes. Processing, parameter changes, reset and
meter reads do not allocate (`crates/lambda-dsp/tests/no_alloc.rs`).
