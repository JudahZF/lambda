# Enhancers: transient shaper and bass enhancer

Status: **draft, PC only**, 7 November 2026. Kernels in
`crates/lambda-dsp/src/fx/enhancer/`: `TransientShaper` (FX wire code 19,
`transient.rs`) and `BassEnhancer` (FX wire code 26, `bass.rs`; operators
see it as `Sub Synth`, renamed 28 November 2026). Qubit does
not run these kinds yet. The requirements in [README.md](README.md) also
apply.

Both kernels have zero latency and are exact at their defaults: the output
bits equal the input bits.

## Transient shaper

### Purpose

The transient shaper changes the level of note onsets (attack) and of note
tails (sustain) without a threshold. Three peak followers watch the signal.
The ratio of two followers, not their level, sets the gain, so the kernel
acts the same on a quiet and a loud source. A positive attack makes drums
punchier; a negative attack softens them. A positive sustain raises the
room and the decay; a negative sustain tightens it.

### Parameters

| ID | key | name | unit | min | max | default | taper | kind | smoothing |
| --- | --- | --- | --- | ---: | ---: | ---: | --- | --- | --- |
| 1 | `attack_db` | Attack | dB | -24 | 24 | 0 | linear | continuous | 20 ms, linear in dB |
| 2 | `sustain_db` | Sustain | dB | -24 | 24 | 0 | linear | continuous | 20 ms, linear in dB |
| 3 | `attack_time_ms` | Attack time | ms | 1 | 100 | 15 | log | continuous | none: the new coefficient applies from the next frame |
| 4 | `output_db` | Output | dB | -24 | 12 | 0 | linear | continuous | 20 ms, linear in dB |
| 5 | `mix_percent` | Mix | % | 0 | 100 | 100 | linear | continuous | 20 ms, linear in percent |

Ramps use the shared `Smoother`: `R = round(0.020 * Fs)` frames (960 at
48 kHz, 1920 at 96 kHz), one step per frame, and the last frame assigns the
target. All smoothers advance once per frame, before the channels are
processed. During an output ramp, `g_out = 10^(O/20)` is computed from the
ramped dB value each frame. A change of attack time does not clear the
followers.

### Signal flow

1. Detector: `d[n] = max_c abs(x_c[n])` over the channels (mono: `abs(x)`).
2. Fast follower `f` on `d`.
3. Window follower `w` on `f` (slow rise, fast fall).
4. Hold follower `h` on `f` (fast rise, slow fall).
5. Shape gain in dB from the ratios `w/f` (attack) and `f/h` (sustain).
6. One gain per frame, with output gain and mix, multiplies every channel.

### Equations

All values are binary32 unless the text says binary64. `F(v)` is the
subnormal flush of [README.md](README.md): 0 if `abs(v) < 1e-20`, else `v`.

One-pole coefficient for a time constant `tau` in ms, designed in binary64
and rounded once to binary32:

```text
alpha(tau) = 1 - exp(-1000 / (tau * Fs))
```

A peak follower with state `p`, input `u` and coefficients `up`, `down`:

```text
a = up,   if u > p
    down, otherwise
p = F(p + a * (u - p))
```

The fixed time constants are 0.1 ms (fast rise), 50 ms (fast fall) and
500 ms (hold fall). `T` is `attack_time_ms`. For each frame, in this order:

```text
f = follow(f, d, alpha(0.1), alpha(50))
w = follow(w, f, alpha(T),   alpha(50))
h = follow(h, f, alpha(0.1), alpha(500))
```

The window and hold followers take the new `f` of the same frame. Since `w`
rises more slowly than `f` and `h` falls more slowly than `f`, `w <= f <= h`
in exact arithmetic. Define the shortfall, which clamps rounding:

```text
s(lo, hi) = 1 - min(lo / hi, 1), if hi > 0
            0,                    otherwise
```

With the current smoothed attack `A`, sustain `S` (dB), output gain
`g_out` and mix `M = P / 100`:

```text
G_dB = A * s(w, f) + S * s(f, h)
g    = (1 - M) + M * g_out * 10^(G_dB / 20)
y_c  = x_c * g
```

`10^(x/20)` in the per-sample path is `fast_db_to_gain` (`math.rs` degree-5
minimax polynomial, exact at `0 dB -> 1.0`). At the defaults, `G_dB` is
±0, so `g = 0 + 1 * 1 * 1 = 1` and `y_c = x_c` bit for bit.

Behaviour, for checking:

- **Level independence.** Each follower is positively homogeneous: scaling
  `d` by `c > 0` scales `f`, `w` and `h` by `c`. The ratios and `G_dB` do
  not change. This holds down to the flush floor.
- **Onset.** On a step from silence, `f` settles in well under 1 ms, then
  `s(w, f)` is close to `exp(-t / T)`. The attack gain starts near `A` dB
  and decays with time constant `T`: about `A / e` dB after one attack
  time.
- **Sustain.** When the level falls, `h` falls with 500 ms and `f` with at
  most 50 ms, so `s(f, h)` grows toward 1 and the tail gets up to `S` dB.
  On a steady tone `s(f, h)` stays near 0. Low notes have a small ripple:
  `f` falls by up to `exp(-1 / (2 * f0 * 0.05))` between waveform peaks.

The meter: `gain_reduction_db()` is the largest `max(0, -G_dB)` in the last
block. It excludes output gain and mix.

### Latency

0 frames at 48 kHz and at 96 kHz. There is no look-ahead.

### Stereo behaviour

Linked. The detector uses the larger channel magnitude. Both channels get
the same gain `g` in the same frame.

### Reset and warm-up

Creation and `reset` set `f = w = h = 0` and the meter to 0. `reset` jumps
every smoother to its target and keeps the attack time. Output after reset
equals a new instance with the same targets, then reset. There is no warm-up:
the first sound after reset is an onset.

### Vector tolerances

Vectors: `spec/vectors/transient_shaper.cbor`, both rates and widths.

| Check | Stimulus and settings | Required result |
| --- | --- | --- |
| Defaults | Impulse, sine; defaults | Exact samples (code 11). |
| General agreement | All stimulus families; attack +12/-12, sustain -12/+12, attack time 15/5 ms, mix 100/50 | Every sample `abs(e) <= 1e-5 + 2e-3 * abs(r)`. Block meter within 0.1 dB. |
| Level independence | 1 kHz burst from 10 to 70 ms, peaks -30 and -10 dBFS; attack +12, sustain -12 | General agreement. The applied gain `y/x` of the two cases agrees within 1e-3 dB at every nonzero input sample. |
| Onset window | 0 then 0.25 from 10 ms; attack +12, attack time 5 ms | Applied gain 12/e dB ± 0.5 dB one attack time after the step; 0 ± 0.05 dB over the last 64 frames (250 ms later). |
| Automation | Constant levels -40/-10/-40/-20 dBFS; live targets attack +12, sustain -12, output -6, mix 70 at frame 0; attack -12 and attack time 5 ms at frame R/2 | General agreement, blocks cut at commands. |

The kernel tests also check: the sustain growth on a decaying 1 kHz tone
(more than 3 dB between 50 ms and 200 ms, both signs), linked stereo, block
independence with 7-frame blocks, and that state flushes to zero in silence.

## Bass enhancer (Sub Synth)

### Purpose

The bass enhancer adds two signals made from the bass band of the source.
The **sub** is one octave below the bass: an octave divider (a flip-flop
on each upward zero crossing) multiplies the band, and a low-pass smooths
the result. The **harmonics** are the 2nd to 4th harmonics of the band
(Chebyshev polynomials on the envelope-normalised band). They let small
speakers suggest a bass that they cannot play. Both follow the source level
linearly. At the defaults both are off and the output is the input, bit for
bit.

### Parameters

