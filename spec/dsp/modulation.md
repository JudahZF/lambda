# Modulation: chorus, flanger, phaser

Status: **draft, PC only**, 7 November 2026. Kernels:
`crates/lambda-dsp/src/fx/modulation/` (`chorus.rs`, `flanger.rs`,
`phaser.rs`, shared parts in `mod.rs`). FX kinds: `Chorus` (wire code 21),
`Flanger` (22), `Phaser` (23). Qubit does not run these kinds yet. This
document follows the conventions and real-time rules in
[README.md](README.md).

## Purpose

- **Chorus** adds copies of the input through short delays that an LFO
  modulates. It has four models: *Chorus* (one triangle-swept voice per
  side), *Ensemble* (three sine-swept voices per side, 120 degrees apart),
  *Dimension* (two anti-phase voices with negative cross-feed, a subtle
  stereo widener) and *Doubler* (one voice per side with slow, smooth
  random drift, for automatic double tracking).
- **Flanger** mixes the input with a short swept delay that has signed
  feedback. It has three models: *Soft* (damped feedback), *Vintage*
  (undamped feedback) and *Through-zero* (a swept tap against a fixed
  reference tap, so the notches sweep through zero delay).
- **Phaser** mixes the input with a chain of 4, 8 or 12 first-order
  all-pass stages whose break frequency an LFO sweeps on an octave scale,
  with signed feedback around the chain.

All three are insert effects with a 50% default mix. The dry path is never
delayed.

## Parameters

Descriptor tapers describe the control mapping, not the smoothing domain.
A choice uses a whole-number index. Unknown IDs MUST have no effect. Values
inside the descriptor range are a caller precondition. `stereo_phase_deg` uses
`Unit::Degrees` (changed from `Unit::None` on 9 November 2026; the key
and IDs are the same).

"Ramp" means the 20 ms linear ramp of [README.md](README.md): `R =
round(Fs * 20 / 1000)` frames (960 at 48 kHz, 1920 at 96 kHz), per frame,
ending exactly on the target. A new target starts a full ramp from the
current value. "Immediate" means the new value applies from the next frame,
with no ramp.

### Chorus

| ID | key | name | unit | min | max | default | taper | kind | smoothing |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `model` | Model | none | 0 | 3 | 0 | Linear | choice: 0 `Chorus`, 1 `Ensemble`, 2 `Dim Chorus`, 3 `ADT Doubler` (this document calls 2 and 3 Dimension and Doubler) | Immediate |
| 2 | `rate_hz` | Rate | Hz | 0.05 | 10 | 0.8 | Log | continuous | Immediate; the LFO phase stays continuous |
| 3 | `depth_percent` | Depth | % | 0 | 100 | 50 | Linear | continuous | Divide by 100, ramp the fraction |
| 4 | `delay_ms` | Delay | ms | 1 | 50 | 8 | Log | continuous | Multiply by `Fs/1000`, ramp in frames |
| 5 | `width_percent` | Width | % | 0 | 100 | 100 | Linear | continuous | Divide by 100, ramp the fraction; no effect in mono |
| 6 | `high_cut_hz` | High cut | Hz | 1000 | 20000 | 12000 | Log | continuous | Transform to the low-pass pole, ramp the pole |
| 7 | `mix_percent` | Mix | % | 0 | 100 | 50 | Linear | continuous | Divide by 100, ramp the wet fraction |

A high cut of exactly 20000 Hz bypasses the tone low-pass (pole 0) at both
rates. It is an off value, not a 20 kHz response.

### Flanger

