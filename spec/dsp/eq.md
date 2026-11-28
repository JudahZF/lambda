# EQ

Status: **reference contract**, 3 October 2026; `Eq12` is a **draft, PC
only**, 28 November 2026. Kernel:
`crates/lambda-dsp/src/fx/eq.rs`. FX kinds: `EqBand` (1), `HpLp` (2),
`Eq4` (3), `Eq8` (4), and `Eq12` (28). Qubit does not run `Eq12` yet.

## Purpose

`EqBand` is one bell, low-shelf, or high-shelf band. `Eq4` and `Eq8` apply
four or eight independent bands in series. `Eq12` applies twelve
independent bands in series; each band is a bell, a shelf, or a 12 dB/oct
high-pass or low-pass with the band's Q. `HpLp` is a second- or fourth-order
Butterworth high-pass or low-pass filter. The filters use the Cytomic/Andrew
Simper topology-preserving-transform (TPT) state-variable filter (SVF).
The settled band responses match the Robert Bristow-Johnson (RBJ) Audio EQ
Cookbook with the Q convention specified below. The sample rates are 48 000
and 96 000 Hz. There is no clipping, limiter, oversampling, or look-ahead.

## Parameters

The caller MUST pass finite values in the descriptor range. Choice and toggle
values MUST be whole numbers. Unknown IDs have no effect. A logarithmic taper
is a control mapping; it does not change the smoothing domain.

### EqBand

| ID | Key | Name | Unit | Min | Max | Default | Taper | Kind | Smoothing |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `shape` | Shape | none | 0 | 2 | 0 | linear | choice: 0 Bell, 1 Low shelf, 2 High shelf | 20 ms shape-weight morph, below |
| 2 | `freq_hz` | Frequency | Hz | 20 | 20 000 | 1 000 | log | continuous | 20 ms, linear Hz |
| 3 | `gain_db` | Gain | dB | −18 | +18 | 0 | linear | continuous | 20 ms, linear dB |
| 4 | `q` | Q | none | 0.1 | 10 | 0.707 | log | continuous | 20 ms, linear Q |
| 5 | `enabled` | Enabled | none | 0 | 1 | 1 | linear | toggle | 20 ms, linear dry/wet weight |

### Eq4 and Eq8

For band number `n`, replace `{n}` in the following table with that number.
This table expands to the full parameter list: `n = 1..4` for `Eq4` and
`n = 1..8` for `Eq8`. Bands are numbered from one, not zero. An ID such as
`16n + 2` means integer multiplication and addition, not concatenation.
The first band's IDs are 17–21; the last band's IDs are 65–69 or 129–133.
Each band's settings and state are independent. The descriptors put band
`n` in group `Band n`, index `n`.

| ID | Key | Name | Unit | Min | Max | Default | Taper | Kind | Smoothing |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 16n + 1 | `band{n}_shape` | Band {n} shape | none | 0 | 2 | 0 | linear | choice: 0 Bell, 1 Low shelf, 2 High shelf | 20 ms shape-weight morph |
| 16n + 2 | `band{n}_freq_hz` | Band {n} frequency | Hz | 20 | 20 000 | See frequency list below | log | continuous | 20 ms, linear Hz |
| 16n + 3 | `band{n}_gain_db` | Band {n} gain | dB | −18 | +18 | 0 | linear | continuous | 20 ms, linear dB |
| 16n + 4 | `band{n}_q` | Band {n} Q | none | 0.1 | 10 | 0.707 | log | continuous | 20 ms, linear Q |
| 16n + 5 | `band{n}_enabled` | Band {n} enabled | none | 0 | 1 | 1 | linear | toggle | 20 ms, linear dry/wet weight |

Default frequencies in band-number order:

- `Eq4`: `[120, 480, 2000, 8500]` Hz.
- `Eq8`: `[60, 120, 250, 500, 1000, 2000, 4000, 8000]` Hz.

### Eq12

