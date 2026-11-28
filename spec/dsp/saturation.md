# Valve Preamp (tone + saturation)

Status: **reference contract**, 3 October 2026. The dual stage (IDs 6 and 7) is a **draft**, 7 November 2026: PC only until Qubit adopts it. Kernel:
`crates/lambda-dsp/src/fx/saturation.rs`, `ToneSaturation`, FX wire code 9.
Operators see it as `Valve Preamp` (renamed 28 November 2026; the wire code,
IDs and keys did not change).
The requirements in [README.md](README.md) also apply.

## Purpose

The kernel is a preamp with input drive, two first-order tone shelves, symmetric
`tanh` saturation at twice the system rate, output gain and a linear wet/dry mix.
Two 65-tap polyphase half-band FIR filters perform rate conversion. The engine
MUST align other paths to its fixed 32-frame latency. This is a basic colour
effect, not a physical valve model. There is no automatic gain compensation.
At default settings, small signals pass nearly unchanged after the declared
delay; larger signals are saturated.

The **Dual** stage setting (ID 6, added 7 November 2026) is a two-stage
valve-style preamp. A second, triode-like stage follows the `tanh` stage in
the same oversampled domain: an interstage coupling high-pass, its own drive,
an asymmetric (biased) `tanh` curve that adds even harmonics, and an output
coupling high-pass. The latency does not change. In **Single** (the default)
stage two does not run, and the output is bit-identical to the kernel before
IDs 6 and 7 existed, at any stage-two drive.

## Parameters

IDs 1 to 5 and 7 are continuous; ID 6 is a choice. Values MUST be finite and
inside their ranges. An unknown parameter ID is ignored. IDs 1 through 4 retain
the initial catalogue assignments. Mix is ID 5. IDs 6 and 7 are the dual-stage
extension.

| ID | key | name | unit | min | max | default | taper | kind | smoothing |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `drive_db` | Drive | dB | 0 | 24 | 0 | linear | continuous | 20 ms, linear in dB |
| 2 | `bass_db` | Bass | dB | -12 | 12 | 0 | linear | continuous | 20 ms, linear in dB |
| 3 | `treble_db` | Treble | dB | -12 | 12 | 0 | linear | continuous | 20 ms, linear in dB |
| 4 | `output_db` | Output | dB | -24 | 12 | 0 | linear | continuous | 20 ms, linear in dB |
| 5 | `mix_percent` | Mix | % | 0 | 100 | 100 | linear | continuous | 20 ms, linear in percentage points |
| 6 | `stages` | Stages | none | 0 | 1 | 0 | linear | choice: 0 `Single Triode`, 1 `Dual Stage` (this document calls them `Single` and `Dual`) | 20 ms crossfade: the stage-two blend ramps linearly from 0 to 1 or back |
| 7 | `stage_two_drive_db` | Stage two drive | dB | 0 | 24 | 6 | linear | continuous | 20 ms, linear in dB |

The descriptors group the stages: `Stage 1` (index 1) holds ID 1, `Tone`
(index 2) IDs 2–3 and `Stage 2` (index 3) IDs 6–7. Output and mix have no
group.

Why a choice and a drive, not a drive alone: `Single` is an exact bypass, so
old shows stay bit-identical, and the drive keeps its full range in `Dual`.
At 0 dB stage-two drive the second stage still colours loud signals with
its asymmetric curve. A stage switch crossfades, so it does not click.

The bass shelf centre is fixed at **200 Hz**. The treble shelf centre is fixed at
**4000 Hz**. These are base-rate frequencies, not oversampled frequencies.
The FIR coefficients, shelf frequencies and latency are not parameters.

For each parameter, a target change starts a new ramp from its current value.
The ramp length is `R = round(0.020 * Fs)`: **960 frames at 48 kHz**, or **1920
frames at 96 kHz**. At the change, calculate
`step = (target - current) / R`. At each following base-rate frame, advance the
value by this step. On frame R, assign the target exactly instead of adding the
step. A change during a ramp starts a full new R-frame ramp. This also applies
when the requested target equals the previous target. The reference uses the
shared `Smoother`, including its binary32 rounding.

Advance each smoother once per base-rate frame, before processing either
channel. The resulting coefficients and gains apply to both channels. Do not
advance smoothers separately for the two oversampled phases. Shelf coefficients
are redesigned from the current ramped dB value each frame during a tone ramp;
they are not interpolated directly. The ramp does not clear filter history.

