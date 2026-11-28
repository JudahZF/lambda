# Inductor 73 (console EQ)

Status: **draft, PC only**, 7 November 2026. Kernel:
`crates/lambda-dsp/src/fx/console_eq.rs`. FX kind: `ConsoleEq` (wire code
14). Operators see it as `Inductor 73` (renamed 28 November 2026; the wire
code, IDs and keys did not change). This follows the conventions and
real-time rules in [README.md](README.md). Qubit does not run this kind
yet.

## Purpose

`ConsoleEq` is a British console-style channel EQ of the inductor family:
stepped band frequencies, broad musical curves and a transformer stage. It
has a stepped 18 dB/oct high-pass, a stepped low shelf, a stepped mid bell
with proportional Q and a High Q switch, a fixed 12 kHz high shelf, a
level-compensated, 2x oversampled transformer drive and an output trim. It
does not emulate a particular product. The latency is fixed at 32 frames for
every setting. At its defaults the kernel is flat and its output is the input
delayed by exactly 32 frames.

## Parameters

The caller MUST pass finite values in the descriptor range. Choice and toggle
values MUST be whole numbers. Unknown IDs have no effect.

| ID | Key | Name | Unit | Min | Max | Default | Taper | Kind | Smoothing |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `high_pass` | High-pass | none | 0 | 4 | 0 | linear | choice: 0 Off, 1 50 Hz, 2 80 Hz, 3 160 Hz, 4 300 Hz | 20 ms: corner in linear Hz, on weight E linear |
| 2 | `low_freq` | Low frequency | none | 0 | 4 | 3 | linear | choice: 0 Off, 1 35 Hz, 2 60 Hz, 3 110 Hz, 4 220 Hz | 20 ms: frequency in linear Hz, on weight W_L linear |
| 3 | `low_gain_db` | Low gain | dB | −16 | +16 | 0 | linear | continuous | 20 ms, linear dB |
| 4 | `mid_freq` | Mid frequency | none | 0 | 5 | 2 | linear | choice: 0 360 Hz, 1 700 Hz, 2 1.6 kHz, 3 3.2 kHz, 4 4.8 kHz, 5 7.2 kHz | 20 ms, linear Hz |
| 5 | `mid_gain_db` | Mid gain | dB | −18 | +18 | 0 | linear | continuous | 20 ms, linear dB |
| 6 | `mid_high_q` | Mid high Q | none | 0 | 1 | 0 | linear | toggle | 20 ms, linear weight H |
| 7 | `high_gain_db` | High gain | dB | −16 | +16 | 0 | linear | continuous | 20 ms, linear dB |
| 8 | `drive_db` | Drive | dB | 0 | 24 | 0 | linear | continuous | 20 ms, linear dB; engage weight W_D linear |
| 9 | `output_db` | Output | dB | −12 | +12 | 0 | linear | continuous | 20 ms, linear dB |

The descriptors group the bands: `High-pass` (index 1) holds ID 1, `Low`
(index 2) IDs 2–3, `Mid` (index 3) IDs 4–6 and `High` (index 4) ID 7.
Drive and output (IDs 8–9) have no group.

All ramps use the shared `Smoother` and the exact ramp rule of
[eq.md](eq.md): `N = round(0.020 Fs)` frames, linear, the last step lands
exactly on the target, and a new target restarts a full ramp from the
current value. A choice step does not switch coefficients at once: it ramps.

Choice commands:

- `high_pass` 1..4 sets the corner target to its frequency and the E target
  to 1. `high_pass` 0 (Off) sets the E target to 0 and keeps the corner
  target. The corner starts at 80 Hz at creation.
- `low_freq` 1..4 sets the frequency target and the W_L target to 1.
  `low_freq` 0 (Off) sets the W_L target to 0 and keeps the frequency target.
- `mid_freq` sets the centre target. The mid band has no Off.
- `drive_db` sets the drive target D and the engage target: W_D → 1 if
  D > 0, else W_D → 0.

E, W_L, H and W_D are clamped to `[0, 1]` where they are used.

## Signal flow

Per channel, in this order:

1. High-pass (third-order Butterworth).
2. Low shelf.
3. Mid bell.
4. High shelf (12 kHz).
5. Transformer stage: 2x oversampled soft saturation, crossfaded with a
   32-frame dry delay. This stage always runs.
6. Output trim.

Stages 1–4 each process the whole block before the next stage starts. This
gives the same samples as frame-by-frame processing, because each stage
depends only on its own smoothers and state. In a stage, the smoothers
advance once per frame; when any of them is ramping at the start of a frame,
the stage designs new coefficients from the new values for that frame.

**Skip rule.** A band (stages 2–4) is flat when its effective gain is exactly
0 dB. The high-pass is flat when E is exactly 0. A flat stage whose smoothers
are all settled is skipped: samples pass unchanged and its state is not
updated. On the frame where a stage settles flat, it zeroes its state for
both channels after it processes that frame. So an Off stage costs nothing,
and a stage that turns on again starts from zero state with its weight or
gain ramping from zero, which is click-free.

## Equations

### Numbers

Stages 1–4 follow [eq.md](eq.md): coefficients, state and arithmetic in
binary64; input promoted from binary32; each stage output rounded to
binary32 and flushed (`abs(y) < 1e-20` becomes +0). Recursive state is
flushed every frame with the binary64 version of the same floor. The
transformer stage follows [saturation.md](saturation.md): binary32 samples,
FIR sums and gains. The prewarp is `g0 = tan(π min(f, 0.49 Fs) / Fs)` with
the smoothed frequency f.

### High-pass

A TPT one-pole high-pass, then the shared TPT SVF section of eq.md as a
high-pass with Q = 1. Together they are a third-order Butterworth high-pass
(poles of `(s + 1)(s² + s + 1)`). For the smoothed corner f:

```text
g = g0
G1 = g / (1 + g)
one-pole, state s:   v = (x − s) G1
                     lp = v + s
                     s ← flush(lp + v)
                     h1 = x − lp
SVF section:         g, k = 1, mix [1, −1, −1] (eq.md HpLp design with M = 0)
                     h3 = SVF(h1)
y = x + E (h3 − x)
```

The settled magnitude for `r = tan(π f_probe / Fs) / tan(π f / Fs)` is
`−10 log10(1 + r^(−6))`: −3.0103 dB at the corner and about −18 dB per
octave below it.

### Low and high shelves

Each shelf is the **Low shelf** or **High shelf** row of the eq.md band
design. The low shelf uses the smoothed frequency; the high shelf uses
f = 12 000 Hz. The effective gain and the Q law are:

```text
G_low  = G_L · W_L         (G_L is low_gain_db)
G_high = G_H               (G_H is high_gain_db)
Q_shelf(G) = 0.7 + 0.3 |G| / 16
A = 10^(G / 40)            (A = 1 exactly when G = 0)
```

The shelf frequency is the half-gain (G/2 dB) point, as in eq.md. The Q
rises from 0.7 at 0 dB to 1.0 at ±16 dB. Above 0.707 a shelf overshoots by
the same amount on both sides of its corner. For a low-shelf boost, the
response rises above G below the corner and dips below 0 dB above it. This
is the inductor-shelf "bump".

| Shelf gain | Q | Overshoot |
| --- | --- | --- |
| ±8 dB | 0.85 | 0.19 dB |
| ±16 dB | 1.00 | 0.94 dB |

### Mid bell

The **Bell** row of the eq.md band design, with the smoothed centre f, gain
G_M (`mid_gain_db`) and the proportional-Q law:

```text
Q_mid = 0.7 (1 + H) (1 + |G_M| / 18)
A = 10^(G_M / 40)          (A = 1 exactly when G_M = 0)
k = 1 / (Q_mid A)
```

The Q grows with the gain, so small settings are broad and large ones are
focused, as on inductor console EQs. Cut and boost are reciprocal at the same
|G_M|. High Q doubles the Q at every gain. The bandwidth between the
half-gain points is `BW = (2 / ln 2) asinh(1 / (2Q))` octaves (analog
prototype; the bilinear warp narrows bands near Nyquist):