| ID | key | name | unit | min | max | default | taper | kind | smoothing |
| --- | --- | --- | --- | ---: | ---: | ---: | --- | --- | --- |
| 1 | `freq_hz` | Frequency | Hz | 30 | 250 | 100 | log | continuous | 20 ms, linear in Hz; filters redesigned each ramp frame |
| 2 | `sub_db` | Sub | dB | -inf | 12 | -inf | linear | continuous | 20 ms, linear in gain |
| 3 | `harmonics_db` | Harmonics | dB | -inf | 12 | -inf | linear | continuous | 20 ms, linear in gain |
| 4 | `dry_db` | Dry | dB | -inf | 0 | 0 | linear | continuous | 20 ms, linear in gain |
| 5 | `output_db` | Output | dB | -24 | 12 | 0 | linear | continuous | 20 ms, linear in gain |

`-inf` dB is off (gain 0). Gain parameters convert to linear gain with
`db_to_gain` when set; the smoother ramps that gain. `freq_hz` is the upper
edge of the bass band. The smoothers use the shared `Smoother` and the ramp
rule of the transient shaper above.

### Signal flow

The generator runs once per frame on the mid signal `m`:
`m = x` (mono) or `m = 0.5 * (x_L + x_R)` (stereo), in binary64.

1. Band: two low-pass SVF sections at `freq_hz` (4th-order Butterworth),
   then a 20 Hz 2nd-order Butterworth high-pass: `b`.
2. Sub: octave divider sign `q`; `q * b` through two low-pass sections at
   `freq_hz / 2` (4th-order Butterworth) and a 20 Hz high-pass.
3. Harmonics: peak envelope `e` of `b`; `u = b / e`; Chebyshev mix of `u`,
   times `e`; a 2nd-order Butterworth high-pass at `freq_hz`.
4. Each channel: `y_c = g_out * (g_dry * x_c + g_sub * sub + g_harm * harm)`.

### Equations