## Signal flow

For channel c and base-rate frame n:

1. Keep the original input `x_c[n]` in a 32-frame dry delay.
2. Multiply input by the ramped drive gain.
3. Apply the 200 Hz low shelf.
4. Apply the 4000 Hz high shelf.
5. Insert one zero between samples; interpolate with `2 * h` at `2 * Fs`.
6. Apply `tanh` independently to every oversampled value.
   In `Dual` (blend above 0), pass each value through stage two, even phase
   first, then odd phase (see "Stage two").
7. Filter with `h` at `2 * Fs`; retain high-rate frames **2n**, not 2n+1.
8. Multiply the decimated wet signal by the current output gain.
9. Mix it with the delayed original input using the current linear mix.

Output gain affects only the wet path. Drive and tone do not affect the dry
path. A 0% mix returns exactly the delayed input, except for the subnormal flush.
The wet path still processes at 0% mix, so it has valid history when mix rises.
The kernel has no detector or dynamics meter. `gain_reduction_db()` returns 0.

## Equations

### Numeric rules

`Fs` is 48000 or 96000 Hz. `n` indexes base-rate frames; `m` indexes frames at
`2 * Fs`. Histories at negative indexes are zero after creation or reset.
Samples, recursive state, gains, parameter ramps, FIR products and FIR sums are
binary32 (`f32`) in the CPU reference. Shelf coefficients are calculated in
binary64 and rounded once to binary32. There is no intermediate hard clipping.
The input convention is nominal full scale +/-1; the final output can exceed
that range because output gain and FIR ringing can increase peaks.

Define the state flush:

```text
F(v) = 0, if abs(v) < 1e-20
       v, otherwise
```

Flush each shelf output and its new recursive state, each stored dry sample,
and each stored saturated high-rate sample. The interpolation input history
stores the flushed high-shelf output. Flush each final output sample. Do not
flush partial FIR sums. Apply these rules per sample, not once per block.

### Drive and output gain

For current smoothed values D and O in dB:

```text
g_drive = 10^(D / 20)
g_output = 10^(O / 20)
x_driven[n] = g_drive[n] * x[n]
```

There is no drive compensation. In particular, D = 0 does not disable the
saturation curve. The output gain is applied after decimation, using O at the
current output frame n.

### First-order shelves

For one shelf, let `B` be its current gain in dB, `G = 10^(B / 20)`,
`A = sqrt(G)` and `K = tan(pi * f0 / Fs)`. All these coefficient calculations
are binary64. Both shelves use the transfer function

```text
H(z) = (b0 + b1 * z^-1) / (1 + a1 * z^-1)
```

For the **low shelf**, `f0 = 200`:

```text
a0 = 1 + K / A
b0 = ( 1 + A*K) / a0
b1 = (-1 + A*K) / a0
a1 = (-1 + K/A) / a0
```

Its DC gain is G, its Nyquist gain is 1, and its gain at f0 is A.

For the **high shelf**, `f0 = 4000`:

```text
a0 = 1 + A*K
b0 = ( G + A*K) / a0
b1 = (-G + A*K) / a0
a1 = (-1 + A*K) / a0
```

Its DC gain is 1, its Nyquist gain is G, and its gain at f0 is A.
These first-order shelves have a 6 dB/octave transition. At B = 0,
`b0 = 1` and `b1 = a1`, so a shelf with zero state is exactly transparent.
They are not RBJ second-order shelves.

Each shelf has its own transposed direct-form-II state s. Its per-frame update
is, in this order:

```text
y = F(b0*x + s)
s = F(b1*x - a1*y)
```

For checking magnitude at a fixed gain, let
`u = tan(pi * f / Fs) / tan(pi * f0 / Fs)`. Then

```text
abs(H_low(f))^2  = (u^2 + G) / (u^2 + 1/G)
abs(H_high(f))^2 = (G^2*u^2 + G) / (u^2 + G)
```

The two shelf magnitudes multiply. Their pole is `p = -a1`, inside the unit
circle for every allowed setting. At a fixed setting, the recursive decay time
constant is precisely `tau_ms = -1000 / (Fs * ln(abs(p)))`, using the stored a1.
There is no separate tone envelope or attack/release time constant.