| ID | key | name | unit | min | max | default | taper | kind | smoothing |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `model` | Model | none | 0 | 2 | 1 | Linear | choice: `Soft`, `Vintage`, `Through-zero` | Immediate |
| 2 | `rate_hz` | Rate | Hz | 0.02 | 10 | 0.25 | Log | continuous | Immediate; the LFO phase stays continuous |
| 3 | `depth_percent` | Depth | % | 0 | 100 | 70 | Linear | continuous | Divide by 100, ramp the fraction |
| 4 | `delay_ms` | Manual | ms | 0.1 | 10 | 1 | Log | continuous | Multiply by `Fs/1000`, ramp in frames |
| 5 | `feedback_percent` | Feedback | % | -95 | 95 | 50 | Linear | continuous | Divide by 100, ramp the signed gain |
| 6 | `stereo_phase_deg` | Stereo phase | degrees | 0 | 180 | 90 | Linear | continuous | Ramp in degrees; no effect in mono |
| 7 | `mix_percent` | Mix | % | 0 | 100 | 50 | Linear | continuous | Divide by 100, ramp the wet fraction |
| 8 | `shape` | LFO shape | none | 0 | 1 | 1 | Linear | choice: `Sine`, `Triangle` | Immediate |

### Phaser

| ID | key | name | unit | min | max | default | taper | kind | smoothing |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `stages` | Stages | none | 0 | 2 | 0 | Linear | choice: `4`, `8`, `12` | Immediate; see below |
| 2 | `rate_hz` | Rate | Hz | 0.02 | 10 | 0.5 | Log | continuous | Immediate; the LFO phase stays continuous |
| 3 | `depth_percent` | Depth | % | 0 | 100 | 70 | Linear | continuous | Divide by 100, ramp the fraction |
| 4 | `centre_hz` | Centre | Hz | 100 | 5000 | 800 | Log | continuous | Ramp in Hz |
| 5 | `feedback_percent` | Feedback | % | -95 | 95 | 30 | Linear | continuous | Divide by 100, ramp the signed gain |
| 6 | `stereo_phase_deg` | Stereo phase | degrees | 0 | 180 | 90 | Linear | continuous | Ramp in degrees; no effect in mono |
| 7 | `mix_percent` | Mix | % | 0 | 100 | 50 | Linear | continuous | Divide by 100, ramp the wet fraction |
| 8 | `shape` | LFO shape | none | 0 | 1 | 0 | Linear | choice: `Sine`, `Triangle` | Immediate |

A change of `stages` clears the state of every stage at or above the new
count, so a stage that comes back starts from zero.

Model, shape and stage changes are not crossfaded. They can click on a
loud signal; operators change them between songs.

## Signal flow

All three kinds work per frame, in this order:

1. Advance every ramp once. The ramps are shared by both channels. Clamp
   the used values: fractions (depth, width, mix) and the tone pole to
   `[0, 1]`, feedback to `[-0.95, 0.95]`. The clamps do not change the ramp
   state.
2. Compute each channel's LFO value from the shared phase accumulator.
3. Read the delay taps (chorus, flanger) or run the all-pass chain
   (phaser). Delay reads happen before the frame's write.
4. Form the wet signal, mix it with the dry input, and write the frame's
   delay-line input.
5. Advance the phase accumulator once.

Chorus: taps → model voice sum → stereo width matrix → tone low-pass →
mix. The delay line holds the dry input only; the chorus has no feedback.

Flanger: swept tap (and, for through-zero, the reference tap) → wet → mix.
The swept line holds `dry + feedback * returned`, where `returned` is the
swept tap (vintage, through-zero) or the swept tap after the damping
low-pass (soft). The reference line holds the dry input only.

Phaser: `dry + feedback * previous chain output` → N all-pass stages →
wet → mix. The chain output is also the next frame's feedback source.

The delay lines, filters and LFO run at every mix value, so a mix change
does not lose the effect's state.

## Equations

### Number format

Audio, delay lines, filter states, ramps and gains are `f32`. LFO values,
delay positions and the phaser's break frequency and coefficient formula
use `f64`; each result is rounded once to `f32` where the text says so.
Let `Fs` be 48000 or 96000 and `fpm = Fs/1000` (48 or 96, exact in `f32`).
The reference uses plain multiply and add, not fused multiply-add, in the
order written. `flush(v)` returns +0 if `abs(v) < 1e-20`, else `v`.

