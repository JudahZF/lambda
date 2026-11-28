# Harmoniser

Status: **draft, PC only**, 28 November 2026. Kernel:
`crates/lambda-dsp/src/fx/harmoniser.rs`. FX kind: `Harmoniser` (wire code
30), family Modulation. This follows the conventions and real-time rules
in [README.md](README.md). Qubit does not run this kind yet.

## Purpose

`Harmoniser` adds up to four harmony voices to one monophonic voice. In
`AutoKey` each voice moves a number of **scale steps** from the scale note
nearest to the sung pitch, so the harmony stays in the key: in C major,
two steps above C is E (4 semitones), two above D is F (3 semitones). In
`Fixed` each voice moves a fixed number of semitones. Each voice has a
level, a pan, a delay and a detune, for width and a natural ensemble. The
pitch detector, the scales and the shifter are those of
[vocal_tuner.md](vocal_tuner.md). The dry path has no delay, so the kernel
latency is 0.

## Parameters

Voice `n` (1 to 4) uses IDs `16 n + 1` to `16 n + 5` and is group
`Voice n`, index `n`. Unknown IDs MUST have no effect. Values inside the
descriptor range are a caller precondition.

| ID | key | name | unit | min | max | default | taper | kind | smoothing |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `mode` | Mode | none | 0 | 1 | 0 | Linear | choice: `AutoKey`, `Fixed` | Not smoothed |
| 2 | `root` | Root | none | 0 | 11 | 0 | Linear | choice: `C` to `B` as in the tuner | Not smoothed |
| 3 | `scale` | Scale | none | 0 | 5 | 0 | Linear | choice: `Major`, `Minor`, `Pent. major`, `Pent. minor`, `Dorian`, `Mixolydian` | Not smoothed |
| 4 | `mix_percent` | Mix | % | 0 | 100 | 50 | Linear | continuous | Divide by 100; 20 ms linear ramp of the wet fraction |
| 17 | `voice1_interval` | Voice 1 interval | semitones | −12 | 12 | 2 | Linear | continuous, step 1 | Not smoothed |
| 18 | `voice1_level_db` | Voice 1 level | dB | −inf | 0 | −3 | Linear | continuous | Convert to linear gain; 20 ms linear ramp of the gain |
| 19 | `voice1_pan_percent` | Voice 1 pan | % | −100 | 100 | −50 | Linear | continuous | Divide by 100; 20 ms linear ramp of the position |
| 20 | `voice1_delay_ms` | Voice 1 delay | ms | 0 | 100 | 8 | Linear | continuous | Convert to frames; 20 ms linear ramp in frames |
| 21 | `voice1_detune_cents` | Voice 1 detune | cents | −25 | 25 | 4 | Linear | continuous | Not smoothed |
| 33–37 | `voice2_…` | Voice 2 … | as voice 1 | | | −3, −3 dB, 50 %, 14 ms, −4 ct | | | As voice 1 |
| 49–53 | `voice3_…` | Voice 3 … | as voice 1 | | | 4, −inf dB, −85 %, 20 ms, 7 ct | | | As voice 1 |
| 65–69 | `voice4_…` | Voice 4 … | as voice 1 | | | 7, −inf dB, 85 %, 26 ms, −7 ct | | | As voice 1 |

The interval has step 1 and the kernel rounds it to a whole number. Its
unit is semitones for the descriptor; in `AutoKey` the kernel reads it as
scale steps. The defaults are, in C major: voice 1 a third above, voice 2
a fourth below (−3 steps: C to G below), both at −3 dB and panned ±50 %;
voice 3 a fifth above and voice 4 an octave above, off. Small delays and
opposite detunes keep the voices apart. A level of −inf dB turns a voice
off. A choice value is rounded to the nearest index and clamped.

## Signal flow

For each frame, in this order:

1. Advance the Mix ramp.
2. Make the mono input: `x = 0.5 * (x_L + x_R)` in stereo, `x = x_0` in
   mono.
3. Push `x` into the pitch detector. On a decision: if voiced with estimate
   `m`, set the detected meter to `m`, and if the nearest scale note to `m`
   differs from the held input note, hold it and recompute every voice's
   shift. If unvoiced, set the meter to 0 and keep the held note and the
   shifts.
4. Write `x` to the delay line.
5. For voice 1 to 4: advance the delay ramp, the pan ramp (recompute the
   pan gains while it runs) and the level ramp. If the level ramp is
   settled at exactly 0, the voice is off: skip it (its shifter does not
   advance). Else read its shifter at its delay and ratio, times its level.
6. Make each output channel from its dry input and the panned voices.

## Equations

### Shifts

The held input note `t` is the scale note nearest to the last voiced
estimate ([vocal_tuner.md](vocal_tuner.md), "Scales"); before the first
voiced decision after a reset it is the root in octave 4, `60 + root`. For
a voice with interval `i` (rounded) and detune `d` cents:

```text
semitones = i                                   (Fixed)
          = step(scale, root, t, i) - t         (AutoKey)
shift     = f64(semitones) + f64(d) / 100
ratio     = 2^(shift / 12)
```