### Half-band FIR coefficients

Both rate converters use the same symmetric 65-tap FIR h, indexed 0 through 64.
Its midpoint is 32. Its cutoff is `Fs / 2`, at one quarter of the high rate.
All even-index coefficients are zero, except `h[32] = 0.5`.
Define `q[j] = h[2*j+1]`, j = 0 through 31.

The design recipe is a Blackman-windowed ideal half-band:

```text
w[i] = 0.42 - 0.5*cos(2*pi*i/64) + 0.08*cos(4*pi*i/64)
r[i] = w[i] * sin(pi*(i-32)/2) / (pi*(i-32)), for odd i
q[j] = r[2*j+1] * (0.5 / sum(r[2*k+1], k=0..31))
```

Design in binary64, enforce symmetry, then round to binary32. Normalise the
odd phase only; do not normalise the centre tap. The following values are the
**normative reference coefficients**, rounded to binary32 when parsed.
The other half is `q[31-j] = q[j]` for j = 0 through 15.

| j | q[j] |
| --- | --- |
| 0 | -8.937776e-6 |
| 1 | 8.832842e-5 |
| 2 | -2.7686582e-4 |
| 3 | 6.2517554e-4 |
| 4 | -1.2067357e-3 |
| 5 | 2.1198476e-3 |
| 6 | -3.4902943e-3 |
| 7 | 5.477246e-3 |
| 8 | -8.287499e-3 |
| 9 | 1.2208809e-2 |
| 10 | -1.7687682e-2 |
| 11 | 2.5520574e-2 |
| 12 | -3.7383158e-2 |
| 13 | 5.763898e-2 |
| 14 | -1.0238665e-1 |
| 15 | 3.1704888e-1 |

### Polyphase interpolation and decimation

Let t[n] be the tone output, u[m] the interpolated signal and v[m] the saturated
signal. The zero-stuffed signal is `z[2n] = t[n]`, `z[2n+1] = 0`.
Interpolation is `u[m] = 2 * sum(h[i] * z[m-i], i=0..64)`. Equivalently:

```text
u[2n]   = t[n-16]
u[2n+1] = 2 * sum(q[j] * t[n-j], j=0..31)
v[m]    = F(tanh(u[m]))
```

Use the zero-initialised tone history for negative n. Evaluate the odd-phase
sum as `S(x)` with `x[j] = t[n-j]` (see "Folded odd-phase sum"), then multiply
by 2.

The saturation is symmetric:

```text
tanh(a) = (exp(2*a) - 1) / (exp(2*a) + 1)
```

This equation specifies the curve, not a required evaluation method; the
reference uses `f32::tanh`, which is stable at large magnitudes. The slope at
zero is 1 and the asymptotes are +/-1. There is no threshold parameter. For a
centred sine, the ideal curve generates odd harmonics only. An RTL lookup
table or approximation MAY be used if its outputs meet the vector tolerances.

Decimation filters v and keeps the **even** high-rate phase:

```text
wet[n] = sum(h[i] * v[2n-i], i=0..64)
       = 0.5 * v[2(n-16)]
         + sum(q[j] * v[2(n-j-1)+1], j=0..31)
```

Evaluate it as `wet[n] = 0.5 * v[2(n-16)] + S(x)` with
`x[j] = v[2(n-j-1)+1]`: first the folded odd sum, then one addition of the
centre-tap product. The current odd sample v[2n+1] is for future frames; it
MUST NOT be used in wet[n]. No extra gain factor is applied on decimation.

### Folded odd-phase sum

Both rate converters evaluate `sum(q[j] * x[j], j=0..31)` in one fixed order,
`S(x)`. It uses the symmetry `q[31-j] = q[j]`: each pair of taps shares one
product, and four independent lanes shorten the dependency chain.

```text
p[j]  = x[j] + x[31-j]                          // j = 0..15
a[l]  = 0;  for i = 0..3: a[l] = a[l] + p[4*i+l] * q[4*i+l]   // l = 0..3
S(x)  = (a[0] + a[1]) + (a[2] + a[3])
```

Every operation is one binary32 addition or multiplication, rounded on its
own: no fused multiply-add, no wider accumulator and no other association.
Each lane adds its pairs in increasing i. This order is normative; it is
the same for every frame, channel and block size. A different order gives
results that differ by a few ulps and is not bit-exact with the reference
vectors.