### LFO phase and shapes

The phase `p` is an unsigned 32-bit integer; one turn is `2^32` steps and
addition wraps. After reset `p = 0`. Each frame uses the current `p`, then
adds the step:

```text
step = u32(round(f64(rate_hz) * 2^32 / Fs))
p[n+1] = (p[n] + step) mod 2^32
```

For example, 1 Hz at 48 kHz gives `step = 89478`. The step changes on the
frame after a rate change, and the phase does not jump. The rounding of the
step gives a period error of at most `0.5 * period / 2^32` turns per
period.

With `t = f64(p) / 2^32` in turns, the shapes are:

```text
sine(p)     = sin(2*pi*t)
triangle(p) = 1 - 4 * abs(fract(t + 0.25) - 0.5)
```

Both are 0 and rising at `p = 0`, +1 at a quarter turn and -1 at three
quarters. The triangle is exactly linear between its corners.

Fixed phase offsets are rounded to whole steps:

| offset | steps |
| --- | --- |
| 1/6 turn | `0x2AAAAAAB` |
| 1/4 turn | `0x40000000` |
| 1/3 turn | `0x55555555` |
| 1/2 turn | `0x80000000` |
| 2/3 turn | `0xAAAAAAAB` |

The stereo phase of the flanger and phaser uses the ramped value `s` in
degrees, every frame: `offset = u32(round(f64(clamp(s, 0, 180)) / 360 *
2^32))`. The right channel uses `p + offset` (wrapping). 180 degrees is
exactly `0x80000000`.

### Random LFO (doubler)

Each side has an xorshift32 generator. Its seed is `0x2545F491` (left) and
`0x9E3779B9` (right). One draw is:

```text
x ^= x << 13;  x ^= x >> 17;  x ^= x << 5     (32-bit, x is the state)
r  = f64(x >> 8) / 2^23 - 1                    (r in [-1, 1))
```

Reset sets the state to the seed, `from = 0` and `to = ` one draw. The value
at phase `p` is a raised-cosine glide:

```text
v = from + (to - from) * 0.5 * (1 - cos(pi * t)),   t = f64(p) / 2^32
```

When the step addition wraps past `2^32` (a carry), both generators set
`from = to` and draw a new `to`, in that order, after the frame. So there
is one new target per LFO turn, the value is continuous at each wrap, and
it stays in `[-1, 1)`. Both generators advance in mono too; mono uses the
left one.

### Delay line and interpolation

Each line is a circular buffer of `L` samples, `L` a power of two and at
least `ceil(D_max) + 4`. `D_max` is the kind's design maximum in frames:

| kind | `D_max` | 48 kHz | 96 kHz | lines per channel |
| --- | --- | --- | --- | --- |
| Chorus | (50 + 4) ms | 2592 (L = 4096) | 5184 (L = 8192) | 1 |
| Flanger | (10 + 5) ms | 720 (L = 1024) | 1440 (L = 2048) | 2 (swept, reference) |

Both channels' lines are allocated in mono too. Let `w` be the write index.
`y(j)` is the sample written `j` writes ago: `y(1)` is the previous frame's
write. A read happens before the frame's write. A write stores
`flush(value)` at `w`, then `w = (w + 1) mod L`.

A read at delay `D` (in `f64` frames) clamps `D` to `[2, D_max]`, then:

```text
k = floor(D);  u = f32(D - k)
if u == 0: return y(k)
c1 = 0.5 * (y(k+1) - y(k-1))
c2 = y(k-1) - 2.5*y(k) + 2*y(k+1) - 0.5*y(k+2)
c3 = 0.5 * (y(k+2) - y(k-1)) + 1.5 * (y(k) - y(k+1))
return ((c3*u + c2)*u + c1)*u + y(k)
```