| | 0 dB | ±6 dB | ±12 dB | ±18 dB |
| --- | --- | --- | --- | --- |
| Q, High Q off | 0.700 | 0.933 | 1.167 | 1.400 |
| Bandwidth, High Q off (octaves) | 1.92 | 1.48 | 1.20 | 1.01 |
| Q, High Q on | 1.400 | 1.867 | 2.333 | 2.800 |
| Bandwidth, High Q on (octaves) | 1.01 | 0.76 | 0.61 | 0.51 |

### Transformer stage

The stage is the `ToneSaturation` channel of [saturation.md](saturation.md)
with flat shelves, a level-compensating drive and the engage weight as its
mix. For the smoothed drive D in dB:

```text
c = max(10^(D / 20) − 1, 0.001)        (binary32; the core sensitivity)
t[n] = c · x[n]                         (x is the high-shelf output)
u, v, wet: as in saturation.md, with v[m] = flush(tanh(u[m]))
dry[n] = flush(x[n − 32])
y[n] = flush((1 − W_D) dry[n] + W_D (1 / c) wet[n])
```

The flat shelves of saturation.md are exact: the reference passes their
coefficients `b0 = 1, b1 = 0, a1 = 0`. The FIR is the 65-tap half-band of
saturation.md with the same normative coefficients and sum order: the folded
odd-phase sum `S` ("Folded odd-phase sum"), with the decimator's centre-tap
product added after `S`.

The wet path is `tanh(c x) / c`, so its small-signal gain is 1 at every
drive: drive changes the colour, not the level of quiet signals. A sine of
peak a is compressed above about `a = 1 / c`; the output never exceeds
`1 / c` (before FIR ringing and the trim). The curve is symmetric, so it adds
odd harmonics only. It does not model hysteresis or frequency-dependent core
saturation.

| Drive | c | Ceiling 1/c |
| --- | --- | --- |
| 0 dB | 0.001 (stage dry, W_D = 0) | — |
| 6 dB | 0.995 | −0.04 dBFS |
| 12 dB | 2.981 | −9.49 dBFS |
| 24 dB | 14.849 | −23.43 dBFS |

At D = 0 the engage weight is 0, so `y[n] = dry[n]` exactly. The floor
0.001 keeps `1 / c` finite while the stage is dry or ramping. A drive ramp
from 0 starts the wet path with c near 0.001, where `tanh(c x) / c` differs
from x by less than `c² x³ / 3` (3.3e-7 for |x| ≤ 1). The upsampler and the
decimator run at every drive, so their histories are always current.

### Output trim

If the trim smoother is settled at exactly 0 dB, the trim is skipped.
Otherwise `y ← flush(y · 10^(T / 20))`, with the gain in binary32 and T the
smoothed trim at the current frame.

### What is bit-exact

- At the defaults (or any setting with all gains 0 dB, the high-pass Off and
  the drive at 0 dB, settled), the output is exactly `x[n − 32]`, except that
  inputs with `abs(x) < 1e-20` (including −0) come out as +0. The first 32
  output frames after creation or reset are +0.
- With drive above 0 dB the transformer is engaged and the output is the
  oversampled wet path. That path is not bit-exact even at small signal: the
  half-band FIR has a small passband ripple (within 0.1 dB up to 20 kHz at
  48 kHz) and rolls off above that (see saturation.md).
- A flat band or an Off high-pass adds no rounding: it is skipped.

## Latency

| System rate | Latency |
| --- | --- |
| 48 000 Hz | 32 frames (0.667 ms) |
| 96 000 Hz | 32 frames (0.333 ms) |

The latency is the FIR group delay of the transformer stage (16 + 16
base-rate frames) and the equal dry delay. It does not depend on any
parameter: the stage runs at every drive, and the dry path has the same
delay. EQ phase is part of the response, not latency.

## Stereo behaviour

Left and right have independent filter states and independent transformer
histories. They share the smoothers and coefficients. There is no cross-feed
or link. A silent channel stays silent. Mono gives the same samples as the
left channel of a stereo instance.

## Reset and warm-up

