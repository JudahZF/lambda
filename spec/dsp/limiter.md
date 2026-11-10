# Limiter

Status: **draft, PC only**, 10 November 2026. Kernel:
`crates/lambda-dsp/src/fx/limiter.rs`, `Limiter`, FX wire code 27. Qubit
does not run this kind yet. The requirements in [README.md](README.md) also
apply.

## Purpose

A look-ahead peak limiter for the main bus and for in-ear monitor mixes. It
protects loudspeakers and ears. For every finite input, no output sample is
above the ceiling: in steady state, during attacks, after parameter changes
and for any split into blocks. The guarantee is on **sample peaks**, not on
inter-sample (true) peaks: see "Ceiling guarantee".

The audio goes through a delay of the look-ahead time. A gain computer on
the undelayed signal finds the gain that each sample needs to meet the
ceiling. A sliding minimum holds that gain over the look-ahead window, a
release stage lets it recover, and a moving average over the window
smooths it. The smoothed gain reaches the needed gain by the time the peak
leaves the delay. The design has no clipper, no oversampling, no key input
and no automatic make-up.

The look-ahead is **fixed at 1.5 ms**. Kernel latency is fixed for the kind
and rate (`Kernel::latency` takes no parameters), and the compiler
compensates it at plan time, so a look-ahead parameter would need a new plan
on each change. 1.5 ms is short enough for in-ear monitors and long enough
for a smooth attack.

## Parameters

Values MUST be finite and inside their ranges. An unknown ID MUST have no
effect.

`Ramp` means the shared 20 ms linear ramp (`Smoother`, `PARAM_RAMP_MS`):
`N = round(0.020 * fs)` frames, 960 at 48 kHz and 1920 at 96 kHz. A new
target starts a full ramp from the current value. The last frame of a ramp
lands exactly on the target. The smoother advances once per frame, before
either channel.

| ID | key | name | unit | min | max | default | taper | kind | smoothing |
| --- | --- | --- | --- | ---: | ---: | ---: | --- | --- | --- |
| 1 | `drive_db` | Drive | dB | 0 | 24 | 0 | linear | continuous | Ramp in dB |
| 2 | `ceiling_db` | Ceiling | dB | -12 | 0 | -1 | linear | continuous | None; the next input frame. The gain path smooths it |
| 3 | `release_ms` | Release | ms | 10 | 1000 | 100 | log | continuous | None; immediate time coefficient |

No parameter has a group.

- `drive_db` is an input gain before the limiter. It pushes the signal into
  the ceiling. At 0 dB the limiter acts only on peaks above the ceiling.
- `ceiling_db` is the largest output sample peak, in dBFS. A change applies
  to the samples that enter after it. Samples already in the delay keep the
  ceiling that they entered with. A lower ceiling therefore reaches the
  output as a look-ahead attack, and a higher ceiling as a release, with no
  step in the gain.
- `release_ms` is the e-fold time of the gain recovery, in the dB domain.
  A change replaces the coefficient before the next frame and keeps the
  state.

## Signal flow

Per frame, in this order. `x_c` is the input of channel c, `n` the frame.

1. Advance the drive ramp. Apply the drive gain to each channel: the driven
   sample `s_c[n]`.
2. Gain computer: from the largest driven magnitude of the frame, the
   needed gain `r[n]` (at most 1) that brings it to the ceiling.
3. Sliding minimum of `r` over the window of the last `W = L + 1` frames:
   `m[n]`.
4. Release: convert `m` to a reduction in dB. A larger reduction is taken
   at once; a smaller one is followed with the release time. Convert back to
   a linear gain `e[n]`, at most `m[n]`.
5. Moving average of `e` over the same `W` frames, in exact integer
   arithmetic: `g_avg[n]`.
6. The applied gain `g[n]` is the smaller of `g_avg[n]` and the needed gain
   of the frame that leaves the delay, `r[n - L]`.
7. Output: `y_c[n] = g[n] * s_c[n - L]`, the driven sample delayed by `L`
   frames.

The detector path is steps 2 to 6, on the undelayed driven signal. The
audio path is steps 1 and 7.

## Equations