`Eq12` has the band table of Eq4 and Eq8 for `n = 1..12`: the first band's
IDs are 17–21 and the last band's are 193–197. Only the shape choice
differs: it has five values.

| ID | Key | Name | Unit | Min | Max | Default | Taper | Kind | Smoothing |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 16n + 1 | `band{n}_shape` | Band {n} shape | none | 0 | 4 | 0 | linear | choice: 0 Bell, 1 Low shelf, 2 High shelf, 3 High-pass, 4 Low-pass | 20 ms shape-weight morph |

Default frequencies in band-number order: `[40, 63, 100, 160, 250, 400,
630, 1000, 1600, 2500, 4000, 8000]` Hz. At the defaults every band is a
flat bell, so `Eq12` is transparent.

### HpLp

| ID | Key | Name | Unit | Min | Max | Default | Taper | Kind | Smoothing |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `mode` | Mode | none | 0 | 1 | 0 | linear | choice: 0 High-pass, 1 Low-pass | 20 ms, linear output mix M |
| 2 | `slope` | Slope | none | 0 | 1 | 0 | linear | choice: 0 12 dB/oct, 1 24 dB/oct | 20 ms, linear order morph U |
| 3 | `freq_hz` | Frequency | Hz | 10 | 20 000 | 80 | log | continuous | 20 ms, linear Hz |

`HpLp` is active at its default settings. It does not have an internal enable
parameter. Insert bypass is outside this kernel.

### Exact ramp rule

All ramps use the shared `Smoother`. A ramp has `N = round(0.020 Fs)` frames:
960 at 48 kHz, 1920 at 96 kHz. There is no exponential time constant.

On every accepted `set_param`, including a repeated target, the affected
smoother stores the target `t`, sets `remaining = N`, and sets
`step = (t − current) / N`. These operations use binary32 arithmetic.
Before filtering each frame:

1. If `remaining > 1`, decrement it and set `current = current + step`.
2. If `remaining == 1`, set `current = t` exactly and set `remaining = 0`.
3. If it is zero, keep `current` unchanged.

A new target during a ramp restarts a full N-frame ramp from the current
value. A parameter command takes effect before the next frame processed.
Smoothers advance once per frame, not once per channel or band-processing
block. When several parameters are set before that frame, all of their new
ramps start on that frame. Shape changes set all three shape-weight targets
as one operation.

For a band shape, keep three smoothers in Bell/Low shelf/High shelf order.
They start at `[1, 0, 0]`. Selecting a shape sets its weight target to one
and the other two targets to zero. At each frame, clamp each smoothed weight
to `[0,1]` and divide it by the sum of the three clamped weights. The sum
is positive for every valid command sequence. This normalization removes
binary32 accumulation drift. Use the normalized weights to morph the
`g`, `k`, and output-mix design values as specified below. A choice change
is not an immediate coefficient switch or a reset of filter state.

The band's enable weight E, HP/LP mode weight M, and HP/LP order weight U
are also clamped to `[0,1]` after smoothing. They do not have a threshold
or a discrete switch at their midpoint.

## Signal flow

The PC reference uses this order for every frame:

1. Advance all relevant smoothers once.
2. Recompute coefficients on a frame-counted 16-frame control grid whenever any
   design smoother was moving at the start of the frame: on the first frame of
   a design ramp (after any accepted design `set_param` or `reset`), every 16th
   frame while a design smoother moves, and on the final settling frame when
   all design smoothers settle. Keep the coefficients cached once all design
   smoothers settle. A change of enable alone does not need new filter
   coefficients.
3. Run the filter recurrence separately for each channel, skipping dry bands
   and an off second `HpLp` section as specified below.
4. Form the filtered output and any dry/wet or order mix.
5. Round the output to binary32 and flush values below the flush floor.