`step(scale, root, n, k)` moves `k` scale steps from note `n`. Let the
scale have `N` classes `c[0] < … < c[N-1]`. Find the first `b` in `0..12`
such that `n - b` is in the scale; let `o = floor((n - b - root) / 12)`
and `j` the index of its class. Then, with `s = j + k`:

```text
step = root + 12 * (o + floor(s / N)) + c[s mod N] + b
```

(`mod` and `floor` round toward minus infinity). A held note is always in
the scale, so `b = 0`; the rule also defines a note outside the scale.
With seven classes, `k = 2` is a third, `4` a fifth and `7` an octave;
with five classes, `5` is an octave. The harmony keeps the singer's
intonation: the shift is relative to the scale note, so a voice 10 cents
flat gives harmonies 10 cents flat.

A change of mode, root, scale, an interval or a detune recomputes every
shift at once. Each voice requests its shifter's hold when `shift == 0`
exactly, else its sweep.

### Shifter

The shifter of [vocal_tuner.md](vocal_tuner.md), "Shifter", with a window
of **30 ms** (1 440 frames at 48 kHz, 2 880 at 96 kHz) as in the pitch
shifter, and the voice delay `v` (the ramped value in frames):
`D0 = v + W q0`, `D1 = v + W q1`. The ratio is constant between two
shift changes. The delay line holds
`next_pow2(ceil(100 * Fs / 1000 + W) + 3)` samples.

### Levels, pan and mix

With `z_v = a_v * shifter_v`, `a_v` the ramped level clamped to
`[0, 1]`, and the constant-power pan gains of [pitch.md](pitch.md):

```text
wet_c = sum over voices v, in order 1..4, of pan_v[c] * z_v   (stereo)
wet   = sum over voices v, in order 1..4, of z_v              (mono)
y_c   = (1 - M) * x_c + M * wet_c,  if M > 0
      = x_c, exactly,                if M <= 0
```

A skipped voice adds nothing. A voice whose level is exactly 0 adds an
exact zero, so with all voices off the output is exactly `(1 - M) * x_c`.

## Meters

| ID | key | name | unit | read | group |
| --- | --- | --- | --- | --- | --- |
| 1 | `detected_midi` | Detected note | none | last | none |

`detected_midi` is the detector's estimate `m` at the last decision (69.0
is A4), 0 while unvoiced.

## Latency

The reported latency MUST be **0 frames** at 48 kHz and at 96 kHz. The dry
path is not delayed. Each voice's wet path is late by its delay plus the
tap delay, `W q` (0 to 30 ms, 15 ms on one tap at phase 0.5), as in the
pitch shifter.

## Stereo behaviour

A stereo instance sums its input to mono before the detector and the delay
line. Each voice is placed with its pan. A mono instance ignores the pans:
its wet signal is the sum of the voices. The dry path keeps each channel.

## Reset and warm-up

Creation allocates the delay line, sets every parameter to its default,
then resets. `reset` clears the detector and the delay line, forgets the
held note (back to the root in octave 4), recomputes the shifts, sets each
shifter to phase 0.5 holding on tap 0, jumps every ramp to its target and
recomputes the pan gains. No allocation, release, lock or I/O occurs in
`process`, `set_param` or `reset`.

The wet path is 0 until the first tap delay has passed. The first voiced
decision can come 37.3 ms after a reset; until then `AutoKey` harmonises
the root in octave 4. Outputs MUST NOT depend on block boundaries.

## Vector tolerances

The vectors are in `spec/vectors/harmoniser.cbor`. Every case runs at both
rates and both widths. Set the listed parameters, reset, then present the
input.

| Case | Stimulus and points | Checks |
| --- | --- | --- |
| `defaults-*` | All five stimuli at the defaults (512 frames at 48 kHz) | Sample error ≤ 1e-3 absolute; every output finite and below 8 |
| `fixed_intervals-*` | Impulse and sine; Fixed: voice 1 +5, voice 2 −7, voice 3 −12 at −6 dB, voice 4 unison at −6 dB | As above |
| `autokey_d4-sine_long` | 294 Hz sine (D4) of peak 0.25, 3 200 frames at 48 kHz; Mix 100 %: voice 1 moves from +4 to +3 semitones at the first voiced decision | As above |

The kernel tests also check, at both rates: in C major, +2 steps from C4
is E4, from D4 is F4, −2 from C4 is A3, a D4 10 cents flat gives an F4 10
cents flat, and in G major +2 from B4 is D5 (each with at least 40 % of the
zero-crossing periods within 1 cent of the expected pitch, and the meter at
the input note); Fixed moves by semitones plus detune; Fixed unison with no
detune is a bit-exact copy delayed by the voice delay plus 15 ms; voices at
−inf dB leave exactly the dry part of the mix; a hard-left voice leaves the
right channel exactly 0; block splits do not change the output; four
voices on loud noise stay finite and below 5; and reset gives the output
of a fresh instance.
