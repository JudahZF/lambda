# Graphic EQ

Status: **draft, PC only**, 7 November 2026; the curve choice (ID 33) is a
**draft**, 28 November 2026. Kernel:
`crates/lambda-dsp/src/fx/graphic_eq.rs`. FX kind: `GraphicEq` (wire code
13). This follows the conventions and real-time rules in
[README.md](README.md). Qubit does not run this kind yet.

## Purpose

`GraphicEq` is a 31-band graphic EQ for mixes and outputs. It has one fader
per ISO third-octave band from 20 Hz to 20 kHz, each ±12 dB, and an output
trim. The bands are bells. The curve choice sets how the bandwidth of a band
follows its gain: constant Q (the default: the bandwidth does not change
with the gain), proportional Q, Digi-Q (narrow) or Hybrid. The bands are in
series, so the response of the whole EQ in dB
is the exact sum of the band responses in dB. A band at 0 dB is skipped, so a
flat EQ is a bit-exact pass-through. There is no latency, oversampling or
look-ahead.

## Parameters

The caller MUST pass finite values in the descriptor range. Unknown IDs have
no effect. Band `n` has ID `n`. The "Centre" column is the exact centre
frequency `f_n` in Hz (see Equations), rounded for display; the key and name
use the nominal ISO label. The descriptors put band `n` in group `Band n`,
index `n`. The output trim (ID 32) and the curve (ID 33) have no group.

| ID | Key | Name | Unit | Min | Max | Default | Taper | Kind | Smoothing | Centre (Hz) |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `gain_20hz_db` | 20 Hz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 19.95 |
| 2 | `gain_25hz_db` | 25 Hz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 25.12 |
| 3 | `gain_31_5hz_db` | 31.5 Hz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 31.62 |
| 4 | `gain_40hz_db` | 40 Hz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 39.81 |
| 5 | `gain_50hz_db` | 50 Hz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 50.12 |
| 6 | `gain_63hz_db` | 63 Hz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 63.10 |
| 7 | `gain_80hz_db` | 80 Hz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 79.43 |
| 8 | `gain_100hz_db` | 100 Hz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 100.00 |
| 9 | `gain_125hz_db` | 125 Hz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 125.89 |
| 10 | `gain_160hz_db` | 160 Hz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 158.49 |
| 11 | `gain_200hz_db` | 200 Hz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 199.53 |
| 12 | `gain_250hz_db` | 250 Hz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 251.19 |
| 13 | `gain_315hz_db` | 315 Hz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 316.23 |
| 14 | `gain_400hz_db` | 400 Hz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 398.11 |
| 15 | `gain_500hz_db` | 500 Hz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 501.19 |
| 16 | `gain_630hz_db` | 630 Hz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 630.96 |
| 17 | `gain_800hz_db` | 800 Hz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 794.33 |
| 18 | `gain_1khz_db` | 1 kHz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 1000.00 |
| 19 | `gain_1_25khz_db` | 1.25 kHz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 1258.93 |
| 20 | `gain_1_6khz_db` | 1.6 kHz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 1584.89 |
| 21 | `gain_2khz_db` | 2 kHz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 1995.26 |
| 22 | `gain_2_5khz_db` | 2.5 kHz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 2511.89 |
| 23 | `gain_3_15khz_db` | 3.15 kHz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 3162.28 |
| 24 | `gain_4khz_db` | 4 kHz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 3981.07 |
| 25 | `gain_5khz_db` | 5 kHz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 5011.87 |
| 26 | `gain_6_3khz_db` | 6.3 kHz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 6309.57 |
| 27 | `gain_8khz_db` | 8 kHz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 7943.28 |
| 28 | `gain_10khz_db` | 10 kHz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 10000.00 |
| 29 | `gain_12_5khz_db` | 12.5 kHz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 12589.25 |
| 30 | `gain_16khz_db` | 16 kHz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 15848.93 |
| 31 | `gain_20khz_db` | 20 kHz | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | 19952.62 |
| 32 | `output_db` | Output | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB | — |
| 33 | `curve` | Curve | none | 0 | 3 | 0 | linear | choice: 0 `Constant Q`, 1 `Proportional Q`, 2 `Digi-Q`, 3 `Hybrid` | None; settled bands redesign at once, ramping bands on their next frame | — |