Creation sets every parameter to its default, settles every smoother and
zeroes all state. `reset` keeps the targets, jumps each smoother to its
target, redesigns every stage from it, zeroes all filter state and all
transformer histories. Reset output equals that of a new instance with the
same targets, set and reset.

Settled-response measurements need the band warm-up and the 32-frame
latency: discard at least 50 ms after reset for the bands at 160 Hz and
above. The slowest settled pole is the 35 Hz low shelf at +16 dB (Q = 1); its
measurements need 1 s. Spectrum measurements of the transformer discard 4096
frames, as in saturation.md.

## Vector tolerances

Vectors are in `spec/vectors/console_eq.cbor`. All checks apply at both rates;
response and spectrum cases are mono only.

| Check | Stimulus and points | Required result |
| --- | --- | --- |
| Flat delayed transparency | Defaults; all stimuli | PC output equals the input delayed by 32 frames, bit for bit apart from the flush. Other implementations: absolute error ≤ 2e-6 per sample. |
| Linear points | `full_boost_high_q` (low 60 Hz +16, mid 1.6 kHz +18 High Q, high +16, output −12) and `full_cut_high_pass_300` (high-pass 300 Hz, low 220 Hz −16, mid 360 Hz −18, high −16); impulse and sine | Per sample: `abs(e) ≤ 2e-5 + 2e-5 abs(r)` |
| Driven points | `vocal_drive6` (high-pass 80 Hz, low 110 Hz −3, mid 3.2 kHz +4, high +3, drive 6) and `drive24_output6` (drive 24, output +6); impulse and sine | As saturation.md: per sample `abs(e) ≤ 2e-5 + q + 2e-3 abs(r)` and per plane `RMS(e) ≤ 5e-6 + q + 2e-3 RMS(r)`, with `q = 2^-23 · 10^((B + 2) / 20)` and B the sum of the positive initial gains of the case in dB (low, mid, high, output). The 2 dB covers shelf overshoot. |
| Latency | 1e-4 impulse at frame 0, drive 0 and 24 dB | Largest output at frame 32; a silent right channel stays silent. |
| Settled response | Mono 0.1-amplitude sine, reset at targets, discard 50 ms, measure the next 50 ms power ratio: mid 1.6 kHz +12 dB at 1 600 Hz; mid 3.2 kHz −12 dB High Q at 3 200 Hz; high-pass 160 Hz at 160 Hz; high +16 dB at 12 000 Hz | +12 dB, −12 dB, −3.0103 dB, +8 dB; error ≤ 0.05 dB |
| Drive spectrum | Mono 0.25-peak 1 kHz sine, drive 6, 12 and 24 dB; discard 4096 frames, measure 0.1 s | Amplitudes at 1, 3, 5 and 7 kHz within 0.5 dB of the reference, as saturation.md. Harmonics below −80 dBc are exempt. |
| Automation | Mid +3 dB, drive 3 dB, reset. At frame 0 set high-pass 80 Hz, low 35 Hz +10, mid 4.8 kHz −8 High Q, high +6, drive 12, output −3; at `Fs/100` set low Off, mid 360 Hz, drive 0. Sine sweep | The driven-point bounds. PC reference; the Qubit coefficient schedule agreement of eq.md applies before this is a Qubit pass/fail vector. |

The kernel tests also check: exact delayed transparency at the defaults for
any block split; the mid bell against an RBJ bell with the Q law for all six
centres; both shelves against RBJ shelves with the Q law, and low shelf Off;
the third-order Butterworth formula for all four corners; unity small-signal
gain at drive 0, 12 and 24 dB; a latency of 32 at every drive; a third
harmonic that rises with drive and no even harmonics; block-size invariance
(1, 19, 127, 1 024 frames) under automation of every parameter; mono equal
to stereo left; a silent right channel; the exact delayed dry path after all
stages ramp back to flat; finite, bounded output at all extremes with loud
noise for 3 s; and reset.

## Calibration cost

The transformer stage runs at every setting: two folded 32-tap FIR sums (16
multiplies each) and two `tanh` per channel and frame. The worst case is
every stage active and ramping (one `tan`, `pow` and division per band per
frame). Admission MUST use that cost.
