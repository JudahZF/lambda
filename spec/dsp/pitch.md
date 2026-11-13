# Pitch shifter

Status: **draft, PC only**, 7 November 2026. Kernel:
`crates/lambda-dsp/src/fx/pitch.rs`. FX kind: `PitchShift` (wire code 24).
This follows the conventions and real-time rules in [README.md](README.md).
Qubit does not run this kind yet.

## Purpose

`PitchShift` is a two-voice pitch shifter. It covers three uses: a pitch
shifter (one or two voices at a fixed interval), a harmoniser-style vocal
shift, and a doubler (two voices detuned by a few cents with short delays,
panned apart). Each voice has its own interval, fine tune, delay, level and
pan. The voices share one mono delay line, an optional feedback path and a
dry/wet mix. The method is a time-domain shifter: two read taps sweep
through a fixed window and crossfade. The dry path has no delay, so the
kernel latency is 0. The wet path has a musical delay, given below.

## Parameters

Voice A uses IDs 17–21 and voice B uses IDs 33–37 (`voice * 16 + n`).
Descriptor tapers describe the control mapping, not the smoothing domain.
Unknown IDs MUST have no effect. Values inside the descriptor range are a
caller precondition.

| ID | key | name | unit | min | max | default | taper | kind | smoothing |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `mix_percent` | Mix | % | 0 | 100 | 50 | Linear | continuous | Divide by 100; 20 ms linear ramp of the wet fraction |
| 2 | `feedback_percent` | Feedback | % | 0 | 75 | 0 | Linear | continuous | Divide by 100; 20 ms linear ramp of the feedback gain |
| 17 | `voice_a_semitones` | Voice A pitch | semitones | −12 | 12 | 0 | Linear | continuous | Not smoothed (see below) |
| 18 | `voice_a_fine_cents` | Voice A fine | cents | −50 | 50 | 9 | Linear | continuous | Not smoothed |
| 19 | `voice_a_delay_ms` | Voice A delay | ms | 0 | 500 | 0 | Linear | continuous | Convert to frames; 20 ms linear ramp in frames |
| 20 | `voice_a_level_db` | Voice A level | dB | −inf | 0 | 0 | Linear | continuous | Convert to linear gain; 20 ms linear ramp of the gain |
| 21 | `voice_a_pan_percent` | Voice A pan | % | −100 | 100 | −60 | Linear | continuous | Divide by 100; 20 ms linear ramp of the position |
| 33 | `voice_b_semitones` | Voice B pitch | semitones | −12 | 12 | 0 | Linear | continuous | Not smoothed |
| 34 | `voice_b_fine_cents` | Voice B fine | cents | −50 | 50 | −9 | Linear | continuous | Not smoothed |
| 35 | `voice_b_delay_ms` | Voice B delay | ms | 0 | 500 | 10 | Linear | continuous | As ID 19 |
| 36 | `voice_b_level_db` | Voice B level | dB | −inf | 0 | 0 | Linear | continuous | As ID 20 |
| 37 | `voice_b_pan_percent` | Voice B pan | % | −100 | 100 | 60 | Linear | continuous | As ID 21 |

IDs 17 and 33 use `Unit::Semitones` and IDs 18 and 34 use `Unit::Cents`
(changed from `Unit::None` on 9 November 2026; the keys and IDs are the
same). The interval and fine tune take any value in range; they have no
step. Group `Voice A` (index 1) holds IDs 17–21 and group `Voice B`
(index 2) holds IDs 33–37. The defaults are a doubler: ±9 cents,
voice B 10 ms later than voice A, panned ±60 %, mix 50 %. A level of −inf
dB turns a voice off.

The interval and fine tune are not smoothed. A change sets a new tap sweep
rate at once. The tap delays stay continuous, so a step of interval gives a
step of pitch, not a click. A change to an exact zero shift starts the hold
fade below, which is itself a 20 ms ramp.

All ramps follow the README rule: a new target starts a full ramp of
`R = round(Fs * 20 / 1000)` frames (960 at 48 kHz, 1920 at 96 kHz) from
the current value, each frame adds one step, and the last frame lands
exactly on the target. Used ramp values are clamped: mix, hold and level to
`[0, 1]`, feedback to `[0, 0.75]`. The clamps do not change the raw ramp
state.

## Signal flow

For each frame, in this order:

1. Advance the mix and feedback ramps.
2. Make the mono input: `x = 0.5 * (x_L + x_R)` in stereo, `x = x_0` in
   mono.
3. Write `x + g * r` to the delay line, where `g` is the feedback gain and
   `r` is the feedback sample of the previous frame.
4. For voice A, then voice B: advance the hold and delay ramps, read the two
   taps, crossfade them, then advance the sweep phase (unless held).
5. For each voice, advance the level and pan ramps. Multiply the voice by
   its level.
6. Make the next feedback sample `r` from the two levelled voices.
7. Make each output channel from the dry input and the panned voices.

The delay line, the voices and the feedback run at every mix value. There is
no limiter, saturation, oversampling or gain-reduction meter.