`EqBand` runs one band. `Eq4`, `Eq8` and `Eq12` run bands 1 through 4, 8
or 12 in order.
Each band rounds and flushes its output before passing it to the next band.
When a band's enable weight is settled at `0`, or its gain is settled at `0` dB
with no cut shape active or moving, the band is dry: its filter recurrence is
skipped, its state is zeroed when entering the dry state and kept at zero, and
only the binary32 subnormal flush applies to its output. A later gain, enable,
or cut ramp starts cleanly from zero state.

`HpLp` runs its first section on the input. When the order weight `U` is
settled at `0` (12 dB/oct), the second section is skipped and its state is
zeroed and kept at zero; only the first section's output is rounded and
flushed. Otherwise (`U > 0` or the slope smoother is moving), the second
section receives the first section's output before any binary32 rounding, the
order mix selects `y1 + U (y2 − y1)`, and only the final mixed output is
rounded to binary32.

The PC processing order and 16-frame coefficient update clock MUST NOT depend
on the size of a `process` call. The grid counts processed frames from each
ramp start or reset, not input block edges. Splitting the same input and
parameter events into different valid block sizes gives identical PC output.

Qubit MAY design coefficients in control software and load its active/shadow
banks on a coarser clock. It does not need per-sample `tan`, power, square-root,
or division operations in its audio datapath. Its coefficient update schedule
MUST use audio frame offsets, not input block edges. FPGA transients need not
match the PC waveform sample for sample. They MUST meet the finite-state and
peak bounds below and reach the specified response after the final target
coefficients are installed and the signal has settled.

**Qubit agreement gate:** before generating FPGA morph or sweep vectors,
Lambda and Qubit MUST agree on the bank-update schedule, the maximum delay
from the end of a parameter ramp to installation of its final coefficients,
and the signal warm-up at each settled checkpoint. Record these in the vector
metadata. This spec does not claim that Qubit has accepted such a schedule.
Do not generate FPGA per-sample transient pass/fail vectors from the PC output.

## Equations

### Numbers and frequency mapping

Inputs and outputs use IEEE 754 binary32. The PC implementation computes
**and stores** coefficients, intermediate audio, and recursive filter state
in IEEE 754 binary64. Smoothed parameter values remain binary32 and are
promoted to binary64 before coefficient design.

This is an explicit exception to the usual binary32 coefficient storage.
At 10 Hz and 96 kHz, direct-form biquad coefficients cause near-cancellation
in the denominator. The TPT state coordinates avoid that direct form;
binary64 state and coefficients also keep low-frequency, high-Q error well
below the 0.05 dB response tolerance. They leave more margin during fast
frequency and shape changes. Qubit MAY use a different number format, but
MUST meet the same response and vector tolerances. It MUST NOT replace this
with a binary32 direct-form biquad and assume that it is equivalent.

Let Fs be the integer sample rate in Hz. Apply this limit at every design
update, after smoothing:

```text
f = min(smoothed_freq_hz, 0.49 Fs)
g0 = tan(π f / Fs)
```

The 0.49 Fs ceiling keeps every tangent finite and below Nyquist. No exposed
frequency reaches it at either supported rate: 20 000 < 23 520 < 47 040 Hz.
It does not change the requested parameter target. There is no further
frequency compensation. The tangent is the bilinear-transform prewarp.

The flush floor F is the binary32 value of `1e-20`, promoted to binary64
when it is used for binary64 state. The magnitude comparison is strict:
`abs(value) < F` becomes positive zero; equality is not flushed. Apply this
to each updated recursive state every frame. Apply the binary32 version to
every final output, and to the output of every band in a multi-band EQ.
There is no additional dither, rounding to fixed point, or saturation.

### Shared TPT SVF section

A section has positive design values g and k, and output mix `[m0,m1,m2]`.
Compute and cache:

```text
a1 = 1 / (1 + g (g + k))
a2 = g a1
a3 = g a2
```

There are two state values `ic1` and `ic2` per channel. Both start at zero.
For input x and the old state values, evaluate in this order:

```text
v3 = x − ic2
v1 = a1 ic1 + a2 v3
v2 = ic2 + a2 ic1 + a3 v3
next_ic1 = flush(2 v1 − ic1)
next_ic2 = flush(2 v2 − ic2)
y = m0 x + m1 v1 + m2 v2
```

Store `next_ic1` and `next_ic2` for the next frame. The output uses v1 and
v2 from this frame, not the flushed new states. Useful outputs are
`low_pass = v2`, `band_pass = v1`, and `high_pass = x − k v1 − v2`.
The topology and integrator states do not change during parameter ramps.
Every morphed g and k remains positive.

### Band design and shape morph

Let G be the smoothed gain in dB, and Q the smoothed Q:

```text
A = 10^(G / 40)
```

A is the square root of the amplitude gain, not the amplitude gain itself.
Compute A and √A once per band design update and share them across the active
shapes. Compute the design for each shape that has a positive normalized weight:

| Shape | g | k | m0 | m1 | m2 |
| --- | --- | --- | --- | --- | --- |
| Bell | g0 | 1/(Q A) | 1 | k(A² − 1) | 0 |
| Low shelf | g0/√A | 1/Q | 1 | k(A − 1) | A² − 1 |
| High shelf | g0√A | 1/Q | A² | k(1 − A)A | 1 − A² |
| High-pass (`Eq12` only) | g0 | 1/Q | 1 | −k | −1 |
| Low-pass (`Eq12` only) | g0 | 1/Q | 0 | 0 | 1 |

The two cut rows are the HpLp section design below with `k = 1/Q`: a
second-order high-pass or low-pass at f whose gain at f is Q (−3.01 dB at
Q = 1/√2, the Butterworth). They do not use A: a cut ignores the gain.

Use each row's own k in that row's output-mix formula. Then take the
normalized weighted sum of g, k, m0, m1, and m2 across the shapes. Compute
`a1/a2/a3` from the resulting g and k, not from a weighted sum of the
`a1/a2/a3` coefficients. This is one SVF with a continuous design morph,
not three filters in parallel. Intermediate shape responses need not be
RBJ band responses. The endpoints MUST match them.

If the smoothed G is exactly zero while a ramp still moves and no cut shape has
a positive weight, override the final output mix with `[1,0,0]`. Once gain is
settled at zero with no cut shape active or moving (or enable is settled at
zero), the band is dry: skip the recurrence and keep its state at zero. This
makes a flat or disabled band transparent, including during a change between
bell and shelf shapes, except for the output flush below F. A cut is not
transparent at 0 dB. A morph between a band shape and a cut blends the rows as
above. For `EqBand`, `Eq4` and `Eq8` no cut has a weight, so the rule is
unchanged.

After the SVF output y, apply the band's clamped enable weight E:

```text
band_output = x + E (y − x)
```

Round and flush `band_output`. E=0 is dry; E=1 is the filtered signal. When
gain or enable settles to zero, clear the band's state to zero.

### RBJ reference and shelf Q convention

For a settled shape, define `ω0 = 2π f/Fs`, `c = cos(ω0)`,
`α = sin(ω0)/(2Q)`, and `β = 2√A α`. The reference transfer is
`H(z) = (b0 + b1 z⁻¹ + b2 z⁻²)/(a0 + a1 z⁻¹ + a2 z⁻²)` with the
following **unnormalized** coefficients. These reference a-values are not
the TPT `a1/a2/a3` values above.

```text
Bell:
  b = [1 + αA,             −2c,                  1 − αA]
  a = [1 + α/A,            −2c,                  1 − α/A]

Low shelf:
  b = [A((A+1) − (A−1)c + β),
       2A((A−1) − (A+1)c),
       A((A+1) − (A−1)c − β)]
  a = [(A+1) + (A−1)c + β,
       −2((A−1) + (A+1)c),
       (A+1) + (A−1)c − β]

High shelf:
  b = [A((A+1) + (A−1)c + β),
       −2A((A−1) + (A+1)c),
       A((A+1) + (A−1)c − β)]
  a = [(A+1) − (A−1)c + β,
       2((A−1) − (A+1)c),
       (A+1) − (A−1)c − β]
```