Filters are the shared TPT SVF section of [eq.md](eq.md) ("Shared TPT SVF
section" and "HpLp design"), with binary64 coefficients and state, and the
binary64 flush of state. For a corner `fc`: `g = tan(pi * min(fc, 0.49 Fs) / Fs)`.
A low-pass section has mix `[0, 0, 1]`, a high-pass section `[1, -k, -1]`.

| Filter | Corner | Sections (k) |
| --- | --- | --- |
| Band low-pass | `freq_hz` | `2 cos(pi/8)`, then `2 cos(3 pi/8)` |
| Rumble high-pass (band and sub) | 20 Hz | `sqrt(2)` |
| Sub low-pass | `freq_hz / 2` (binary32 halving) | `2 cos(pi/8)`, then `2 cos(3 pi/8)` |
| Harmonics high-pass | `freq_hz` | `sqrt(2)` |

The band and the sub each have their own rumble high-pass state, with the
same coefficients. During a frequency ramp, the smoother advances and all
`freq_hz` filters are redesigned from the new value before the frame is
processed. Their state is kept.

Per frame, in binary64, with state `previous` (0 at reset), `q` (+1 at
reset) and `e` (0 at reset):

```text
b = HP20(LP2(LP1(m)))

if previous <= 0 and b > 0:  q = -q
previous = b
sub = HP20s(SLP2(SLP1(q * b)))

e = Fe(max(abs(b), e * r)),   r = exp(-1000 / (50 * Fs))
u = b / e, if e > 0;  0 otherwise           (so abs(u) <= 1)
P = 0.5 (2u^2 - 1) + 0.35 (4u^2 - 3) u + 0.15 (8u^4 - 8u^2 + 1)
harm = HPh(e * P)
```

`Fe(v)` is 0 if `v < 1e-20`, else `v`. For a sine band `b = A sin(theta)`
with a settled envelope, `u = sin(theta)` and `P` gives `-0.5 cos(2 theta)
- 0.35 sin(3 theta) + 0.15 cos(4 theta)`: the 2nd, 3rd and 4th harmonics at
0.5, 0.35 and 0.15 of A, and no fundamental. Envelope ripple on low notes
adds some other products; the harmonics high-pass removes most of the
fundamental.

The octave divider flips `q` once per period of the band, so `q * b` has
the period `2 / f0`. For a sine band of amplitude A, its `f0 / 2` component
has amplitude `(8 / (3 pi)) A ≈ 0.849 A`, and the next component, at
`3 f0 / 2`, is about 4.4 dB lower before the sub low-pass. `q` depends only
on the sign of `b`, so the sub tracks the source level linearly and has no
envelope lag. A band with more than one upward zero crossing per period
(two bass notes at once) divides the crossings, not the pitch.

Output, per channel, in binary32 (`sub` and `harm` are rounded once to
binary32):

```text
wet = g_dry * x_c
wet = wet + g_sub * sub,    only if g_sub != 0
wet = wet + g_harm * harm,  only if g_harm != 0
y_c = F(g_out * wet)
```

Skipping a term with zero gain makes the defaults exact, including the sign
of zero. The generator runs at all settings, so its state is valid when a
gain rises.

### Latency

0 frames at 48 kHz and at 96 kHz.

### Stereo behaviour

The generator is shared: it runs on the mid signal, and both channels get
the same sub and harmonics. The dry path is per channel. A stereo instance
with equal channels gives the same output as a mono instance.

### Reset and warm-up

Creation and `reset` zero all filter states, `previous` and `e`, and set
`q = +1`. `reset` jumps every smoother to its target and redesigns the
filters there. Output after reset equals a new instance with the same
targets, then reset. Spectral measurements discard 2048 frames at 48 kHz
(4096 at 96 kHz) after the start of a sustained stimulus; the 20 Hz
high-passes then settle within the tolerances.

### Vector tolerances

Vectors: `spec/vectors/bass_enhancer.cbor`, both rates and widths unless a
row says otherwise. Spectra use the complex projection `A(f)` of
[saturation.md](saturation.md) over a coherent 0.1 s window.

| Check | Stimulus and settings | Required result |
| --- | --- | --- |
| Defaults | Impulse, sine; defaults | Exact samples (code 11). |
| General agreement | All stimulus families at sub 0 dB, harmonics -6 dB; impulse and sine at sub-only 150 Hz and harmonics-only 60 Hz +6 dB output (dry off) | Every sample `abs(e) <= 2e-5 + 2e-3 * abs(r)`; RMS `<= 5e-6 + 2e-3 * RMS(r)`. |
| Sub octave | **48 kHz mono**: 100 Hz sine, peak 0.5; freq 150 Hz, sub 0 dB, dry off | `A(50 Hz)` and `A(150 Hz)` agree with the reference within 0.5 dB. Kernel test: `A(50) > 0.15`, and 100, 150, 200 Hz are each below 0.1 of `A(50)`. |
| Harmonics | **48 kHz mono**: 60 Hz sine, peak 0.5; freq 100 Hz, harmonics 0 dB, dry off | `A(120)`, `A(180)`, `A(240)` agree within 0.5 dB. Kernel test: each above 0.02 and above `A(60)`. |
| Stability | Noise burst; freq 30 Hz, sub and harmonics +12 dB, output +12 dB | Finite, peak below 64. Kernel test: 5 s of full-scale stereo noise with a jump to 250 Hz. |
| Automation | 80 Hz sine; sub 0 dB at reset; live freq 200 Hz, harmonics 0 dB, dry -6 dB at frame 0; freq 40 Hz and sub off at frame R/2 | General agreement, blocks cut at commands. |

Level tracking (kernel test): a 20 dB step of the input level changes the
sub at 50 Hz and the harmonics at 120 and 180 Hz by 20 ± 0.1 dB.

The octave divider is a hard decision on the sign of `b`. An implementation
whose band differs from the reference near a zero crossing can flip `q` one
frame earlier or later; the error is then small, because `b` is near zero
there. Near silence, noise can add or skip a flip and invert the sub. The
general agreement checks use stimuli whose band crossings are clean.