## Equations

### Numbers

`Fs` is 48000 or 96000. Audio, the delay line, the Hermite read, the tap
gains after rounding, the levels, pans and the mix use `f32`. The sweep
phase, its step, the tap delays and the tap-gain curve use `f64`. A value
named `f32(v)` is rounded once from `f64`. The reference uses plain
multiply and add, not fused multiply-add.

### Delay line

The line holds `L` mono samples, a power of two:
`L = next_pow2(ceil(500 * Fs / 1000 + W) + 3)`: 32768 at 48 kHz, 65536 at
96 kHz. `s(j)` is the sample written `j` frames ago; `s(0)` is the sample
written in step 3 of this frame. Unwritten samples are 0. A write stores
`flush(v)`.

A read at delay `D` frames (`f64`):

```text
D' = clamp(D, 1, L - 3)
k  = floor(D')
u  = f32(D' - k)
read(D) = s(k),                                   if u == 0
        = hermite(s(k-1), s(k), s(k+1), s(k+2), u), otherwise
```

`hermite` is the 4-point, third-order Catmull-Rom curve, evaluated in `f32`
in this order:

```text
c1 = 0.5 * (x1 - xm1)
c2 = xm1 - 2.5 * x0 + 2.0 * x1 - 0.5 * x2
c3 = 0.5 * (x2 - xm1) + 1.5 * (x0 - x1)
y  = ((c3 * u + c2) * u + c1) * u + x0
```

with `(xm1, x0, x1, x2) = (s(k-1), s(k), s(k+1), s(k+2))`. Its weights sum
to 1 and the sum of their magnitudes is at most 1.25 (at `u = 0.5`).

### Tap sweep

The window is `W = 30 * Fs / 1000` frames: 1440 at 48 kHz, 2880 at 96 kHz.
For a voice with stored semitones `S` and cents `C`:

```text
shift = f64(S) + f64(C) / 100        (semitones)
ratio = 2^(shift / 12)
step  = (1 - ratio) / W              (phase per frame)
```

The voice has a sweep phase `p` in `[0, 1)`. Tap 0 has phase `q0 = p`.
Tap 1 is half a sweep away: `q1 = q0 - 0.5` if `q0 >= 0.5`, else
`q0 + 0.5`. Let `d` be the ramped voice delay in frames (`f64` of the `f32`
ramp value). The tap delays are:

```text
D0 = d + W * q0
D1 = d + W * q1
```

After the taps are read, the phase advances, unless the voice is held:

```text
p' = p + step
p' = p' - floor(p')
p  = 0 if p' >= 1, else p'
```

A tap's delay therefore changes by `-step * W = ratio - 1` frames per frame,
so its read point moves `ratio` frames per frame and its pitch is
`ratio` times the input pitch. When a tap reaches the end of the window it
jumps by `W` frames, at a moment when its gain is 0. With `ratio > 1` the
delay falls and the jump is from `d` to `d + W`; with `ratio < 1` it is the
other way.

### Tap gains

The gain of a tap at phase `q` is a flat-top curve with a raised-cosine
crossfade of length `X = 0.25` of a sweep:

```text
e = min(q, 1 - q)
t = (e - 0.25) / X + 0.5
w(q) = 0                    if t <= 0
     = 1                    if t >= 1
     = sin(pi * t / 2)^2    otherwise
```