This is the 4-point, third-order Catmull-Rom (Hermite) interpolator.
`y(k-1)` is the newer neighbour. The floor of 2 frames keeps `y(k-1)` a
stored sample. Every model keeps its delay at or above 0.1 ms (4.8 frames
at 48 kHz) before the clamp, so the clamp only guards against rounding. The
LFO moves the delay by less than 0.26 frames per frame at every setting
(the worst case is Ensemble at 10 Hz and full depth).

Why cubic: it has no state, so a fast-moving read position causes no
transients (an all-pass interpolator's state belongs to one fraction and
rings when the fraction moves quickly). It is exact at whole delays, so a
delay at rest is an exact copy. It loses much less high end than linear
interpolation: at `u = 0.5` and 10 kHz at 48 kHz, linear is -2.0 dB and
this cubic is -0.5 dB, which also reduces the modulation noise as `u`
moves. Its frozen magnitude response is at most 1 for every `u` (checked on
a dense grid of `u` and frequency), so it adds no gain inside a feedback
loop. It costs 4 reads and about 10 multiply-adds.

### One-pole low-pass

Chorus tone and the flanger's soft damping use:

```text
pole(fc) = 0                                if fc >= 20000
         = f32(exp(-2*pi*f64(fc)/Fs))       otherwise
l[n] = flush((1 - P) * x[n] + P * l[n-1])
```

### Chorus

Per frame, with the ramped values `d` (depth), `C` (delay in frames), `wd`
(width), `P` (tone pole) and `m` (mix), all `f32`:

```text
limit = min(M * fpm, 0.9 * C)       (f32)
E     = d * limit                    (f32)
tap(c, v) = read_c(f64(C) + f64(E) * v)
```

`M` is the model's excursion in ms. The 0.9 limit keeps the shortest delay
at 10% of `C`, at least 0.1 ms.

| model | `M` | voices per side | LFO |
| --- | --- | --- | --- |
| Chorus | 3 ms | 1 | triangle; left at `p`, right at `p + 1/4 turn` |
| Ensemble | 4 ms | 3, gain 0.4 each | sine; side offset 0 (left) or 1/6 turn (right), voice offsets 0, 1/3, 2/3 turn |
| Dimension | 1 ms | 2 for both sides | triangle; voice A at `p` on the left line, voice B at `p + 1/2 turn` on the right line |
| Doubler | 2 ms | 1 | random LFO of that side, at `p` |

The model sums `W_c`, in `f32`:

```text
Chorus:    W_c = tap(c, triangle(p + o_c)),          o = [0, 1/4 turn]
Ensemble:  W_c = ((0 + 0.4*tap(c, sine(b_c)))
                    + 0.4*tap(c, sine(b_c + 1/3 turn)))
                    + 0.4*tap(c, sine(b_c + 2/3 turn)),  b_c = p + [0, 1/6 turn]_c
Dimension: A = tap(0, triangle(p));  B = tap(last, triangle(p + 1/2 turn))
           W_0 = A - 0.5*B;  W_1 = B - 0.5*A
Doubler:   W_c = tap(c, random_c(p))
```

`last` is 1 in stereo and 0 in mono. In a stereo instance the width matrix
follows, in `f32`:

```text
mid  = 0.5 * (W_0 + W_1);  side = 0.5 * (W_0 - W_1)
wet_0 = mid + wd*side;     wet_1 = mid - wd*side
```

In mono `wet_0 = W_0`. Then `t_c = flush((1 - P)*wet_c + P*t_c)` and the
output is `mix(x_c, t_c, m)`. Last, write `x_c` into line `c`.

At depth 0, `E = 0` and every tap reads exactly `C` frames back. With
`delay_ms` = 1 and the tone off, an impulse comes out exactly at frame
`fpm` with gain 1 (Chorus, Doubler), 1.2 (Ensemble, three voices of 0.4) or,
for Dimension, `A - 0.5*B`: 0.5 in mono, and 1 on the input side and -0.5
on the other side in stereo.

### Flanger

Per frame, with the ramped `d`, `Mn` (manual in frames), `g` (feedback),
`m`, and the model's sweep `S_ms` (Soft 4, Vintage 5, Through-zero 2):