### Stage two

Stage two runs at `2 * Fs` on each saturated value `v[m] = F(tanh(u[m]))`,
in high-rate order: at base frame n, first `v[2(n-16)]`, then `v[2(n-16)+1]`.
Its constants are fixed for the rate. `K` and the coefficients are designed
in binary64 and rounded once to binary32:

```text
K   = tan(pi * 10 / (2 * Fs))        coupling corner 10 Hz at the high rate
c0  = 1 / (1 + K)
c1  = (K - 1) / (K + 1)
B   = 0.25 (binary32)                bias
t_B = tanh(B), evaluated in binary32, so that zero input gives exactly 0
k_B = 1 / (1 - t_B^2), in binary64 from t_B, rounded to binary32
```

Each coupling high-pass is first order, `H(z) = c0 (1 - z^-1) / (1 + c1 z^-1)`,
in transposed direct form II with one state s, in this order:

```text
y = F(c0*x + s)
s = F(-c0*x - c1*y)
```

There are two of them per channel, with separate states: interstage (`s_i`)
and output (`s_o`). With the current stage-two gain `g2 = 10^(D2/20)` and
blend `beta`, for each high-rate value v:

```text
a = HP_i(v)
c = (tanh(g2*a + B) - t_B) * k_B
o = HP_o(c)
v' = F(v + beta * (o - v))
```

`v'` replaces v in the decimator history. The curve has slope 1 at 0, a
positive limit `(1 - t_B) k_B ≈ 0.803` and a negative limit
`(-1 - t_B) k_B ≈ -1.324`. For small a it is `a - t_B a^2 + ...`, so a sine
gains a 2nd harmonic. The output high-pass removes the DC that the asymmetry
makes. Each high-pass is -3 dB at 10 Hz; the two together are about -0.34 dB
at 50 Hz. Small signals at 0 dB stage-two drive keep unity gain in the
passband.

`beta` is the stage blend: a smoother at 0 (Single) or 1 (Dual), with the
20 ms ramp. A set value of 1 or more targets 1; a lower value targets 0. When
`beta` is exactly 0, stage two does not run and both states are set to 0, so
the output is the single-stage output bit for bit. Stage-two drive and the
blend are advanced once per base-rate frame, with the other smoothers; both
phases of a frame use the same values. During a drive ramp `g2` is
recomputed each frame from the ramped dB value.

### Wet/dry mix

For current smoothed mix P in percent:

```text
M[n] = P[n] / 100
dry[n] = F(x[n-32])
y[n] = F((1-M[n])*dry[n] + M[n]*g_output[n]*wet[n])
```

This is a linear mix, not an equal-power mix. Output and mix controls use the
current base-rate frame n, not the frame index of the delayed input.

## Latency

| System rate | Interpolation delay | Decimation delay | Reported total | Time |
| --- | --- | --- | --- | --- |
| 48000 Hz | 32 high-rate frames = 16 base-rate frames | 32 high-rate frames = 16 base-rate frames | **32 base-rate frames** | 0.6666666667 ms |
| 96000 Hz | 32 high-rate frames = 16 base-rate frames | 32 high-rate frames = 16 base-rate frames | **32 base-rate frames** | 0.3333333333 ms |

Each symmetric FIR has a group delay `(65-1)/2 = 32` at the high rate. Their
sum is 64 high-rate frames, exactly 32 base-rate frames. The dry delay is
exactly 32 base-rate frames. Latency MUST NOT change with drive, tone, output,
mix, stages, stage-two drive, width or block size. Stage two runs inside the
oversampled domain and adds no delay. The host engine's one-block latency is separate.

At flat tone and small amplitude, the wet impulse response peaks at frame 32
when the input impulse is at frame 0. This is **group delay**, not a guarantee
that the first 32 wet samples are zero: a causal linear-phase FIR has
pre-ringing before its centre. Non-flat shelves add their specified
frequency-dependent phase; they do not change the declared fixed FIR latency.

## Stereo behaviour

Left and right have independent shelf states and independent interpolation,
decimation and dry histories. They share parameter ramps and coefficients,
advanced once per base-rate frame. There is no crossfeed, linked detector or
stereo-width parameter. A stereo channel given the same input and controls as
a mono instance MUST return the same samples. Silence in one channel MUST
remain silent when the other channel has a signal.