So `w = 0` for `e <= 0.125` (near the tap's own wrap), `w = 1` for
`e >= 0.375`, and the crossfades are centred a quarter sweep from each
wrap. `w(q) + w(q + 0.5) = 1` for every `q`. Each sweep has two
crossfades; one tap plays alone for half of the time.

### Hold at zero shift

At `shift == 0` exactly, a free sweep would stop wherever it is, and a
stopped crossfade is a static comb filter. So a voice at zero shift holds
its sweep and fades to one tap.

Each voice has a hold ramp `h` (0 or 1 target, 20 ms ramp) and a kept tap
`K` (tap 0 or tap 1). When a parameter write sets the hold target to a new
value:

- If the new target is 1 and the current ramp value is exactly 0, choose
  `K = tap 0` if `w(p) >= 0.5`, else `K = tap 1`.
- Then start the ramp to the new target.

A write that does not change the hold target does nothing to the hold. If
the hold is requested again while it ramps down, `K` stays.

Per frame, with `f = f32(w(q0))`, `k = 1` if `K` is tap 0 else 0, and
`h` the clamped ramp value after this frame's step:

```text
g0 = f + h * (k - f)
g1 = 1 - g0
v  = g0 * read(D0) + g1 * read(D1)
```

The phase advances only when `h == 0`. So while a hold fades in or out the
taps do not move, and a voice leaves a hold 20 ms after its shift becomes
non-zero. At `h = 1` the voice is one tap at a fixed delay.

### Levels, pan, feedback and mix

`a_v` is the voice's ramped level gain, the ramp target is
`10^(level_db / 20)` (−inf dB gives 0). `P_v` is the ramped pan position
(`pan_percent / 100`). When the pan ramp is not settled, the pan gains are
recomputed from the new position with the base strip's constant-power law
(`base::pan_gains`, [base.md](base.md)):

```text
P <= -1: [1, 0]
P >=  1: [0, 1]
else:    a = (f64(P) + 1) * pi / 4;  [f32(cos a), f32(sin a)]
```

With `z_v = a_v * v_v`:

```text
r      = flush(0.5 * (z_A + z_B))          (feedback sample for the next frame)
wet_c  = panA[c] * z_A + panB[c] * z_B     (stereo)
wet    = z_A + z_B                         (mono; pan has no effect)
y_c    = (1 - m) * x_c + m * wet_c,  if m > 0
       = x_c, exactly,               if m <= 0
```

`m` is the ramped wet fraction and `x_c` is the channel's own input sample.
At `m <= 0` the input is copied, so signed zero and subnormal input bits
survive.

Stability: with levels at most 1, `|r|` is at most `1.25 * max|s|`, and the
write is `x + g * r` with `g <= 0.75`. The loop gain is at most
`0.75 * 1.25 = 0.9375 < 1`, so the line stays bounded by
`max|x| / (1 - 0.9375) = 16 * max|x|` for every setting and signal.

### Flush

`flush(v)` returns +0 if `|v| < 1e-20`, else `v`. Flush each delay-line
write and the feedback sample `r`. The output is not flushed.

## Latency

The reported latency MUST be **0 frames** at 48 kHz and at 96 kHz. The dry
path is not delayed.

The wet path has a musical delay that the graph compiler does not align
away. Each tap delay is `d + W * q`, between `d` and `d + 30 ms`. The
gain-weighted mean tap delay of a moving voice is `d + W/2`, that is the
voice delay plus **15 ms** (720 frames at 48 kHz, 1440 at 96 kHz). After a
reset, a voice at zero shift is exactly `d + 15 ms` late. A voice held
after a live change keeps the delay of its kept tap, `d + W * q` with
`e >= 0.25`, that is between `d + 7.5 ms` and `d + 22.5 ms`.

## Stereo behaviour

A stereo instance sums its input to mono, `0.5 * (x_L + x_R)`, before the
delay line. Both voices read that one line. Each voice is placed with its
pan. The dry path keeps each channel. A mono instance ignores the pan
parameters: its wet signal is the sum of the two voices.

## Reset and warm-up

Creation allocates the delay line, sets every parameter to its default,
then resets. `reset` clears the line and the feedback sample, sets each
voice's phase to 0.5 and its kept tap to tap 0, jumps every ramp (mix,
feedback, hold, delay, level, pan) to its target and recomputes the pan
gains. Stored parameters stay. No allocation, release, lock or I/O occurs
in `process`, `set_param` or `reset`.

At phase 0.5, tap 0 has gain 1 and tap 1 has gain 0. So after a reset a
moving voice starts on one tap, and a voice at zero shift is an exact
delayed copy. The wet output is 0 until the first tap delay has passed. No
other warm-up is needed for zero-state vectors. Outputs MUST NOT depend on
block boundaries for the same frame-indexed parameter events.

## Vector tolerances

The vectors are in `spec/vectors/pitch_shift.cbor`. Every case runs at both
rates and both widths. Set the listed parameters, reset, then present the
input, except where an event list says otherwise.

| Case | Stimulus and points | Checks |
| --- | --- | --- |
| `doubler_defaults-*` | All five stimuli at the defaults (512 frames at 48 kHz) | Sample error ≤ 1e-4 absolute; every output finite and below 8 |
| `shift_feedback-*` | Impulse and sine; A +12 st at −50 %, B −7 st at +50 %, no delay, feedback 50 %, mix 100 % | As above |
| `shift_feedback-sine_long` | 1 kHz sine, 50 ms, same point: the wet path and feedback appear | As above |
| `unity-sine_long` | 1 kHz sine, 50 ms; A 0/0, no delay, pan −100 %; B off; mix 100 % | Sample error ≤ 1e-6; samples where the reference is 0 (the first 15 ms) ≤ 1e-7; stereo right channel exactly 0 |
| `automation` | 1 kHz sine, 4096 frames; mix 100 %, no delays. At frame 0: A +12, B −12, feedback 40 %. At 10 ms: A to 0/0 (the hold starts) and A pan to +100 % | Sample error ≤ 1e-4; finite and below 8 |

The kernel tests also check, at both rates: a 440 Hz sine shifted by +12,
−12 and +7 semitones and by +30 cents has at least 40 % of its zero-crossing
periods within 0.1 % (under 2 cents) of the shifted period (one tap plays
alone half of the time); a zero shift is a bit-exact copy delayed by
`d + 15 ms`; a return to zero shift from a mid crossfade removes the comb
(output RMS equals input RMS within 1e-3 on a 100 Hz sine); mix 0 is
bit-exact dry while the voices run; block splits do not change the output;
5 s of full-scale noise at maximum feedback stays finite and bounded; and
reset gives the output of a fresh instance.