```text
S = f64((d * S_ms) * fpm)          (the product in f32)
v_c = shape(p_c)                   (p_0 = p, p_1 = p + offset)
```

Soft and Vintage sweep up from the manual delay:

```text
a_c  = swept_c.read(f64(Mn) + S * 0.5 * (1 + v_c))
wet_c = a_c
```

Through-zero sweeps either side of a reference tap:

```text
Dref = f64(Mn + S_ms * fpm)        (the sum in f32)
a_c  = swept_c.read(Dref + S * v_c)
r_c  = reference_c.read(Dref)
wet_c = 0.5 * (r_c - a_c)
```

The swept tap crosses the reference tap twice per LFO turn; there the two
taps cancel. With depth 0 and feedback 0 both lines hold the same samples,
so through-zero output at mix 100% is exactly zero.

Then, for every model:

```text
h_c = flush((1 - Pd)*a_c + Pd*h_c),     Pd = pole(2500 Hz)
returned = h_c (Soft) or a_c (Vintage, Through-zero)
y_c = mix(x_c, wet_c, m)
swept_c.write(x_c + g * returned)
reference_c.write(x_c)
```

The damping state `h_c` runs in every model, so a change to Soft does not
use stale state. At depth 0, mix 50% and feedback 0, Soft and Vintage are
`y = 0.5*x[n] + 0.5*x[n - Mn]`: notches at `(2k + 1) * Fs / (2 * Mn)` Hz
(500 Hz, 1500 Hz, ... for 1 ms) and full gain at `k * Fs / Mn`.

### Phaser

Smoothers (`d`, `fc`, `g`, `m`, stereo phase offset) and the LFO phase `p`
advance every frame. The all-pass coefficients `a_c` update on a frame-counted
16-frame control grid: frame `0` after construction or `reset`, then every
16th frame (`frame % 16 == 0`), independent of `process` block size. Between
grid frames, each channel holds its last `a_c`. On a grid frame:

```text
octaves_c = 2 * f64(d) * shape(p_c)
f_c = clamp(f64(fc) * 2^octaves_c, 20, 20000)
t_c = tan(pi * f_c / Fs)
a_c = f32((t_c - 1) / (t_c + 1))
```

Then on every frame, with the held `a_c` and the frame's `g`, `m`, and stage
count `N`:

```text
s = flush(x_c + g * z_c)
for i in 0..N:
    y = flush(a_c * (s - y1[i]) + x1[i])
    x1[i] = s;  y1[i] = y;  s = y
z_c = s
out_c = mix(x_c, s, m)
```

So at depth 100% the break frequency sweeps two octaves either side of the
centre. Each stage is `A(z) = (a + z^-1) / (1 + a z^-1)` with phase
`-2 * atan(tan(w/2) / t)`: -90 degrees at the break frequency. The
feedback source `z_c` is the chain output of the previous frame. At depth
0, mix 50% and feedback 0, the notches are where the chain phase is an odd
multiple of 180 degrees:

```text
f_k = (Fs/pi) * atan(tan(pi*fc/Fs) * tan((2k + 1) * pi / (2N))),  k = 0 .. N/2 - 1
```

### Mix

```text
mix(x, wet, m) = x                      if m <= 0
               = (1 - m)*x + m*wet      otherwise
```

At `m = 0` the dry sample is copied, so the output keeps every input bit,
including signed zero and subnormal input. The output is not flushed.

### Stability

Feedback is limited to 95% in both directions. The flanger loop is the
interpolator (frozen magnitude at most 1), the optional one-pole low-pass
(at most 1) and `g`, so its frozen loop gain is at most 0.95. The phaser
loop is the all-pass chain (magnitude 1) with one frame of delay and `g`,
also at most 0.95. The comb peaks reach `1 / (1 - 0.95)`, +26 dB, at the
limit. The modulation is slow compared with the loop, and the reference is
tested with 2 s of full-scale noise at both limits, full depth, 0.1 Hz and
10 Hz, every model or stage count and both rates: the output stays finite
and below 100. The chorus has no feedback.

