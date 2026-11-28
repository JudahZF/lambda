# De-esser

Status: **reference implemented**, 3 October 2026; the external key is a
**draft**, 28 November 2026. Kernel:
`crates/lambda-dsp/src/fx/deesser.rs`, type `DeEsser`, FX wire code 8.

## Purpose

This is a wideband de-esser. A second-order band-pass filter selects the
sibilance band. A linked RMS detector measures its level. Above the threshold,
a hard-knee, infinite-ratio curve requests full-band attenuation, up to the
amount limit. Attack and release smooth the attenuation in dB. The audio path
has no filter, look-ahead, delay, makeup gain, or band splitting. The
detector can read an external key in place of the input (see "External
key").

## Parameters

All parameters are continuous. The logarithmic taper describes the control
mapping, not the smoothing domain. IDs 1 and 2 keep their stub meanings. ID 3
is the maximum attenuation, now named `amount_db` rather than the unshipped
stub's `range_db`. IDs 4–6 are new.

| ID | key | name | unit | min | max | default | taper | kind | smoothing |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `freq_hz` | Frequency | Hz | 2000 | 16000 | 6500 | Log | continuous | 20 ms linear ramp in Hz |
| 2 | `threshold_db` | Threshold | dB | −60 | 0 | −22 | Linear | continuous | 20 ms linear ramp in dB |
| 3 | `amount_db` | Amount | dB | 0 | 24 | 6 | Linear | continuous | 20 ms linear ramp in dB |
| 4 | `q` | Q | None | 0.25 | 12 | 2 | Log | continuous | 20 ms linear ramp in Q |
| 5 | `attack_ms` | Attack | ms | 0.1 | 50 | 1 | Log | continuous | 20 ms linear ramp in ms |
| 6 | `release_ms` | Release | ms | 5 | 1000 | 80 | Log | continuous | 20 ms linear ramp in ms |

Values passed to `set_param` MUST be finite and inside these ranges. Unknown
IDs have no effect. Multiple parameter writes before a frame apply together
on that frame. An amount of zero gives unity audio gain, but the detector
continues to run.

A parameter write starts a ramp from its current value, including a write
during another ramp. The ramp has N = 960 frames at 48 kHz and N = 1920 frames
at 96 kHz. Let `v0` be the current value and `vt` the new target. The reference
stores `step = (vt − v0) / N` in f32. At each of the next N−1 frames it adds
`step` to the stored value. On frame N it assigns `vt` exactly. It then keeps
that value. All six ramps advance once per frame, before detector processing.
The filter and time coefficients are recomputed from the new smoothed
parameters on each frame of a relevant ramp. Filter state is not cleared.

## Signal flow

For frame n:

1. Advance all parameter ramps. Update the band-pass coefficients from
   frequency and Q, and the ballistics coefficients from attack and release.
2. **Detector path:** filter each original input channel with its own
   band-pass state. Square each band output. Use the larger squared value in
   stereo, or the sole squared value in mono.
3. Integrate that power with a fixed 1 ms exponential average. Convert it to
   RMS dBFS. Apply the threshold and amount curve.
4. Smooth the requested attenuation in dB with attack or release. Clamp it
   again to the current smoothed amount limit.
5. **Gain path:** convert the attenuation to linear gain and multiply each
   original full-band input sample by that same gain. The detector never
   listens to the attenuated output.
6. Update the gain-reduction meter with the largest applied attenuation in
   the current block.

Each frame uses its own new detector result and new attenuation. Block
boundaries do not change processing state or sample output. They only delimit
the gain-reduction meter.

### External key

*Added 28 November 2026.* `DeEsser` takes an external key
(`FxKind::takes_key`); the common rules are in [dynamics.md](dynamics.md),
"External key". With key channels, step 2 filters each key channel `e_c[n]`
(1 or 2 channels) with band-pass state `c` in place of the input channel,
and takes the larger squared value over the key channels. Steps 3 to 6 do
not change: the gain acts on the full-band audio. Without key channels the
kernel is bit-identical to `process`. A listen output gets the band-pass
output of each key channel (of each input channel without a key): the
sibilance that the detector hears. A de-esser keyed from a vocal can thus
duck the sibilance region of another source by the vocal's sibilance.

## Equations

### Numeric convention

Let Fs be 48000 or 96000 Hz. Audio samples, parameters, filter states,
coefficients, detector power, and attenuation states are f32 in the reference.
Band-pass design and exponential coefficient design use f64 and round once
when stored as f32. The formulas below show the operation order. The reference
does not explicitly use fused multiply-add. A Qubit implementation MAY use
another numeric representation if it meets the vector tolerances.

Define `F(x) = 0` when `abs(x) < 1e−20`, otherwise `F(x) = x`. This flush
applies after every filter output, every filter state update, the power
integrator update, the attenuation update, and every audio output. Flushing
power uses the same absolute floor: it is a floor in squared-sample units,
not a floor applied after a square root.

### Detector band-pass

This is the RBJ constant-0-dB-peak band-pass, not the constant-skirt-gain
variant. Let f be the smoothed frequency and Q the smoothed Q:

```text
ω  = 2π f / Fs
α  = sin(ω) / (2 Q)
a0 = 1 + α

b0 = α / a0
b1 = 0
b2 = −α / a0
a1 = −2 cos(ω) / a0
a2 = (1 − α) / a0

H(z) = (b0 + b2 z⁻²) / (1 + a1 z⁻¹ + a2 z⁻²)
```

Calculate ω, α, a0 and each division in f64, then store b0, b2, a1 and a2 as
f32. At fixed coefficients, the gain at f is unity for every Q. DC and Nyquist
are zeros. Q is the digital biquad design parameter; there is no alternate
Hz-bandwidth approximation near Nyquist.

Each channel uses transposed direct form II, with prior states z1 and z2:

```text
band[n] = F(b0 * input[n] + z1)
z1_new  = F(−a1 * band[n] + z2)
z2_new  = F(b2 * input[n] − a2 * band[n])
```

Both state updates use the old z2. Replacing coefficients during a ramp keeps
these states. The band output is used only by the detector.

### RMS level and static attenuation curve

The detector has a fixed 1 ms exponential power average. This is separate
from the user attack and release controls:

```text
ρ = f32(exp(−1000 / (1.0 * Fs)))       # exponential evaluated in f64
p[n] = band[n]²                       # mono
p[n] = max(band_L[n]², band_R[n]²)     # stereo
E[n] = F(ρ * E[n−1] + (1 − ρ) * p[n])

L[n] = 10 log10(E[n])                 # RMS dBFS; E = 0 means −∞
d[n] = clamp(L[n] − threshold_db[n], 0, amount_db[n])
```

The reference computes `1 − ρ`, the energy update, the logarithm
(`0.5 * fast_gain_to_db(E[n])`), the curve, and the per-sample gain
(`fast_db_to_gain(-r[n])`) in f32 (`math.rs` degree-5 minimax polynomials).
When E is zero, it assigns d = 0 without evaluating a logarithm.
There is no RMS-to-peak offset. For a sine with peak amplitude A at the band
centre, the mean band power is A²/2, so its nominal detector level is
`20 log10(A / sqrt(2))`, not `20 log10(A)`. The exponential average has a small
periodic ripple. The attenuation ballistics can also introduce a small
steady-state bias. Implementations MUST preserve these equations, not
substitute a constant ideal sine level.

The static curve has a hard knee and an infinite ratio. With a constant
level L and settled parameters:

```text
L ≤ threshold                       → d = 0
threshold < L < threshold + amount   → d = L − threshold
L ≥ threshold + amount              → d = amount
```

There is no hysteresis, hold, soft knee, or frequency-dependent gain path.

### Attenuation ballistics and output

Let attack and release be the smoothed times in milliseconds. Compute in
f64 and store in f32:

```text
a_attack  = f32(exp(−1000 / (attack_ms  * Fs)))
a_release = f32(exp(−1000 / (release_ms * Fs)))
```

Let r[n−1] be the previous positive attenuation in dB. The comparator uses
the requested d[n] before the final amount clamp:

```text
a[n] = a_attack  if d[n] > r[n−1]
       a_release otherwise

r[n] = F(clamp(d[n] + a[n] * (r[n−1] − d[n]), 0, amount_db[n]))
g[n] = 10^(−r[n] / 20)
output_c[n] = F(input_c[n] * g[n])
```

The reference computes this update and `g` in f32. The final clamp is
mandatory: a falling amount limit can cut an existing attenuation faster
than the release pole. Applied attenuation MUST NEVER exceed the current
smoothed amount. If amount is zero, r is zero and g is exactly one.

These are 1/e time constants in the **dB attenuation** domain. For a constant
request D, fixed parameters, and no active amount clamp:

```text
attack from zero: r[n] = D * (1 − a_attack^n)
release to zero:  r[n] = r[0] * a_release^n
```

At one attack time, attenuation has moved 63.2121% toward D. At one release
time, 36.7879% of the initial attenuation remains. These are not 10–90% times.
The filter and 1 ms RMS integrator add detector response time before this
ballistics response. A waveform level step therefore does not have a pure
single-pole attenuation response.

For the meter, start `block_reduction_db` at zero on each `process` call.
After every frame, assign `max(block_reduction_db, r[n])`. The reported value
is positive dB and is the largest attenuation actually applied in that call.
It is not the requested attenuation or a running maximum across calls.

## Meters

*Added 9 November 2026* (PC only until Qubit adopts it). This value adds to
`gain_reduction_db()`; it does not change it or the audio.

| ID | key | name | unit | read | group |
| --- | --- | --- | --- | --- | --- |
| 1 | `detector_db` | Detector level | dB | max | none |

`detector_db` is `max(L[n])` over the frames of the last block: the RMS band
level in dBFS that the static curve reads, `10 log10(max(E[n]))`. E = 0
reads -inf. A view places this level on the static transfer curve. After
creation and after reset it reads -inf until the next block. The reference vectors do not hold meter values; the `lambda-dsp` tests
check them.

## Latency

| Rate | Added audio latency |
| --- | --- |
| 48 kHz | 0 frames |
| 96 kHz | 0 frames |

Latency does not depend on any parameter. The detector has filter and
integration response time, but it does not delay the audio path. There is no
look-ahead. With amount zero, an input impulse exits at the same frame.
Engine pipeline latency is outside this kernel.

## Stereo behaviour

Stereo is linked. Left and right have independent band-pass histories and
share the coefficients. The detector takes the maximum of the two
instantaneous squared band outputs **before** power averaging. There is one
power integrator and one attenuation state. The same gain is applied to both
full-band channels. There is no channel sum, power sum, or average of left
and right. Dual-mono and equal opposite-polarity inputs produce the same
attenuation as mono; swapping left and right does not change it. A louder
sibilant channel also attenuates a quiet or nonsibilant channel.

## Reset and warm-up

Creation sets the parameters to the table defaults, with settled ramps.
It designs coefficients at those values. Both channels' band-pass states,
shared power, attenuation, and meter start at zero. All state has fixed size;
no allocation is needed, including at creation.

`reset` MUST:

- keep every parameter target and jump its ramp to that target;
- redesign band-pass, attack, and release coefficients at those values;
- clear both band-pass states, power, attenuation, and the meter to zero.

Processing can start immediately. There is no prefill or unreported audio
delay. Startup output is part of the reference vector: initial attenuation
is zero, then follows the detector and ballistics. For steady-state
measurements at arbitrary parameter points, use a constant stimulus for at
least `20 + 100 + 10 * max(attack_ms, release_ms)` milliseconds, rounded up to
whole frames. The first term covers a parameter ramp, 100 ms covers the
slowest permitted band-pass and RMS settling, and the last term covers the
attenuation tail. This is a conservative measurement warm-up, not latency.
At the defaults, 1 second is sufficient. Ripple remains after warm-up and
MUST NOT be removed by the implementation.

## Vector tolerances

Render both rates and both widths unless a check specifies mono. Parameter
writes occur before the named frame. Do not reset after a write in an
automation vector. Start other vectors in the reset state at the named
parameter targets. Input and output vectors MUST include startup as well as
steady-state frames. Reference sample arithmetic is defined above; exact
bit identity is required only for block-partition checks on the same
implementation.

Unless a check names another partition, reference vectors render in blocks
of 1024 frames starting at frame 0. The last block may be shorter.
Implementations without blocks report the maximum r[n] over the same frame
ranges.

| Check | Stimulus and parameter points | Required result and tolerance |
| --- | --- | --- |
| Band centre and Q | Mono centre sines at 2000, 6500, 16000 Hz; peak 0.5; Q = 0.25, 2, 12. Threshold −18 dB, amount 12 dB, attack 1 ms, release 80 ms. | After warm-up, output/input RMS attenuation is within 0.5 dB of `20 log10(0.5 / sqrt(2)) + 18 = 8.969100 dB`. Detector-only reference tests also check unity centre gain within 0.01 dB. |
| Below-band rejection | Mono 200 Hz sine, peak 0.5; frequency 6500 Hz, Q 2, threshold −18 dB, amount 12 dB, attack 1 ms, release 80 ms. | No triggered attenuation; output/input RMS change below 0.01 dB and meter below 0.01 dB. Reference output is exactly the input. |
| Static curve | Centre 6500 Hz sine, peak 0.5; Q 2, amount 12 dB. Threshold = −6, −12, −18, −30 dB; attack 1 ms, release 80 ms. | Nominal steady attenuation = 0, 2.969100, 8.969100, 12 dB. RMS-ratio attenuation and block meter each within 0.5 dB. |
| Maximum amount | Centre 6500 Hz sine, peak 0.9; Q 2, threshold −60 dB. Amount 6 dB, then write 1 dB after 1 second, then 0 dB after a further 40 ms. | Every sample's applied attenuation is at most the current ramped amount, with at most 0.01 dB numeric excess in a non-f32 implementation. Settled attenuation is within 0.01 dB of each amount. Amount zero gives unity gain. |
| Attack and release | Internal unit check: precharge E to 0.25, r to zero, then p = 0.25, threshold −20 dB, amount 24 dB. Attack 0.1, 1, 50 ms. For release, set E and p to zero, retaining r; release 5, 80, 1000 ms. | Compare against the constant-request pole equations. At a time constant rounded to frames, attenuation differs by at most 0.01 dB. This check isolates the ballistics without a public test hook. Use waveform-step audio vectors for the end-to-end comparison. |
| Detector and waveform steps | 6500 Hz sine, Q 2, threshold −18 dB, amount 12 dB. Peak changes from 0.01 to 0.5 at 100 ms and returns at 300 ms. Attack/release pairs = (0.1, 5), (1, 80), (50, 1000) ms. | Compare the full output and meter traces, including detector startup. Per-sample output error ≤ 2e−4 full scale; each block meter error ≤ 0.1 dB. No single-pole approximation is allowed for the waveform step. |
| Stereo link | Left 6500 Hz sine, peak 0.5; right the same sine at peak 0.25 with opposite polarity. Repeat with channels swapped, and with right a 200 Hz probe at peak 0.1. Threshold −18 dB, amount 12 dB, Q 2. | The louder band's attenuation matches mono within 0.01 dB. Both channels use one gain; full output residual ≤ 2e−4 full scale. Opposite polarity MUST NOT cancel the detector. |
| Automation and partition | Centre sine, peak 0.5. At frame 0 write frequency 16000 Hz, Q 12, threshold −40 dB, amount 24 dB, attack 50 ms, release 5 ms. Retarget frequency to 2000 Hz and Q to 0.25 halfway through their first 20 ms ramp. Render 4096 frames in blocks of 1024 and in repeating blocks of 1, 7, 31, 257, with the same frame-indexed writes. | The same implementation's output vectors are bit-identical across partitions. Compare other implementations within 2e−4 full scale and block meters within 0.1 dB. Meter maxima are aggregated over the same frame ranges. Ramps last a fresh 20 ms on retarget and reach targets exactly. |
| Reset, silence and latency | Excite both channels, change targets, then reset. Compare with a fresh instance reset at those targets. Also render silence and a peak-0.5 impulse with amount zero. | Reset outputs match the fresh instance: exact for the reference, residual ≤ 2e−4 full scale for other implementations. Reset meter and zero-input initial state are zero. An impulse with amount zero has only its original nonzero frame; residual ≤ 1e−6 full scale. Recursive state below 1e−20 is flushed. |

Use at least the last 4096 warmed-up frames for RMS ratios. For arbitrary
sine frequencies, use the same frame range for input and output. Meter checks
use the exact block maximum from the reference, not the nominal ideal sine
level when checking residual error. Frequency sweeps, impulses and seeded
band-limited noise bursts MUST also meet the general per-sample residual
bound of 2e−4 full scale for nominal inputs within ±1. General block meter
error is at most 0.1 dB. The 0.5 dB static-curve tolerance includes the
specified detector ripple and attenuation bias; it does not permit a
different curve or peak-normalized detector.