### Numbers and flush

`fs` is 48000 or 96000 Hz. Audio, the drive gain, the ceiling gain, `r`, `m`
and `e` are `f32`. The release state is `f64`. The moving-average sum is an
integer. `flush(z)` sets z to +0 when `abs(z) < F`, `F = 1e-20`.

```text
L = round(0.0015 * fs)       // 72 frames at 48 kHz, 144 at 96 kHz
W = L + 1                    // 73 and 145
Q = 2^24                     // the fixed-point scale of the average
```

### Drive and gain computer

```text
d[n]   = 10^(drive_ramp[n] / 20)                  // f32
s_c[n] = flush(d[n] * x_c[n])
a[n]   = max_c(abs(s_c[n]))
c      = 10^(ceiling_db / 20)                     // f32, set on change
```

The needed gain is the largest `f32` value `r` that keeps the rounded
product at or below the ceiling:

```text
if a[n] <= c:
    r[n] = 1
else:
    r[n] = c / a[n]                               // f32 division
    while r[n] * a[n] > c:                        // f32 product
        r[n] = the next f32 below r[n]
```

The loop runs at most a few times: the division is within half a unit in
the last place. `c[n]` below means the ceiling of the frame when `r[n]` was
computed.

### Sliding minimum

```text
m[n] = min(r[k] for k = n - L .. n)
```

Frames before creation or reset count as `r = 1`. The reference keeps a
monotonic deque of (frame, value) pairs in a ring of capacity `W`: push
pops every back entry with a value at or above `r[n]`, then appends; the
front entry leaves when it is older than `L` frames. Each frame is pushed
and popped at most once, so the cost is O(1) amortised per frame and the
memory is fixed. Any method that gives the exact minimum is valid.

### Release

The reduction state `E` (`f64`, dB, starts at 0) follows the reduction that
`m` needs. With `beta_R = -expm1(-1000 / (release_ms * fs))`, computed in
`f64` and rounded to `f32`, as for the dynamics detector:

```text
H[n] = 0                                if m[n] = 1
H[n] = -20 * log10(m[n])                otherwise, in f32
E    = H[n]                             if H[n] > E
E    = E + beta_R * (H[n] - E)          otherwise
E    = flush(E)
e[n] = min(10^(-f32(E) / 20), m[n])     // f32; 1 when E = 0
```

`E >= H[n]` after each frame, so `e[n] <= m[n]` holds also in exact
arithmetic; the `min` removes the rounding of the dB round trip.

### Moving average and applied gain

```text
q[n]     = floor(e[n] * Q)                  // integer, 0 ..= Q
S[n]     = sum(q[k] for k = n - L .. n)     // integer; frames before reset have q = Q
g_avg[n] = f32(S[n] / (W * Q))              // the division in f64
g[n]     = min(g_avg[n], r[n - L])          // frames before reset have r = 1
y_c[n]   = flush(g[n] * s_c[n - L])         // frames before reset have s = 0
```

The reference sizes every buffer for the 96 kHz look-ahead when it is
created, so creation does not allocate. It keeps `S` as a running sum: add `q[n]`, subtract
`q[n - W]`. An integer sum is exact, so it does not drift and gives the same
value for any split into blocks. `floor` keeps `q[n] / Q <= e[n]`.

### Ceiling guarantee

**Claim.** For every frame n and every channel c,
`abs(y_c[n]) <= c[n - L]`, where `c[n - L]` is the ceiling gain in effect
when the sample `s_c[n - L]` entered. With a constant ceiling,
`abs(y_c[n]) <= c` for every sample. The reference meets this exactly, in
`f32`, with no tolerance.

**Proof.** For each k in the averaging window `n - L .. n`, the window of
`m[k]` is `k - L .. k`, and it contains frame `n - L`. So
`m[k] <= r[n - L]`, and `e[k] <= m[k] <= r[n - L]`. Then
`q[k] / Q <= r[n - L]` for each of the W terms, and their mean is at most
`r[n - L]` in exact arithmetic. The `f64` division and the rounding to `f32`
can add half a unit in the last place; step 6 takes the minimum with
`r[n - L]`, so `g[n] <= r[n - L]` exactly. For the frame `n - L`, the
gain computer gives `fl(r * a) <= c`. Because `g[n] <= r[n - L]`,
`abs(s_c[n - L]) <= a[n - L]` and rounding to nearest is monotonic,
`fl(g[n] * abs(s_c[n - L])) <= fl(r[n - L] * a[n - L]) <= c[n - L]`.
`flush` only makes a value smaller. ∎

