# Vocal tuner

Status: **draft, PC only**, 28 November 2026. Kernel:
`crates/lambda-dsp/src/fx/vocal_tuner.rs`, with the shared pitch detector
and scales in `crates/lambda-dsp/src/fx/pitch_detect.rs` and the shifter in
`crates/lambda-dsp/src/fx/pitch.rs`. FX kind: `VocalTuner` (wire code 29),
family Modulation. This follows the conventions and real-time rules in
[README.md](README.md). Qubit does not run this kind yet.

## Purpose

`VocalTuner` is a live, low-latency pitch corrector for one monophonic
voice. A YIN pitch detector reads the input. On each analysis the kernel
finds the nearest note of the selected key and scale and sets a correction
toward it. The correction follows its target at the Speed. `Natural` keeps
part of the singer's vibrato (Humanise); `Gridder` corrects fast and fully,
for the stepped hard-tune sound. A two-tap time-domain shifter (the method
of [pitch.md](pitch.md)) applies the correction to the wet path. Two
shelves tilt the wet spectrum for a formant colour. Unvoiced input
(consonants, breath, noise) gets no correction: the wet path is then one
tap at a fixed delay, with no comb. The dry path has no delay, so the
kernel latency is 0.

The pitch detector, the scales and the shifter in this document are shared
with [harmoniser.md](harmoniser.md).

## Parameters

Unknown IDs MUST have no effect. Values inside the descriptor range are a
caller precondition. No parameter has a group.

| ID | key | name | unit | min | max | default | taper | kind | smoothing |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `mode` | Mode | none | 0 | 1 | 0 | Linear | choice: `Natural`, `Gridder` | Not smoothed; sets the correction weight at once |
| 2 | `root` | Root | none | 0 | 11 | 0 | Linear | choice: `C`, `C#`, `D`, `D#`, `E`, `F`, `F#`, `G`, `G#`, `A`, `A#`, `B` | Not smoothed; used from the next analysis |
| 3 | `scale` | Scale | none | 0 | 6 | 0 | Linear | choice: `Chromatic`, `Major`, `Minor`, `Pent. major`, `Pent. minor`, `Dorian`, `Mixolydian` | Not smoothed; used from the next analysis |
| 4 | `speed_ms` | Speed | ms | 1 | 200 | 35 | Log | continuous | Not smoothed; sets the correction weight at once |
| 5 | `amount_percent` | Amount | % | 0 | 100 | 100 | Linear | continuous | Divide by 100; 20 ms linear ramp of the fraction |
| 6 | `humanise_percent` | Humanise | % | 0 | 100 | 20 | Linear | continuous | Divide by 100; not smoothed; used from the next analysis |
| 7 | `formant_semitones` | Formant | semitones | −12 | 12 | 0 | Linear | continuous | 20 ms linear ramp in semitones; shelves redesigned per frame while it ramps |
| 8 | `mix_percent` | Mix | % | 0 | 100 | 100 | Linear | continuous | Divide by 100; 20 ms linear ramp of the wet fraction |

A choice value is rounded to the nearest index and clamped to the labels.
Ramps follow the README rule (`R = round(Fs * 20 / 1000)` frames). Used
ramp values of Amount and Mix are clamped to `[0, 1]`.

## Signal flow

For each frame, in this order:

1. Advance the Mix and Amount ramps. If the Formant ramp is not settled,
   advance it and redesign the two formant shelves.
2. Make the mono input: `x = 0.5 * (x_L + x_R)` in stereo, `x = x_0` in
   mono.
3. Push `x` into the pitch detector. If the detector decides on this frame,
   update the correction target and the meters (see "Correction target").
4. Advance the correction one-pole toward `Amount * target`.
5. Request the shifter's hold if the correction is exactly 0, else its
   sweep.
6. Write `x` to the delay line. Read the shifter at a ratio of
   `2^(correction / 1200)`.