## Reset and warm-up

Creation sets parameters to the table defaults. Creation and `reset` zero all
shelf states, all four histories per channel, the history cursor and both
stage-two coupling states. `reset`
keeps parameter targets, jumps each smoother to its target and redesigns the
shelves at those targets. It does not wait for a ramp. Reset output is identical
to a newly created instance with the same targets applied and then reset.

For flat tone and settled parameters, the FIR pair has at most 64 base-rate
frames of history. The 32-frame dry history fills sooner. In `Dual`, the
10 Hz coupling high-passes add an exponential tail with a time constant of
about 16 ms; a DC step decays below 1e-5 within 1 s. A constant input has
reached its steady output by frame 64, apart from binary32 rounding. Non-flat
shelves have exponentially decaying history as specified by their pole.

Frequency, distortion and tone measurements MUST discard **4096 base-rate
frames** after starting a sustained stimulus at settled parameters, at either
system rate. If parameters were ramped, first finish the ramp, then discard
4096 frames. This is a measurement warm-up, not added kernel latency. Impulse,
reset and automation vectors MUST include the initial transient; no warm-up
samples are omitted from their sample-by-sample comparisons.

All histories are fixed inline arrays. Creation, processing, parameter updates
and reset allocate no heap memory. They do not lock, perform I/O or block.
Sample updates and controls MUST be independent of block boundaries.

## Vector tolerances

Use both rates and both widths, unless a row names one rate. All unlisted
parameters use their defaults. Set controls and reset before a steady-state
vector; use live `set_param` calls only for the automation vector. Reference
input samples are the actual binary32 vector samples. These tolerances apply
to the Qubit implementation; exact binary32 identity is not required between
CPU and FPGA.

For general vector agreement, let `e[n] = y_qubit[n] - y_ref[n]`. Include one
24-bit input-referred step, amplified by the largest small-signal wet-path gain
in the vector:

```text
g_drive_max = max_n(g_drive[n]) * g2_max
g_output_max = max_n(g_output[n])
g_shelf_max = max_(n,f)(abs(H_low(f,n) * H_high(f,n))), 0 <= f <= Fs/2
q_gain = 2^-23 * g_drive_max * g_output_max * g_shelf_max
```

Here `g2_max` is the largest stage-two gain `10^(D2/20)` in the vector when
the stages setting is `Dual`, and 1 in `Single`. Use the shelf magnitude
formulas above, including their DC and Nyquist limits.
For automation, include every ramped setting in these maxima. The allowance
uses full wet gain even at a partial mix and ignores `tanh` compression; it is
conservative in the small-signal region. It allows Qubit to quantise inputs or
shelf state without requiring binary32 identity. It does not change the CPU
regression tolerances.

For spectra, after the specified warm-up use a coherent **0.1 second** window:
4800 frames at 48 kHz, 9600 at 96 kHz. Do not window it further. For a named
frequency f, calculate peak amplitude by complex projection:

```text
A(f) = (2/N) * abs(sum(y[k] * exp(-i*2*pi*f*k/Fs), k=0..N-1))
```