The moving average carries most of the reduction: the minimum in step 6 is
a guard against the last rounding of the division, not a clipper. At a
settled level the two differ by less than `2^-24` relative.

The guarantee holds for any input whose driven samples are finite
(`abs(x) * 10^(drive_db / 20) < 3.4e38`). It does not depend on the drive
ramp, the release time, a ceiling change or the block size.

**Inter-sample peaks.** The ceiling holds for the samples, not for the
continuous signal that a converter reconstructs from them. A signal can
peak between samples above the ceiling. For example, a sine at `fs / 4`
sampled at ±45° of phase has sample peaks 3.01 dB below its true peak. Set
the ceiling lower where a true-peak limit matters; this kind does not
oversample.

### Attack and release behaviour

For an input that steps at input frame n0 from below the ceiling to a level
that needs `r0`, with the release state at 0: `e` steps to `r0` at n0, and
the average falls linearly over W frames, `g[n0 + k] = 1 - (k + 1) * (1 - r0)
/ W` within `1 / Q`, for k = 0 .. L. The step reaches the output at frame
n0 + L, with `g = r0` exactly (up to the `floor`). Output frames before n0
are not changed. The attack is a linear gain ramp of W frames, ending on the
peak: there is no attack parameter.

After the input falls back below the ceiling at input frame n1, `m` holds
the old minimum for L more frames, then E falls with the release time
constant and `g` follows E through the moving average, about L/2 frames
later. The quiet signal reaches the output at frame n1 + L, as the release
starts.

### Static curve

For a constant input of level `I` dBFS, drive `D` dB and ceiling `C` dBFS,
the settled output level is

```text
O = min(I + D, C)
```

unity slope with the drive gain up to the input level `C - D`, and flat at
the ceiling above it. The settled kernel level is within `2e-5` dB of the
curve. This is the `lambda_dsp::Transfer` law of the kind. Its input axis
is the input level before the drive, the level of the `detector_db` meter.

## Meters

This value adds to `gain_reduction_db()`; it does not change it or the
audio.

| ID | key | name | unit | read | group |
| --- | --- | --- | --- | --- | --- |
| 1 | `detector_db` | Detector level | dB | max | none |

`detector_db` is the largest input sample peak of the last block, before
the drive and the delay, in dBFS: `20 * log10(max(max_n max_c abs(x_c[n]),
F))`. Silence reads -400 dB. A view places this level on the static curve.

`gain_reduction_db()` is `-20 * log10(min_n g[n])` over the frames of the
last block: the largest applied reduction, at the output. It is 0 when no
frame reduces. Both are computed once per block from a running minimum or
maximum. After creation and after reset, `detector_db` reads -inf and the
reduction reads 0 until the next block. The reference vectors hold the
reduction of each block, not `detector_db`; the `lambda-dsp` tests check
it.

## Latency

| System rate | Look-ahead | Latency |
| --- | --- | --- |
| 48000 Hz | 1.5 ms | **72 frames** |
| 96000 Hz | 1.5 ms | **144 frames** |

The latency is the audio delay L. It MUST NOT change with any parameter or
the block size. The kernel declares it; the engine compensates it like any
FX latency (`docs/architecture.md` section 5). An impulse below the ceiling
at frame 0 comes out at frame L, unchanged.

## Stereo behaviour

A stereo instance is linked. Step 2 takes the larger of the two driven
magnitudes; there is one sliding minimum, one release state and one
moving average, and both channels get the same gain `g[n]`. A peak on one
side reduces the other side by the same gain. Swapping the channels swaps
the outputs and does not change the gain. Each channel has its own delay.

## Reset and warm-up