7. Run the wet sample through the low and high formant shelves.
8. Make each output channel from its dry input and the wet sample.

## Equations

### Numbers

Audio, the detector history, its difference sums and the musical values
(MIDI notes, cents, weights) are `f32`. The anti-alias filter, the formant
shelves, the shifter phase, the tap delays and the ratio use `f64`. Sums
are taken in index order. The reference uses plain multiply and add, not
fused multiply-add.

### Pitch detector

The detector is a YIN difference function (de Cheveigné and Kawahara,
2002) on a 12 kHz copy of the input.

- **Anti-alias filter.** Two TPT SVF low-pass sections in series
  ([eq.md](eq.md), the `HpLp` low-pass form) at 2 000 Hz, with
  `Q = 0.541196100146197`, then `Q = 1.3065629648763766`: a fourth-order
  Butterworth low-pass at the input rate.
- **Decimation.** Keep every `D`-th filtered frame, `D = Fs / 12000` (4 at
  48 kHz, 8 at 96 kHz), counting from the first frame after a reset:
  frames `D-1, 2D-1, …`. Store `flush(f32(y))` in a 512-sample circular
  history.
- **Hop.** Every `H = 64` stored samples (5.333 ms) the detector **decides**
  on the analysis that it started one hop before, then **starts** a new
  one. It starts only when at least `S = W + L + 1 = 365` samples are
  stored since the reset, with `W = 192` (the window, 16 ms) and
  `L = 172` (the longest lag). Before that, a decision is unvoiced.
- **Start.** Copy the newest `S` samples to a snapshot, newest first:
  `x[i]` is the sample stored `i` samples before the newest. Compute
  `E = (sum_{i<W} x[i]^2) / W`. If `E < 3.1622777e-6` (−55 dBFS RMS) the
  analysis is silent and complete at once. Else set the running sum
  `Σ = 0` and the lag cursor to 1.
- **One lag per frame.** On every input frame, after step 3's push, if the
  lag cursor `τ` is in `1..=L+1`:

  ```text
  d(τ)  = sum_{i<W} (x[i] - x[i+τ])^2
  Σ     = Σ + d(τ)
  d'(τ) = d(τ) * τ / Σ   if Σ > 0, else 1
  τ     = τ + 1
  ```

  The 173 lags take 173 frames, less than one hop at both rates (256 and
  512 frames). The cost is the same on every frame of a hop.
- **Decide.** On the hop frame, before the new start, take the complete
  analysis:
  1. Silent: unvoiced.
  2. Pick: the first `τ` in `12..=172` with `d'(τ) < 0.15`, then step up
     while `τ < 172` and `d'(τ+1) < d'(τ)`. If none is below 0.15, the
     `τ` in `12..=172` with the least `d'` (the first on a tie).
  3. Voicing: the threshold is 0.3 if the detector is voiced now, else
     0.15. If `d'(τ) >= threshold`, unvoiced.
  4. Refine on the raw difference: step up while `τ < 172` and
     `d(τ+1) < d(τ)`, then down while `τ > 12` and `d(τ-1) < d(τ)`.
  5. Parabola: with `a = d(τ-1)`, `b = d(τ)`, `c = d(τ+1)` and
     `k = a - 2b + c`, the offset is `clamp(0.5 (a - c) / k, -1, 1)` if
     `k > 0`, else 0. The period is `P = τ + offset` analysis samples.
  6. Voiced, with the estimate `m = 69 + 12 * log2(12000 / (440 * P))`
     (a MIDI note number with a fraction).

The lag range covers 1 000 Hz (`τ = 12`) to 69.8 Hz (`τ = 172`). The
hysteresis (0.15 on, 0.3 off) keeps a voiced note through small breath and
noise, and the 0.15 pick keeps strong second harmonics from an octave
error. An estimate holds until the next decision. The first analysis
starts at analysis sample 384 (the first hop with 365 samples stored), so
the first voiced decision is at analysis sample 448: input frame
`448 D - 1`, 37.3 ms after a reset.