Shelves use Q, **not** the Cookbook's shelf slope S parameter. If a design
uses S internally, the exact relation is
`1/Q² = (A + 1/A)(1/S − 1) + 2`. In particular, Q=1/√2 corresponds to
S=1. The descriptor default is the literal binary32 value 0.707, not an
exact 1/√2. Q above 1/√2 can produce shelf overshoot; this is intentional.
Do not clamp a shelf Q to obtain a monotonic shelf. Bell magnitude at f
is G dB. Shelf magnitude at f is G/2 dB. A low shelf tends to G dB at DC
and 0 dB at Nyquist; a high shelf tends to 0 dB at DC and G dB at Nyquist.
These endpoint statements describe the transfer function, not finite
warm-up output.

### HpLp design and order/mode morph

Let M be the smoothed low-pass mode weight and U the smoothed fourth-order
weight. Their settled values are 0 or 1. Both sections use g=g0. Set:

```text
k12 = √2                      Q12 = 1/√2 ≈ 0.7071067811865476
k24_first = 2 cos(π/8)         Q24_first ≈ 0.541196100146197
k24_second = 2 cos(3π/8)       Q24_second ≈ 1.306562964876377
k_first = k12 + U (k24_first − k12)
k_second = k24_second
```

For each section with its own k, set its output mix to:

```text
m0 = 1 − M
m1 = −(1 − M) k
m2 = 2M − 1
```

Thus M=0 selects its high-pass output and M=1 selects its low-pass output.
Run the first section on x to obtain y1. Run the second section on y1 to
obtain y2. The final output is:

```text
y = y1 + U (y2 − y1)
```

At U=0 only the first section is audible, with Q12. At U=1 the two
fourth-order Butterworth sections are cascaded, low-Q first. Do not cascade
two Q12 sections to produce 24 dB/oct: that gives −6 dB, not −3 dB, at f.
During a mode or order morph, the response is defined by these equations;
it is not required to be Butterworth until the ramp settles.

For settled parameters, let `r = tan(π probe_hz/Fs)/tan(π f/Fs)` and let
p be 2 for 12 dB/oct or 4 for 24 dB/oct. The exact digital magnitude is:

```text
low_pass_db  = −10 log10(1 + r^(2p))
high_pass_db = −10 log10(1 + r^(−2p))
```

At the corner, both modes are `−10 log10(2) ≈ −3.01029995664` dB.
The slope labels describe the asymptotic analog slopes under the bilinear
frequency mapping. Near Nyquist, an unwarped frequency octave is not an
analog octave. Even at low frequencies, the first stopband octave has
magnitude about −12.3045 dB or −24.0993 dB, not exactly −12 or −24 dB.
Use the equation above, not a straight-line approximation, for vector checks.

### Number-format bounds

The following intervals enclose every allowed parameter value, including
shape, mode and order morphs. The limits are rounded outward. The band rows
cover EqBand and every Eq4/Eq8 band, not the gain of the whole cascade. They
are conservative storage limits, not necessarily attainable extrema: the
coefficient limits allow g and k to vary independently within their bounds.
Binary32 ramp drift is well inside the rounding margin.

| Value | Bands, 48 kHz | Bands, 96 kHz | HpLp section, 48 kHz | HpLp section, 96 kHz |
| --- | --- | --- | --- | --- |
| g | [7.79e-4, 6.266] | [3.89e-4, 1.289] | [6.54e-4, 3.733] | [3.27e-4, 0.768] |
| k | [0.03548, 28.184] | [0.03548, 28.184] | [0.7653, 1.848] | [0.7653, 1.848] |
| m0 | [0.1258, 7.944] | [0.1258, 7.944] | [0, 1] | [0, 1] |
| m1 | [−51.250, 24.637] | [−51.250, 24.637] | [−1.848, 0] | [−1.848, 0] |
| m2 | [−6.944, 6.944] | [−6.944, 6.944] | [−1, 1] | [−1, 1] |
| a1 | [0.004611, 0.999972] | [0.025663, 0.999987] | [0.045820, 0.999499] | [0.332598, 0.999750] |
| a2 | [0.0007629, 0.491285] | [0.0003856, 0.491285] | [0.0006537, 0.361616] | [0.0003270, 0.352620] |
| a3 | [5.94e-7, 0.969803] | [1.50e-7, 0.613438] | [4.27e-7, 0.783162] | [1.07e-7, 0.270575] |