| Check | Stimulus and settings | Required result |
| --- | --- | --- |
| General vector agreement | Impulses, steps, sines and bounded multitone inputs with peak magnitude <= 1; drive 0/12/24 dB, tone -12/0/+12 dB, output -24/0/+12 dB, mix 0/37/100% | Every sample meets `abs(e[n]) <= 2e-5 + 2e-3*abs(y_ref[n]) + q_gain`. Also, `RMS(e) <= 5e-6 + 2e-3*RMS(y_ref) + q_gain`. Include start-up samples in both checks. |
| Latency | Impulse of amplitude 1e-4 at frame 0, flat tone, mix 100% and 0%; include 128 output frames | Largest absolute response sample at **frame 32 exactly**. At 0% mix, only frame 32 is nonzero; it equals the input within the implementation's sample resolution. |
| Small-signal passband | Sine, peak amplitude 1e-4, drive 0, flat tone, output 0, mix 100%; at 48 kHz test 50/200/1000/4000/10000/18000/20000 Hz; at 96 kHz multiply these frequencies by 2 | `20*log10(A(f)/1e-4)` is inside **+/-0.1 dB**. The guaranteed passband extends through `5*Fs/12`: 20 kHz or 40 kHz. The transition to Nyquist is not guaranteed flat. |
| Tone curve | Sine, peak 1e-4; bass/treble pairs (+12,-12) and (-12,+12) dB, at 50/200/1000/4000/16000 Hz | Magnitude agrees with the product of the bilinear shelf formulas within **0.03 dB**. |
| Static saturation, output and mix | Constant input -1/-0.5/-0.125/0/+0.125/+0.5/+1; flat tone, drive 0/24 dB, output +12 dB, mix 0/37/100% | After 128 frames, output agrees with `(1-M)*x + M*10^(12/20)*tanh(x*10^(D/20))` within **2e-5** absolute. CPU regression tolerance is 2e-6. |
| Distortion versus drive | 1 kHz sine, peak 0.125; drive 0/12/24 dB, flat tone, output 0, mix 100% | Define `THD_3,5,7 = sqrt(A(3f)^2+A(5f)^2+A(7f)^2)/A(f)`. Each drive increase more than doubles this value. At 24 dB it exceeds 0.10. Measured harmonic amplitudes above -80 dBc agree with reference within **0.5 dB**. |
| High-frequency alias limit | **48 kHz only**: 18 kHz sine, peak **0.125** (-18.06179974 dBFS peak), drive **+24 dB**, flat tone, output 0, mix 100% | `20*log10(A(6000)/A(18000)) < -24 dBc`. This includes folded harmonics at 6 kHz and residual decimator leakage. The 6 kHz product is the only non-fundamental odd-harmonic frequency in the base-rate band for this coherent stimulus. |
| Automation and stereo isolation | Start from defaults; at frame 0 target drive +24 dB, bass +12 dB, treble -12 dB, output -6 dB and mix 37%. Left: 1730 Hz sine, peak 0.5; right: silence. Render 4096 frames with 7-frame and 1024-frame blocks and a mono instance with the same left input and control calls | CPU renders are bit-identical for both block divisions and between stereo left and mono. Qubit renders MUST be independent of block division and meet the general vector tolerance. Every ramp is still active after R-1 frames and ends exactly on its target on frame R (960/1920). Silent channel remains zero; all outputs are finite. |
| Dual-stage agreement | Impulse and 1 kHz sine (peak 0.1); drive 12 dB, `Dual`, stage-two drive 12 dB | General vector agreement, with `g2_max` in `q_gain`. |
| Dual-stage latency | Impulse of amplitude 1e-4 at frame 0, flat tone, mix 100%, `Dual` | Largest absolute response sample at **frame 32 exactly**. |
| Dual-stage harmonics | 1 kHz sine, peak 0.125; drive 12 dB, `Dual`, stage-two drive 12 dB; flat tone, output 0, mix 100% | `A(1000)`, `A(2000)`, `A(3000)`, `A(4000)` agree with the reference within **0.5 dB** (above -80 dBc). Kernel test, sine peak 0.25: `A(2f)/A(f)` is below 1e-4 in `Single` and above 0.03 in `Dual`. |
| Dual-stage DC and small signal | Kernel test: constant 0.5 for 1 s at stage-two drive 24 dB; 1 kHz sine at 1e-4, stage-two drive 0 dB | Final output below 1e-5 in magnitude. Small-signal gain within ±0.01 dB. |
| Single is exact | Kernel test: drive 12 dB; `Single` with stage-two drive 24 dB against the defaults of IDs 6 and 7 | Bit-identical outputs. |
| Reset during automation | Process nonzero audio, change all targets, process 173 frames, then reset | Signal history is zero; parameters are at their targets, with no remaining ramp. Subsequent output matches a fresh reset instance at those targets. CPU outputs are bit-identical; Qubit uses the general vector tolerance. |

The alias limit is a bound for the named input level and drive, not an
alias-free claim for every signal. The driven 18 kHz peak in that test is about
1.981, so the curve is strongly nonlinear. At larger peaks or with tone boost,
`tanh` produces stronger high-order harmonics and alias products can exceed
this bound. A 2x downsampler cannot remove harmonics that have already folded
into its passband at the high rate. Do not silently substitute a different
curve or a larger oversampling factor: either would change these vectors and,
for a different FIR, the latency contract.