### Scales

A scale is a set of pitch classes above the root:

| Scale | Classes |
| --- | --- |
| Chromatic | 0 1 2 3 4 5 6 7 8 9 10 11 |
| Major | 0 2 4 5 7 9 11 |
| Minor (natural) | 0 2 3 5 7 8 10 |
| Pent. major | 0 2 4 7 9 |
| Pent. minor | 0 3 5 7 10 |
| Dorian | 0 2 3 5 7 9 10 |
| Mixolydian | 0 2 4 5 7 9 10 |

A note `n` (an integer MIDI note) is in the scale on root `r` if
`(n - r) mod 12` is a class. The **nearest note** to a value `m` is the
note in the scale with the least `|m - n|`, among
`round(m) - 2 ..= round(m) + 2` (`m` clamped to `0..=140`); a tie goes to
the lower note. No scale has a gap above 3 semitones, so the search finds
it. **Scale steps** are in [harmoniser.md](harmoniser.md).

### Correction target

On each decision, with `h` the Humanise fraction (0 in Gridder):

- Unvoiced: target note none, `T = 0` cents, meters `detected = 0`,
  `target = 0`.
- Voiced with estimate `m`: let `c` be the nearest note to `m`.
  - If a target note `t` is held, is in the scale, and
    `|m - c| + 0.1 >= |m - t|`, keep `t`. Else `t = c`. (A new note must
    be 0.1 semitone nearer than the held one.)
  - If no note was held, set the centre `μ = m`. Then
    `μ = μ + (m - μ) * 0.03493088` (a 150 ms time constant at the hop).
  - `p = t + h * clamp(m - μ, -0.5, 0.5)` and
    `T = clamp((p - m) * 100, -100, 100)` cents.
  - Meters: `detected = m`, `target = t`.

Humanise 0 pulls every voiced frame to the note; Humanise 1 keeps the
deviations from the slow centre (vibrato, up to ±0.5 semitone) around the
note.

### Correction ramp

The correction `C` (cents) is a one-pole toward `A * T`, where `A` is the
ramped Amount:

```text
τ_ms = speed_ms                          (Natural)
     = min(speed_ms / 8, 2)              (Gridder)
w    = f32(1 - exp(-1 / (τ_ms * Fs / 1000)))
C    = C + (A * T - C) * w
C    = A * T   if |A * T - C| < 0.001
```

So Gridder reaches its note within a few milliseconds at any Speed, and
Natural glides at the Speed. When the input becomes unvoiced, `T = 0` and
`C` returns to exactly 0 at the same rate.

### Shifter

The shifter is the tap sweep, tap gains and hold of [pitch.md](pitch.md),
with these differences:

- The window is `W = 20 ms` (960 frames at 48 kHz, 1 920 at 96 kHz) here,
  30 ms in the harmoniser.
- The sweep step of each frame comes from that frame's ratio:
  `step = (1 - ratio) / W`, `ratio = 2^(C / 1200)` in `f64`.
- The hold target is 1 when `C == 0` exactly, else 0. The rule of
  pitch.md applies: a change of target to 1 when the hold value is exactly
  0 chooses the kept tap from `w(p) >= 0.5`; the sweep moves only at
  `h == 0`.
- The tap delays have no extra voice delay: `D0 = W q0`, `D1 = W q1`.

The delay line holds `next_pow2(ceil(W) + 3)` samples.

### Formant shelves

Two TPT SVF shelves of [eq.md](eq.md) on the wet sample, in this order,
with `F` the ramped Formant in semitones and `Q = 1/√2`:

| Shelf | Corner | Gain |
| --- | --- | --- |
| Low shelf | 250 Hz | `−0.25 F` dB |
| High shelf | 1 600 Hz | `+0.5 F` dB |