For these bounds, `a1` decreases with g and k, and `a3` increases with g and
decreases with k. The upper bound of `a2 = g/(1 + g² + gk)` occurs at g=1,
if that g is in range, with the smallest k. These facts give safe coefficient
limits from the g/k ranges without assuming a particular shape.

A signed 32-bit coefficient with 28 fractional bits has range approximately
±8. It cannot hold the full k or m1 ranges. For the 10 Hz, 96 kHz HpLp
corner, a3 can be about 1.0703e-7. That format's step of 3.7253e-9 is about
3.5% of this value. An implementation SHOULD use an a3 quantization step of
at most 1e-10 (about 0.1% at that corner), or store g and k and derive a3
internally with comparable product precision. This is an absolute step, not
1e-9 relative precision. A format choice MUST still pass the realised-transfer
and rendered-response checks; this sizing guidance does not prove compliance.

### Realised transfer-function check

The unit tests compute the transfer of the stored TPT coefficients, not
only the nominal analog design. Ignoring the state flush far below the
vector tolerance, use the two-state recurrence `s_next = B x + T s_old`:

```text
T = [[2a1 − 1,  −2a2],
     [2a2,       1 − 2a3]]
B = [2a2, 2a3]
C = [m1 a1 + m2 a2, −m1 a2 + m2(1 − a3)]
D = m0 + m1 a2 + m2 a3
H(z) = D + C (z I − T)^−1 B
```

Evaluate at `z = exp(j 2π probe_hz/Fs)`. A settled Eq4/Eq8 transfer is the
product of its enabled band transfers. A partly enabled band has transfer
`1 + E(H − 1)`. A settled fourth-order HpLp transfer is the product of its
two section transfers. This analytic check is supplemented with rendered
steady-state sine checks so a recurrence error cannot hide in design math.

## Latency

| Kind | 48 kHz | 96 kHz |
| --- | --- | --- |
| EqBand | 0 frames | 0 frames |
| HpLp | 0 frames | 0 frames |
| Eq4 | 0 frames | 0 frames |
| Eq8 | 0 frames | 0 frames |
| Eq12 | 0 frames | 0 frames |

These are added pipeline delays. IIR phase and group delay remain part of
the specified filter response. They are not separate alignment delay values.
There is no parameter-dependent delay and no block buffer.

## Stereo behaviour

Left and right use the same coefficients and parameter ramp clock. Each
channel has its own two integrator states per section/band. There is no
cross-feed, stereo detector, or gain linking. A stereo instance with a silent
right input and cleared state MUST leave the right output silent while the
left processes audio. Mono uses the same recurrence and ramp clock as the
left channel of a stereo instance.

## Reset and warm-up

Creation starts all parameters at their descriptor defaults, all smoothers
settled, and all signal state at zero. `reset` clears every integrator on both
channels and both HpLp sections. It keeps the parameter targets, jumps all
smoothers to those targets, and recomputes coefficients from them. It does
not restart a ramp, retain an old tail, or change a target. Reset is an
explicit discontinuity; it is not a click-free audio command.

There is no hidden warm-up stage or mute. Processing begins on the first
frame. Coefficients are already valid. Signal state then develops from zero.
Response measurements MUST exclude the settling transient. A parameter
change also has its full 20 ms ramp before the target response is measured.