All ramps use the shared `Smoother`, as in [eq.md](eq.md) ("Exact ramp
rule"): `N = round(0.020 Fs)` frames (960 at 48 kHz, 1920 at 96 kHz), linear
in dB, the last step lands exactly on the target, and a new target restarts a
full ramp from the current value. Each band has its own gain smoother. The
output trim has one smoother. Smoothers advance once per frame, not once per
channel.

The curve has no smoothing. A valid curve value redesigns the cached
coefficients of every band from its current gain value at once; band state
is kept. A curve change with a band away from 0 dB can click. The kernel
ignores a curve value other than 0 to 3. ID 33 was appended on 28 November
2026; at its default `Constant Q` the kernel is unchanged, bit for bit.

## Signal flow

For each block:

1. Run band 1, then band 2, and so on to band 31. Each band processes the
   whole block before the next band starts. This gives the same samples as
   frame-by-frame processing, because a band depends only on its own
   smoother, its state and the curve.
2. Apply the output trim.

For one band and one frame:

1. If the gain smoother is settled at exactly 0 dB, the band is **skipped**:
   the sample passes unchanged and the band state is not updated.
2. Else, if the smoother is ramping, advance it one frame and design new
   coefficients from the new value. A settled band keeps its cached
   coefficients.
3. Run the TPT SVF on each channel. Promote the input to binary64, round the
   output to binary32 and flush it (`abs(y) < 1e-20` becomes +0).
4. If the smoother is now settled at exactly 0 dB, set both state values of
   both channels to zero. The band is skipped from the next frame on.

Output trim: if its smoother is settled at exactly 0 dB, the trim is skipped.
Otherwise, for each frame, advance the smoother when it is ramping, set
`g = 10^(T/20)` (binary32), and set each sample to `flush(x · g)`.

A band that leaves 0 dB starts from zero state. Its ramp starts at 0 dB, so
the band-pass part of its output starts from zero weight. This is click-free;
an old state from an earlier boost never returns.

## Equations

### Centre frequencies

The centres are the exact base-ten third-octave series (IEC 61260):

```text
f_n = 1000 · 10^((n − 18) / 10),  n = 1..31
```

Compute `f_n` in binary64 and round it to binary32 once. Then use the
prewarp of [eq.md](eq.md): `g0 = tan(π min(f_n, 0.49 Fs) / Fs)` in binary64.
No centre reaches the 0.49 Fs limit at either rate.

### Band Q

The bandwidth of each band is one third of an octave between its half-gain
points (the frequencies where the band gives G/2 dB). The bilinear transform
narrows high bands, so the Q has the RBJ Audio EQ Cookbook warp correction:

```text
ω_n = 2π f_n / Fs
Q_n = 1 / (2 sinh((ln 2 / 6) · ω_n / sin ω_n))
```

Compute `Q_n` in binary64 at creation. At low frequencies `Q_n` tends to
`2^(1/6) / (2^(1/3) − 1) ≈ 4.318`. Selected values:

| Band | 20 Hz | 1 kHz | 4 kHz | 10 kHz | 12.5 kHz | 16 kHz | 20 kHz |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Q at 48 kHz | 4.318 | 4.306 | 4.125 | 3.181 | 2.603 | 1.804 | 0.790 |
| Q at 96 kHz | 4.318 | 4.315 | 4.270 | 4.015 | 3.844 | 3.581 | 3.186 |

### Curve

The curve gives the Q that the band filter uses, `Q = c(G) · Q_n`, for the
band gain `G` in dB (the smoothed value, so Q follows a ramp). Compute in
binary64:

| Curve | `c(G)` |
| --- | --- |
| 0 `Constant Q` | 1 (the band uses `Q_n` itself, bit for bit) |
| 1 `Proportional Q` | `0.5 + abs(G) / 12` |
| 2 `Digi-Q` | 2 |
| 3 `Hybrid` | `0.5 + abs(G) / 12` for `G > 0`; 2 for `G ≤ 0` |

Proportional Q gives half the third-octave Q (twice the bandwidth) near
0 dB, `Q_n` at ±6 dB and `1.5 Q_n` at ±12 dB: wide for small moves, narrow
for large ones. Digi-Q halves the bandwidth at every gain, so a fader
changes its neighbours less and the all-bands plateau has more ripple.
Hybrid boosts as proportional Q and cuts as Digi-Q, for feedback notches. Every curve
gives exactly G dB at `f_n`. The half-gain rule and the tables below hold
for `Constant Q` only.

With the correction, the half-gain points of the 10 kHz band are within
0.25 dB of G/2 at ±1/6 octave at both rates. Without it, the 10 kHz band at
48 kHz has its half-gain points 1.4 to 1.8 dB low. The 20 kHz band at 48 kHz
is still asymmetric, because the response of every bilinear bell is 0 dB at
Nyquist.

### Band filter

Each band is the **Bell** row of the [eq.md](eq.md) band design, with the
shared TPT SVF section of eq.md. For the smoothed gain G in dB:

```text
A = 10^(G / 40)          (A = 1 exactly when G = 0)
g = g0
k = 1 / (Q A)            (Q from the curve; Q = Q_n for Constant Q)
m = [1, k (A² − 1), 0]
a1 = 1 / (1 + g (g + k)),  a2 = g a1,  a3 = g a2
```

The section state, coefficients and arithmetic are binary64, as in eq.md.
The settled response of a band is the RBJ peaking EQ with that `Q`:
G dB at `f_n`, and reciprocal for ±G (a cut exactly undoes the same boost).

### Interaction of bands

The bands are in series and each band is minimum-phase, so:

```text
H_total(f) [dB] = Σ_n H_n(f) [dB] + T
```

where T is the output trim. This is exact for the settled transfer
functions. It is the rule that makes the summed response predictable: there
is no phase cancellation between bands, unlike a parallel graphic EQ.

Because the bands overlap, a fader also changes its neighbours' centres. These
values are for band gains of +12 dB; a cut gives the same values with the
opposite sign. They hold at both rates within 0.03 dB, away from the top
octave. The leakage is not proportional to the gain: at +6 dB the next centre
gets +1.24 dB.

| Setting | Probe | Response |
| --- | --- | --- |
| One band at +12 dB | its centre | +12.00 dB |
| One band at +12 dB | next centre (1/3 octave away) | +2.72 dB |
| One band at +12 dB | 2/3 octave away | +0.85 dB |
| One band at +12 dB | 1 octave away | +0.37 dB |
| Two adjacent bands at +12 dB | either centre | +14.73 dB |
| Two adjacent bands at +12 dB | midway (1/6 octave from each) | +12.04 dB |
| All bands at +12 dB | 125 Hz to 1 kHz | +17.19 dB to +20.82 dB (3.6 dB ripple) |
| Bands alternating +12/−12 dB | a −12 dB centre | −7.76 dB |

So two adjacent faders at +12 dB give +14.7 dB at their centres and +12.0 dB
midway. A wide boost made from many
faders rises to 1.4 to 1.7 times the fader gain. Use the output trim to
compensate. The kernel does not correct the interaction.

## Latency

| System rate | Latency |
| --- | --- |
| 48 000 Hz | 0 frames |
| 96 000 Hz | 0 frames |

The IIR group delay is part of the response, not a pipeline delay.

## Stereo behaviour

Left and right use the same coefficients and the same smoothers. Each channel
has its own two state values per band. There is no cross-feed or link. A
silent channel stays silent. Mono gives the same samples as the left channel
of a stereo instance.

## Reset and warm-up

Creation sets every parameter to its default (all flat), settles every
smoother and zeroes all state. `reset` keeps the targets, jumps each smoother
to its target, redesigns each band from it and zeroes all state of both
channels. There is no hidden warm-up. A settled band decays with the time
constant `τ = 2 Q_n A / (2π f_n)`. The slowest is the 20 Hz band at +12 dB,
with τ ≈ 138 ms; its response measurements need at least 1 s of signal
warm-up. At 1 kHz and +12 dB, τ ≈ 2.7 ms, so the 50 ms warm-up of the
vectors is more than 18 τ.

## Vector tolerances

Vectors are in `spec/vectors/graphic_eq.cbor`. All checks apply at both rates.

| Check | Stimulus and points | Required result |
| --- | --- | --- |
| Flat transparency | Defaults; all stimuli; any block size | PC output equals the input bit for bit. Other implementations: absolute error ≤ 2e-6 per sample. |
| Shaped points | `smile` (bands 1–7 and 28–31 at +6 dB, 8–11 at +3 dB, 21–24 at −3 dB) and `alternate_plus12_minus12` (odd bands +12 dB, even bands −12 dB, output −6 dB); impulse and sine | Per sample: `abs(e) ≤ 5e-5 + 5e-5 abs(r)` |
| Settled response | Mono 0.1-amplitude sine, reset at targets, discard 50 ms, measure the next 50 ms power ratio: band 18 at +12 dB at 1 000 Hz; bands 18 and 19 at +12 dB at 1 120 Hz; band 28 at −12 dB at 10 000 Hz | +12 dB, +12.04 dB, −12 dB; error ≤ 0.05 dB |
| Automation | Band 18 at +3 dB, reset. At frame 0 set band 1 +12, band 10 −12, band 18 +6, band 31 +12 and output −6 dB; at frame `Fs/100` set band 10 to 0 and band 18 to −6. Sine sweep | Per sample: `abs(e) ≤ 5e-5 + 5e-5 abs(r)`. PC reference; the Qubit coefficient schedule agreement of eq.md applies before this is a Qubit pass/fail vector. |

The kernel tests also check: the centre series; G at the centre and G/2 at
±1/6 octave for 1 kHz and 10 kHz bands against the RBJ formula; the
interaction table above; the cascade sum rule against a rendered sine;
output trim value and ramp; block-size invariance (1, 19, 127, 1 024 frames)
with ramps on and off; mono equal to stereo left; a silent right channel;
an exact dry path after a band ramps back to 0 dB; finite output with all
bands at ±12 dB and loud noise for 3 s; and reset. For the curves: every
curve gives G at the centre for ±3 and ±12 dB, and a rendered sine one
third-octave away agrees with the response within 0.05 dB; relative to
constant Q at the same gain, the next-centre leakage of Digi-Q is lower at
3 and 12 dB, that of proportional Q is higher at 3 dB, lower at 12 dB and
equal at 6 dB, and Hybrid equals proportional Q for a boost and Digi-Q for
a cut; choosing `Constant Q` is bit-identical to the default, and a curve
set after reset gives the same output as one set before.

## Calibration cost

The settled cost grows with the number of bands that are not at 0 dB. The
worst case is all 31 bands ramping at once (a scene recall), because each
ramping band designs new coefficients every frame (one `pow` and one division
per band). Admission MUST use that cost.