Creation sets the defaults and the reset state. `reset` keeps the
parameter targets and the release time, jumps the drive ramp to its target,
fills the audio delays with 0, the gain-computer history with `r = 1` and
the average with `q = Q` (`S = W * Q`), empties the sliding-minimum deque,
sets `E = 0` and clears the meters. After reset the output equals that of a
new instance with the same targets.

The first L output frames are the zero history. Below the ceiling there is
no other warm-up: the gain is exactly 1 from the first frame. A settled
reduction needs W frames after a level step, and a release needs about
`12 * release_ms` to settle within 0.01 dB.

## Pass-through

With drive 0 dB and every sample of the window at or below the ceiling,
with the release state at 0, the gain is exactly 1 and the output is the
input delayed by L frames, bit for bit (`y_c[n] = x_c[n - L]`), except that
a sample below `F` in magnitude comes out as +0. This holds from creation
and from reset. After a reduction, it holds again once `e` rounds to 1
(the release state below about 2.6e-7 dB) and W more frames have passed.

With drive above 0 dB and no reduction, the output is the input times the
drive gain, delayed by L frames.

## Vector tolerances

Run all vectors at both rates, mono and stereo. In stereo the right input
differs from the left. "Every sample" means every output sample of every
channel.

| Check | Stimulus and parameter points | Required tolerance |
| --- | --- | --- |
| Ceiling, full-scale step | Zero, then a constant of +1.0, then -1.0; drive 0 and 24 dB; ceiling -1 and -12 dBFS; release 10 ms | Every sample `abs(y) <= c` |
| Ceiling, impulse train | Impulses of 4.0 (+12 dBFS) at spacings 1, 2, L/2, L, L + 1 and 2L frames, signs alternating; same points | Every sample `abs(y) <= c` |
| Ceiling, sine burst | 1 kHz and 10 kHz sine at 12 dB above the ceiling, on for 20 ms, off for 20 ms, three times; same points | Every sample `abs(y) <= c` |
| Ceiling, noise | Uniform noise of peak 8 for 0.5 s, then a parameter change each block (drive, ceiling, release) | Every sample `abs(y) <= c[n - L]` |
| Latency | Impulse of 0.5 at frame 0, defaults | Peak at frame L exactly; every other sample exactly 0 |
| Pass-through | Sine of peak 0.5 and the level steps, defaults | Output bits equal the input delayed by L frames |
| Static level | Constant at -10, -1 and +6 dBFS; drive 0 and 6 dB; ceiling -1 and -6 dBFS; after W frames | Settled output `min(I + D, C)` within 0.001 dB |
| Release | Release 100 and 1000 ms; settled 12.04 dB reduction (a constant 4 times the ceiling), then a constant 30 dB below the ceiling | Applied reduction first at or below `exp(-1)` of the settled reduction `round(release_ms * fs / 1000) + L/2` frames after the quiet signal reaches the output (one-based), within 10% or one frame |
| Stereo link | A peak on the left only, right below the ceiling | Equal gain on both sides within 1e-6; right output is right input times the left gain |
| Reset and partition | Block sizes 1, 7, 64 and 1024; parameter changes at fixed frames | PC audio bit-identical; reset replays a new instance |
| Silence | 60 s of zeros after a 12 dB reduction | `E = 0` and every state value is 0 or at least `F` in magnitude |

The reference meets the ceiling exactly. Another implementation MUST meet
`abs(y) <= c * (1 + 2^-20)` on every sample of every case: the ceiling is a
safety property, so no other residual allowance relaxes it. Per audio
sample it MUST also meet
`abs(y_test - y_reference) <= 1e-5 + 2e-3 * abs(y_reference)`, and the
pass-through and latency cases are exact.

The focused Rust tests cover the ceiling on each worst-case stimulus at both
rates, mono and stereo, for block sizes 1, 7, 64 and 1024 (asserted on every
sample); the latency; pass-through; the static curve against
`Transfer`; the release time; stereo linking; 1-frame and 1024-frame
blocks; reset; subnormal-free state after a long silence; and the meters.
Processing, parameter changes, reset and meter reads use no heap
allocation, lock, I/O or blocking call.