For the single-band test points below, discard eight seconds of a continuous
sine, then measure the next one second. This covers the slow bell at 20 Hz,
+18 dB, Q=10 at both rates. Ordinary 1 kHz tests use one second of warm-up.
For HpLp corner sine tests at 1 kHz, use one second of warm-up. A response
check computed from the settled transfer function needs no signal warm-up.
A time-domain vector for repeated extreme bands SHOULD discard at least
12 seconds, or prove convergence from the poles of its cascade. Such a
cascade can settle slower than a single band even though its poles are
individually stable. Flat or disabled bands are dry immediately; their
inaudible states still develop while processing.

## Vector tolerances

All checks apply at both sample rates. Use finite audio at nominal full
scale ±1 unless a lower amplitude is stated. An implementation MUST NOT
hard-clip a boosted output to ±1. Separate parameter events occur at exact
frame offsets, independent of input block partition. These are initial
cross-implementation tolerances, not a requirement for bit-identical FPGA
arithmetic.

| Check | Stimulus and parameter points | Required result |
| --- | --- | --- |
| RBJ magnitude | Each shape; f = 20, 60, 1 000, 16 000, 20 000 Hz; G = −18, −6, +6, +18 dB; Q = 0.1, 0.707, 10. Probe 10, 20, 40, 100, 500, 1 000, 4 000, 10 000, 20 000 Hz and f. Reset after setting parameters. | Error against the RBJ transfer above ≤0.05 dB at every point. The PC test evaluates the realised coefficients. |
| Rendered band response | 0.1-amplitude sine at f. Bell: f=20 Hz, G=+18 dB, Q=10, discard 8 s; bell and low shelf: f=1 000 Hz, G=+12 dB, Q=0.707, discard 1 s; high shelf: f=1 000 Hz, G=−12 dB, Q=0.707, discard 1 s. Measure 1 s RMS power ratio. | Bell is G dB; shelves are G/2 dB; error ≤0.05 dB. |
| Butterworth corner | Both modes and slopes; f = 10, 100, 1 000, 20 000 Hz. Evaluate the realised transfer at f. Also render 0.1-amplitude 1 kHz sines with f=1 kHz, discard 1 s, measure 1 s. | −3.01029995664 dB ±0.05 dB. |
| Butterworth stopband octave | Same points; high-pass probe f/2; low-pass probe min(2f, 0.45 Fs). The latter limits only the probe, not the corner. | Exact warped Butterworth formula above ±0.05 dB. An octave at 20 kHz can be outside the digital passband, so do not evaluate above Nyquist. |
| Flat transparency | EqBand/Eq4/Eq8/Eq12 at defaults; also Eq4 with zero gains, f=20 Hz, Q=10, alternating shelf shapes set without reset. Input `sin(0.1n)`, 4 096 frames. | PC output equals input exactly except values below F. Other implementations: absolute error ≤2e-6 per sample. Flatness holds during the parameter ramps. |
| Series order and numbered IDs | 512-frame impulse of amplitude 0.5. For zero-based index i=0..3 or 0..7: shape=i mod 3, f=60·2^i Hz, G=+6 dB for even i and −6 dB for odd i, Q=1.5. For Eq12, i=0..11 and f=40·2^(0.75 i) Hz. Reset, then render. | PC Eq4/Eq8/Eq12 equals the same sequence of EqBand instances, sample for sample. Vector error ≤2e-5 + 2e-5·abs(reference). |
| Eq12 cuts | Band 1 high-pass or low-pass at f=1 000 Hz, G=0 and +12 dB, Q=1/√2; and at Q=2. Evaluate the realised transfer. | At Q=1/√2: within 0.001 dB of HpLp 12 dB/oct at 1 000 Hz at 250, 1 000 and 4 000 Hz, and −3.01 dB ±0.01 dB at f. At Q=2: +6.02 dB ±0.01 dB at f and below −30 dB three octaves into the stop band. The gain has no effect. Vector case `cuts`: band 1 high-pass at 80 Hz and band 12 low-pass at 12 kHz with Q 2, per-sample error ≤2e-5 + 2e-5·abs(reference). |
| Band morph/enable and stereo separation | Stereo, left `0.2 sin(0.07n)`, right zero, 4 096 frames. At frame 0, set the first band's shape=2, f=60 Hz, G=12 dB, Q=3, enabled=0. Apply no reset. Test EqBand/Eq4/Eq8/Eq12. | Right stays zero; enable reaches dry exactly after N frames. Every sample and state stays finite; abs(output)<128. PC output is identical for blocks of 1, 19, 127, 1 024 frames and mono equals stereo left. FPGA: no transient sample-error check; after enable settles, dry output error ≤2e-6 per sample. |
| HP/LP mode/order morph | Same stereo stimulus. At frame 0 set mode=1, slope=1, f=10 Hz without reset. Then hold these targets through an agreed settled checkpoint. | Right stays zero. Every sample and state stays finite; abs(output)<4. PC has the same block-independence and mono/stereo requirements as band morph. FPGA: no transient sample-error check; the settled checkpoint MUST meet the Butterworth response checks and the settled sample-error bound below. |
| Fast frequency/shape changes | 4 096 successive 32-frame blocks, mono input `0.25 sin(0.11n)`. EqBand: first set G=18 dB, Q=10 and reset; before every block j set shape=j mod 3. HpLp: before every block j set mode=slope=j mod 2. For j<2 048, alternate frequency targets before every block. For j≥2 048, alternate frequency targets only before blocks divisible by 64; each full 20 ms sweep then completes. EqBand frequency targets are 20/20 000 Hz; HpLp targets are 10/20 000 Hz. Begin each of the two schedules with its low target. After the schedule, stop parameter events and hold the last targets through agreed settled checkpoints. | Every sample and state stays finite. For these stimuli, abs(EqBand output)<128 and abs(HpLp output)<4. FPGA: no transient sample-error check; the final held targets MUST meet the applicable RBJ/Butterworth response checks and the settled sample-error bound below. These are test bounds, not output limiters. |
| Reset and flush | Build nonzero state, set targets, then reset. Process zero input. Separately seed states below F or use an impulse tail. | Targets remain; all smoothers settle at once; no pre-reset tail returns; recursive state is zero when its magnitude is below F. PC zero input after reset returns exact zero. Other implementations: absolute output error ≤2e-6. |