## Latency

All three kinds report **0 frames** at 48 kHz and 96 kHz, for every
setting. The dry path is not delayed. The modulated delay (and the
through-zero reference tap) is the effect, not a latency to compensate.

## Stereo behaviour

The ramps, the LFO phase accumulator and the model are shared by both
channels. Each channel has its own delay lines and filter states.

- **Chorus.** Each voice reads its own side's line, except Dimension voice B,
  which reads the right line. The models' LFO offsets give the stereo image,
  and the width matrix then scales the side part of the wet signal: width 0
  makes both wet sides equal (mono-compatible), width 100% keeps the model's
  full image. The dry signal keeps its side.
- **Flanger, phaser.** The channels are independent apart from the LFO: the
  right channel's LFO runs `stereo_phase_deg` ahead of the left. At 0
  degrees, equal inputs give equal outputs.
- **Mono.** Only channel 0 runs. It uses phase `p` with no stereo offset;
  width and stereo phase have no effect. The Dimension voices both read
  channel 0, so `W_0 = A - 0.5*B` on the same input.

## Reset and warm-up

Creation allocates every delay line and sets all state to the reset state
at the descriptor defaults. `reset` clears the delay lines and their write
indices, the tone, damping, all-pass and feedback states, sets the LFO
phase to 0, re-seeds both random LFOs (state = seed, `from = 0`, `to` = one
draw), and jumps every ramp to its target. Parameter values stay. No
allocation, release, lock or I/O happens in `process`, `set_param` or
`reset`.

No warm-up is needed for zero-state vectors: set the parameters, reset,
then process. An implementation MUST give the same output for any block
split of the same input and the same frame-indexed parameter events.

## Vector tolerances

`spec/vectors/{chorus,flanger,phaser}.cbor` hold the cases. Each case is
rendered from reset with its listed parameters, at both rates and both
widths; the first point of each kind gets all five stimuli, the others an
impulse and a 1 kHz sine.

| kind and points | measurement | tolerance |
| --- | --- | --- |
| Any point with mix 0% (`mix_zero`) | Output against input | Bit-identical (check code 11) |
| Chorus `rest_1ms`, Flanger `rest_1ms` (depth 0) | Exact fixed delay and comb | Every sample within 2e-6; zero reference samples within 1e-7 |
| Chorus `dimension_rest-side{0,1}` (stereo) | Cross-feed of an impulse | As the rest points; the peak is on the input side at frame `fpm` |
| Phaser `rest_1khz` (depth 0) | Static all-pass chain | Every sample within 1e-5 + 1e-4 of the reference value |
| Flanger `through_zero_null-sweep` | Through-zero at depth 0 cancels | Every channel exactly zero |
| Every modulated point and `automation` | Swept delay or chain | Every sample within 2e-4 + 2e-3 of the reference value; RMS error at most 0.2% of the reference RMS |
| Flanger and Phaser `max_feedback{-95,95}-noise` | Stability at the limits, rate 10 Hz, depth 100% | As modulated points; every sample finite and below 64 |

The modulated tolerances allow for a different but correct sine, tangent
and exponential implementation: a delay position error of 1e-3 frames gives
a sample error of about 1.3e-5 on the 1 kHz test sine. They do not hide a
different LFO phase, step rounding, offset or interpolation formula, which
give errors near the signal level.

The kernel tests in `lambda-dsp` also check: the LFO period and start
phase; exact whole-delay and straight-line interpolation; the random LFO
range and continuity; the rest delays and model gains; the flanger comb
notches at 500 and 1500 Hz; the phaser notches for 4, 8 and 12 stages
(residual below 1e-3 of the input RMS); the right channel equal to the left
shifted by the stereo offset (within 1e-3 on a 0.5-peak sine); 2 s of
full-scale noise at the feedback limits; block-split invariance; and reset
equal to a fresh instance.