Positive Formant is brighter and thinner (a smaller voice); negative is
darker. At `F = 0` both shelves are exact identities.

### Mix

```text
y_c = (1 - M) * x_c + M * wet,   if M > 0
    = x_c, exactly,              if M <= 0
```

`M` is the ramped wet fraction and `x_c` the channel's own input.

## Meters

| ID | key | name | unit | read | group |
| --- | --- | --- | --- | --- | --- |
| 1 | `detected_midi` | Detected note | none | last | none |
| 2 | `target_midi` | Target note | none | last | none |
| 3 | `correction_cents` | Correction | cents | last | none |

`detected_midi` is the detector's estimate `m` (69.0 is A4, 440 Hz) at the
last decision, 0 while unvoiced. `target_midi` is the target note `t`, 0
while unvoiced. `correction_cents` is the applied correction `C` at the end
of the block, in `[-100, 100]`; it falls to 0 at the correction rate after
the voice stops.

## Latency

The reported latency MUST be **0 frames** at 48 kHz and at 96 kHz. The dry
path is not delayed.

The wet path has a musical delay that the graph compiler does not align
away: each tap reads `W * q` frames back, between 0 and 20 ms; one tap at
phase 0.5 after a reset is exactly **10 ms** late (480 frames at 48 kHz,
960 at 96 kHz). The detector decides 5.33 ms after its window ends, so a
correction starts about 21 ms after the sung pitch that it measures, plus
the Speed.

## Stereo behaviour

A stereo instance sums its input to mono before the detector and the delay
line. Both output channels get the same wet sample. The dry path keeps
each channel.

## Reset and warm-up

Creation allocates the delay line, sets every parameter to its default,
then resets. `reset` clears the detector (filter, history, analysis,
estimate), the delay line and the formant shelf states; sets the shifter
to phase 0.5, holding on tap 0; jumps every ramp to its target; redesigns
the shelves; and clears the target note, centre, target, correction and
meters. No allocation, release, lock or I/O occurs in `process`,
`set_param` or `reset`.

After a reset the output is the input delayed by 10 ms (wet) mixed with
the dry input, until the first voiced decision (37.3 ms at the earliest).
Outputs MUST NOT depend on block boundaries.

## Vector tolerances

The vectors are in `spec/vectors/vocal_tuner.cbor`. Every case runs at both
rates and both widths. Set the listed parameters, reset, then present the
input.

| Case | Stimulus and points | Checks |
| --- | --- | --- |
| `defaults-*` | All five stimuli at the defaults (512 frames at 48 kHz): unvoiced, so a 10 ms delayed copy | Sample error ≤ 1e-3 absolute; every output finite and below 8 |
| `gridder_major_formant-*` | Impulse and sine; Gridder, C major, Formant +4 | As above |
| `sharp_a4_gridder-sine_long` | 450 Hz sine of peak 0.25, 3 200 frames at 48 kHz; Gridder | As above |

The bound of 1e-3 covers rounding in the difference sums: a second
implementation that follows the order above decides on the same frames
with the same notes.

The kernel tests also check, at both rates: 24 log-spaced sines from 72 Hz
to 990 Hz, alone and with a second harmonic 1.5 times as loud, read within
2 cents; noise and a sine 86 dB below full scale are unvoiced; a 450 Hz and a 430 Hz
sine come out at 440 Hz (at least 40 % of the zero-crossing periods within
2.5 cents) with the meters at the detected note, A4 and the correction; in
C major a C# 10 cents sharp goes to D and 10 cents flat goes to C; Gridder
settles more than 50 ms before Natural at the default Speed; Amount 0 is a
bit-exact copy delayed 10 ms and Mix 0 is bit-exact dry; noise is a
bit-exact delayed copy with zero meters; the correction returns to exactly
0 and the shifter holds again after the voice stops; block splits do not
change the output or the meters; and reset gives the output of a fresh
instance.