For FPGA morph/sweep vectors, the per-sample error bound
`1e-4 + 1e-4·abs(PC reference)` applies **only to settled segments**. Both
implementations MUST have installed the final target coefficients and passed
the agreed signal warm-up. Settled response checks use the final target
parameters, not a transient coefficient snapshot. Vector metadata MUST mark
these segments explicitly. Transient segments check only the listed finite,
peak, silence, and enable requirements, not waveform residuals.

## Calibration cost

P3 `lambda-engine calibrate` MUST measure each EQ kind at the requested rate,
width and block size with all its design smoothers moving, as well as settled
processing. Use overlapping shape weights and continuously retarget frequency,
gain and Q for every Eq4/Eq8/Eq12 band. For HpLp, move frequency, mode and order
together. A scene fade can retarget every block and keep every EQ on this
expensive path for the whole fade. Admission MUST use the higher measured
p99 cost, not the settled-only cost. Shared A/√A calculations reduce morph
cost but do not remove this requirement. Calibration is engine work, not a
kernel API change.

The CPU tests check frequency response, rendered low-frequency accuracy,
series order, descriptor defaults, flat transparency, ramp/block determinism,
mono/stereo equality, channel separation, reset, flush, and the stated sweep
output and state bounds. The engine's allocation-checking
allocator test covers the no-allocation rule. The EQ kernels themselves use
fixed-size arrays and no allocation in creation, processing, parameter
changes, or reset. Golden-vector file rendering belongs to
`tools/lambda-vectors`; this module supplies the kernels and the equations.
