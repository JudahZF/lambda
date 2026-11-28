# Reverb

Status: **reference implemented**, 3 October 2026; the Classic and
Ambience modes are a **draft**, 7 November 2026; the wet cuts, early
reflections and bass decay (IDs 9 to 12) are a **draft**, 28 November 2026.
Kernel:
`crates/lambda-dsp/src/fx/reverb.rs`. FX kind: `Reverb` (wire code 10).
This is the first implemented parameter schema. Reverb is not in the current
Qubit baseline. These rules also apply to a later Qubit implementation.

## Purpose

An eight-line feedback delay network (FDN) makes a diffuse reverb tail for a
send/return bus. Room, Hall, Plate, Classic and Ambience use different delay
lengths and input diffusion. The operator sees the modes as Room, Hall,
Plate 140, Hall 224 and Ambience; this spec names modes 2 and 3 Plate and
Classic. Classic is a bright, dense, vintage-digital hall: its damping control has half the effect. Ambience is a short space:
eight discrete early reflections carry most of its energy, over a quiet
short-line FDN. The feedback matrix is orthogonal. Each line has an absorption
filter with specified low-frequency and high-frequency decay times. Fixed
phase seeds drive slow delay modulation. There is no random source in the
kernel. The default output is 100% wet. A first-order low cut and high
cut shape the wet output, an early-reflection control adds the
Ambience tap bank to any mode, and a bass decay control sets the
low-frequency decay of each FDN line relative to the decay time. At their
defaults these four controls are exact bypasses.

## Parameters

| ID | key | name | unit | min | max | default | taper | kind | smoothing |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `mode` | Mode | None | 0 | 4 | 1 | Linear | Choice: 0 `Room`, 1 `Hall`, 2 `Plate 140`, 3 `Hall 224`, 4 `Ambience` | None |
| 2 | `predelay_ms` | Pre-delay | ms | 0 | 200 | 20 | Linear | Continuous | 20 ms, linear in ms |
| 3 | `decay_ms` | Decay | ms | 200 | 10000 | 1800 | Log | Continuous | 20 ms, linear in ms |
| 5 | `mix_percent` | Mix | % | 0 | 100 | 100 | Linear | Continuous | 20 ms, linear in percent |
| 6 | `size_percent` | Size | % | 50 | 200 | 100 | Linear | Continuous | 20 ms, linear in percent |
| 7 | `width_percent` | Width | % | 0 | 100 | 100 | Linear | Continuous | 20 ms, linear in percent |
| 8 | `damping_percent` | Damping | % | 0 | 100 | 50 | Linear | Continuous | 20 ms, linear in percent |
| 9 | `low_cut_hz` | Low cut | Hz | 0 | 1000 | 0 | Linear | Continuous; 0 is off | 20 ms, linear in the pole and in the cut amount |
| 10 | `high_cut_hz` | High cut | Hz | 500 | 20000 | 20000 | Log | Continuous; 20000 is off | 20 ms, linear in the pole |
| 11 | `early_percent` | Early reflections | % | 0 | 100 | 0 | Linear | Continuous | 20 ms, linear in percent |
| 12 | `bass_decay` | Bass decay | ratio | 0.5 | 2 | 1 | Linear | Continuous | 20 ms, linear in ratio |

ID 4 was the unimplemented `damping_hz` draft. It is removed and reserved. An
implementation MUST NOT reuse it. Unknown IDs, including 4, do nothing.
Callers supply finite values in the descriptor range; choice values are whole
numbers. The kernel also ignores a mode value other than 0 to 4. Classic
and Ambience were appended on 7 November 2026; modes 0 to 2 are unchanged,
bit for bit. IDs 9 to 12 were appended on 28 November 2026. At their
defaults every mode is unchanged, bit for bit.

For normalized UI position `u` in `[0,1]`, a Linear taper is
`min + u*(max-min)`. A Log taper is `min*(max/min)^u`. Taper controls the UI,
not the audio ramp. No other parameter curve is implied.

A continuous update starts a new ramp from the current value. Its length is
`N = round(0.020*Fs)`: 960 frames at 48 kHz and 1920 frames at 96 kHz.
Compute the `f32` step `(target-current)/N` once. Tick before processing each
frame: add the step on the first `N-1` ticks, and set the value exactly to the
target on tick `N`. A new update, including one to the same target, restarts
all `N` ticks. Creation and reset have settled controls.

Mode changes take effect on the next frame. They preserve delay contents,
filter state and modulation phase, and restart the absorption coefficient
clock. There is no mode crossfade. A mode change can produce a transient in
an existing tail. Predelay and size changes move delay taps during their ramp;
they can change pitch during that ramp. Neither change clears the tail.

## Signal flow

For each frame, in this order:

1. Tick all continuous controls (predelay, decay, damping, size, width,
   mix, early, bass decay, then the low cut pole and amount and the high
   cut pole). Update absorption coefficients if due.
2. Predelay each input channel. A zero predelay reads the current input.
   Ambience, or any mode with an early level above 0: read the eight
   early-reflection taps from the same predelay ring.
3. Pass each predelayed input through three serial all-pass diffusers.
4. Read all eight modulated FDN delay taps **before** writing any FDN line.
5. Apply each line's one-pole absorption filter to its tap, then its bass
   shelf when the shelf is on. Advance each modulation phase once.
6. Apply the normalized eight-point Hadamard matrix to the absorbed taps.
7. Add the diffused input injection to each mixed feedback value. Write the
   resulting value to its FDN line.
8. Sum the unfiltered taps with the left and right output vectors.
   Ambience: scale them by the late gain and add the early reflections.
   Other modes with an early level above 0: add the scaled early
   reflections.
9. For stereo only, apply width to the wet mid/side signal.
10. Apply the wet low cut, then the wet high cut, to each wet channel.
11. Blend the wet signal with the original, undelayed input.

Every tick, coefficient clock and modulation phase is per **frame**, not per
block. Channel count does not change their rate. No result may depend on the
block boundaries. Processing a mono instance does not process its unused
right predelay and diffusion bank.

## Equations

### Numeric rules and delay reads

`Fs` is 48000 or 96000 Hz. Signal arithmetic, all-pass gains, stored filter
coefficients, controls and delay memory use `f32`. Delay positions, modulation
phase conversion and coefficient design use `f64`. A designed absorption
coefficient is rounded once to `f32`. Do not use fused multiply-add in the
reference operation order.

Control scaling is part of that order. Convert predelay, size, decay and
damping from `f32` to `f64` **before** scaling. Width and mix stay in `f32`.
Use multiplication, not division by 100 or 1000:

```text
predelay_frames = (f64(predelay_ms)*Fs)*0.001
s = f64(size_percent)*0.01
T = f64(decay_ms)*0.001
d = f64(damping_percent)*0.01
w = width_percent*0.01  // f32 arithmetic and literal
m = mix_percent*0.01    // f32 arithmetic and literal
rate_scale = Fs/48000  // f64
modulation_frames = (0.1*Fs)*0.001  // f64
```

The other scaling operations and literals above use `f64`. Delay products
use `base*rate_scale*s`, in that order.

Let `F(x)` set `x` to zero if `abs(x) < 1e-20`, and otherwise return `x`.
Apply `F` at every delay write, every all-pass output, every predelay output,
every FDN tap, every stored absorption state, every absorbed feedback value,
and every final output. There is no limiter, saturation or feedback clamp.

Each ring's write index points to the slot for the current frame. For delay
`D` frames, set `k=floor(D)` and `q=f32(D-k)`. Read with linear interpolation:

```text
R(D) = newer + q*(older-newer)
newer = ring[(write_index-k) mod capacity]
older = ring[(write_index-k-1) mod capacity]
```

FDN and diffusion reads happen before the current-frame write. Their delays
are always at least one frame. A predelay writes `F(input)` first, then reads
`R(predelay_frames)`, then advances the index. This read-before-advance
rule permits a zero predelay without a special bypass or an extra frame.
A ring write advances its index by one, wrapping at its capacity.

At creation, allocate a ring capacity `ceil(maximum_delay_frames)+2` for each
line. Keep all rings for the life of the instance, including the unused
right input bank of a mono instance. Maximum delays are:

- Each of two predelays: `0.200*Fs + 1231*Fs/48000*2*1.113`, the
  maximum predelay plus the longest early-reflection tap at size 200% on
  the right. The ring length does not change any read.
- Each of three diffusers in each of two channels:
  `Hall_diffuser_base*Fs/48000*2*1.113`.
- FDN line `i`: `Hall_line_base[i]*Fs/48000*2 + 0.0001*Fs`.

Hall has the longest line and diffuser bases of every mode, index by
index, so these rings serve all five modes.

No processing, parameter update or reset allocates or frees memory.

### Delay sets and input diffusion

These numbers are **base frames at 48 kHz**, not rounded milliseconds.
Indices in each row start at zero. Use `s` from the control scaling above.

| Mode | FDN line bases, indices 0 to 7 | Diffuser bases, stages 0 to 2 | All-pass gain `c` |
| --- | --- | --- | --- |
| Room | 1013, 1213, 1429, 1637, 1889, 2099, 2357, 2633 | 61, 173, 337 | 0.55 |
| Hall | 1789, 2081, 2543, 2957, 3449, 3821, 4297, 4871 | 149, 349, 557 | 0.65 |
| Plate | 541, 659, 859, 947, 1151, 1409, 1493, 1789 | 31, 83, 149 | 0.75 |
| Classic | 1327, 1607, 1949, 2243, 2617, 3019, 3407, 3881 | 113, 263, 431 | 0.72 |
| Ambience | 263, 317, 389, 461, 547, 643, 739, 857 | 43, 101, 197 | 0.5 |

A diffuser's delay is `base*rate_scale*s` on the left or mono input, and
`base*rate_scale*s*1.113` on the right. Delay values are not rounded to whole
frames. All three stages in one mode have the same `f32` gain `c`.
Each stage has its own ring and applies:

```text
d = R(diffuser_delay)
y = F(d - c*x)
write F(x + c*y)
```

The next stage receives `y`. For a fixed integer delay this is the Schroeder
all-pass `A(z)=(z^-D-c)/(1-c*z^-D)`. Fractional interpolation adds
high-frequency loss, so the fractional-delay form is an all-pass topology,
not a unit-magnitude filter at every frequency. This loss is part of the
contract; do not replace interpolation with another filter.

### Deterministic modulation

For each line, the nominal delay is `Di=base[i]*rate_scale*s`. Add modulation
with a fixed depth of 0.1 ms, independent of size. Store one `u32` phase per
line. Initial and reset phases, and desired cycle frequencies, are:

| Line | Phase seed, hexadecimal | Frequency, Hz |
| --- | --- | --- |
| 0 | `243f6a88` | 0.071 |
| 1 | `85a308d3` | 0.083 |
| 2 | `13198a2e` | 0.097 |
| 3 | `03707344` | 0.113 |
| 4 | `a4093822` | 0.127 |
| 5 | `299f31d0` | 0.139 |
| 6 | `082efa98` | 0.157 |
| 7 | `ec4e6c89` | 0.173 |

At creation, compute integer `step[i]=round(frequency[i]*2^32/Fs)` in `f64`.
All quantities are positive; rounding is to nearest, with a half rounded up.
The actual frequency is `step[i]*Fs/2^32`. For each frame:

```text
p = f64(phase[i])/4294967296
triangle = 4*p - 1  if p < 0.5
           3 - 4*p  otherwise
read_delay = Di + modulation_frames*triangle
phase[i] = (phase[i] + step[i]) mod 2^32  // after this frame's read
```

No random generator, reseeding or block-dependent phase update is permitted.
The phases continue through silence, dry-only operation and parameter changes.

### Absorption filters and RT60

Use `T` seconds and `d` from the control scaling above, and set
`r=1-0.9*d*kd` in `f64`, in that operation order. The mode damping scale
`kd` is 0.5 for Classic and 1 for every other mode; multiplying by 1 is
exact, so modes 0 to 2 keep `r=1-0.9*d`. For those modes the requested
high-frequency decay ratio is exactly 1 at 0% damping, 0.55 at 50%, and
0.1 at 100%. Classic gives 1, 0.775 and 0.55: a brighter tail. Design the absorption filter at a
fixed **48000 Hz reference rate**. Its high-frequency target `gH` is at the
reference Nyquist frequency, **24000 Hz**, not at the actual rate's Nyquist.
A reference pole ceiling limits this request for very short decay times
and long lines. For line `i`, its nominal delay in seconds is
`ti=base[i]*s/48000`. Compute in `f64`:

```text
g0[i]  = exp(-3*ln(10)*ti/T)
gH[i]  = exp(-3*ln(10)*ti/(T*r))
a48[i] = min((g0[i]-gH[i])/(g0[i]+gH[i]), 0.99)
a[i]   = a48[i]^(48000/Fs)
```

The rate-matching power uses `f64`. Do not round `a48` before it. Round
`g0` and the matched pole `a` once to `f32`.

The bass decay `b` (control ID 12, `f64(bass_decay)`) adds a first-order
low shelf to each line. Compute in `f64`, then round once to `f32`:

```text
gB[i] = exp(-3*ln(10)*ti/(T*b))
k1[i] = f32(gB[i]/g0[i] - 1)
pB    = f32(exp(-2*pi*200/Fs))     // the 200 Hz crossover
```

At `b=1` exactly, `T*b=T`, so `gB=g0` and `k1=0`. A line with `k1=0` has
no shelf: skip the shelf and set its state `yi` to zero. Otherwise, after
the absorption state `zi`:

```text
yi = F((1-pB)*zi + pB*yi)
zi' = F(zi + k1[i]*yi)
fi = F(g0[i]*zi')
```

and with no shelf `fi = F(g0[i]*zi)`. The shelf gain is `1+k1 = gB/g0` at
DC and tends to 1 above the crossover, so the DC RT60 of each line is
`T*b` and the high-frequency decay stays as above. For `0<a<1` the shelf
magnitude lies between 1 and `1+k1`, so every line's loop gain stays below
`max(g0, gB) < 1` at every frequency: the network stays stable for every
`b` in 0.5 to 2. The shelf coefficients update with the absorption
coefficients. Thus `a=a48` at 48 kHz and
`a=sqrt(a48)` at 96 kHz before rounding. DC gain `g0` does not change with
rate. For raw tap `vi` and previous state `zi`:

```text
zi = F((1-a[i])*vi + a[i]*zi)
fi = F(g0[i]*zi)
```

The absorption transfer function is
`Gi(z)=g0[i]*(1-a[i])/(1-a[i]*z^-1)`. Its DC gain is `g0`. Before coefficient
rounding, the **48 kHz reference filter's** Nyquist gain is
`gN48=max(gH, g0*(1-0.99)/(1+0.99))`. At the actual rate, Nyquist gain is
`g0*(1-a)/(1+a)`; it need not equal `gN48` at 96 kHz. Rate matching preserves
the filter's time constant, not its exact discrete-frequency response.
The pole ceiling is 0.99 at 48 kHz and `0.99^0.5` (about 0.99498744) at
96 kHz, before rounding. It prevents a pole from rounding to one and avoids
almost-frozen filter state. It is part of the damping curve, not an optional
numeric guard. Across frequency `omega` radians per frame, the filter
magnitude is:

```text
abs(Gi(exp(j*omega))) = g0*(1-a)/sqrt(1+a*a-2*a*cos(omega))
```

The one-pole state's time constant is `-1/(Fs*ln(a))` seconds when `a>0`;
at `a=0` it has no recursive memory. Before rounding, rate matching makes
it equal to `-1/(48000*ln(a48))` at either rate. At the ceiling it is about
2.073 ms at both 48 and 96 kHz. There is no additional damping cutoff, EQ,
envelope detector, or hidden time constant. All permitted coefficients
satisfy `0<g0<1` and `0<=a<=f32(0.99^(48000/Fs))<1`.

The DC absorption law gives amplitude `10^-3` and energy `10^-6` after `T`
seconds of nominal line propagation. Define the high-frequency decay time
at the **48 kHz reference Nyquist**, `TN=-3*ln(10)*ti/ln(gN48)`. Without the
reference pole ceiling, `TN=r*T`; with the ceiling, `TN` is longer than the
requested `r*T`. `TN` describes the reference filter, not the 96 kHz
filter's Nyquist decay or its exact gain at 24 kHz. At another rate use
the magnitude equation above for band-specific decay. These equations do
not compensate for interpolation loss, the small modulation offset, or
the initial diffusion. Consequently
`T` is the target low-frequency RT60, not a guarantee that every band or
every damped broadband measurement has that decay. The undamped Hall
broadband energy test below MUST be within 15% of the target.

Recompute absorption coefficients on frames 0, 32, 64, ... after creation or
reset, using the controls **after** that frame's smoothing tick. Hold them
between these updates. A valid mode update restarts this clock: the next
processed frame is a coefficient-update frame. Other parameter updates do
not restart the clock. The interval is 0.666667 ms at 48 kHz or 0.333333 ms
at 96 kHz. Its maximum coefficient tracking delay is 31 frames. Delay taps
and mix/width still use their current controls on every frame. Coefficients
are also computed immediately at creation and reset.

### Feedback matrix, injection and output

Let `h` be the `f32` constant `f32(1/sqrt(2))*0.5`, numerically
`0.35355338`. This is the reference approximation to `1/sqrt(8)`.
The mathematical matrix is `H8/sqrt(8)`, where:

```text
H1 = [1]
H(2N) = [ HN  HN ]
        [ HN -HN ]
```

It is orthogonal: `H8*H8^T=8*I`. The `f32` reference transforms absorbed
feedback in place with three butterfly passes. Strides are 1, 2, then 4.
Within a pass, groups start at 0 in steps of `2*stride`; offsets increase
from 0 to `stride-1`. Save both old pair values, then write `(a+b,a-b)`.
After all passes, multiply each element by `h`. This fixes the rounding
order; a reordered matrix sum need not be bit-identical.

Let `uL,uR` be the diffused inputs; set `uR=0` for mono. For each FDN line:

```text
bR[i] = +1 for even i, -1 for odd i
injection[i] = (0.5*h)*(uL + bR[i]*uR)
write F(Hadamard(fi)[i] + injection[i])
```

The two normalized input vectors are orthogonal. The fixed injection gain
is 0.5; it does not depend on decay, damping or mix. There is no output
auto-normalization. Unfiltered delay taps provide the wet output:

```text
cL = [+1,+1,-1,-1,+1,+1,-1,-1]
cR = [+1,+1,+1,+1,-1,-1,-1,-1]
wL = h*sum(cL[i]*vi)
wR = h*sum(cR[i]*vi)
```

Each sum adds terms in increasing line-index order in `f32`, starting from
zero, and multiplies by `h` after the sum. These output vectors are also
orthogonal. They differ from the input vectors. The network shares feedback
between lines; it is not eight independent echo generators.

### Ambience early reflections and late gain

Ambience reads eight taps from each predelay ring after that frame's write.
`Rw(D)` is the ring read `R` relative to the slot just written: delay 0
is the current predelay input. Tap `k` reads

```text
De[k] = predelay_frames + base_e[k]*rate_scale*s*cs   // f64, in this order
eL = sum(gL[k]*Rw_left(De[k]))     // cs = 1
eR = sum(gR[k]*Rw_right(De[k]))    // cs = 1.113; eR = 0 in mono
```

Each sum adds `f32` products in increasing `k` order, from zero.

| `k` | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `base_e`, frames at 48 kHz | 149 | 251 | 379 | 509 | 661 | 829 | 1013 | 1231 |
| `gL` | 0.17 | -0.145 | 0.125 | -0.105 | 0.09 | -0.075 | 0.065 | -0.055 |
| `gR` | 0.17 | 0.145 | -0.125 | -0.105 | 0.09 | 0.075 | -0.065 | -0.055 |

The taps span 3.1 to 25.6 ms at size 100% and scale with size. After the
FDN output sums, Ambience replaces each wet value with
`F(0.35*w + e)` (`f32`), before width. Other modes skip this step and
these taps entirely.

### Added early reflections

Let `e = early_percent*0.01` (`f32`). When `e > 0`, every mode reads the
eight early-reflection taps of the section above. Ambience replaces each
wet value with `F(0.35*w + (1+e)*e_tap)`, so at `e = 0` it is
`F(0.35*w + 1*e_tap)`, the same value bit for bit. The other modes replace
each wet value with `F(w + e*e_tap)`. At `e = 0` they skip the taps and this
step entirely. The step runs before width.

### Wet low cut and high cut

After width, each wet channel passes a one-pole low cut, then a one-pole
high cut. `p(f) = f32(exp(-2*pi*f/Fs))` in `f64`, as in
[delay.md](delay.md). The controls set smoothed targets:

```text
low cut L > 0:  pole target p(L),   amount target 1
low cut L = 0:  pole target p(20),  amount target 0
high cut H < 20000: pole target p(H)
high cut H = 20000: pole target 0
```

Each smoother ramps linearly over 20 ms and lands exactly on its target.
With `pl`, `al` and `ph` the ticked values (clamped to 0..1), for each wet
value `w` and per-channel states `sl` and `sh`:

```text
sl = F((1-pl)*w + pl*sl)
w  = F(w - al*sl)         // only when al > 0
sh = F((1-ph)*w + ph*sh)  // only when ph > 0; then w = sh
sh = w                    // when ph = 0
```

`sl` follows the wet signal at all times, so a low cut that turns on does
not click. With `al = 0` and `ph = 0` the wet value does not change, bit
for bit. The low cut is `1 - (1-pl)/(1-pl*z^-1)`, a first-order high-pass
at about `L` Hz. The high cut is `(1-ph)/(1-ph*z^-1)`, a first-order
low-pass at about `H` Hz. Both are -3 dB at about their corner for corners
well below `Fs/4`.

### Width and wet/dry mix

For stereo, use the `f32` width scale `w` from the control scaling above:

```text
mid = 0.5*(wL+wR)
side = 0.5*(wL-wR)*w
wetL = mid+side
wetR = mid-side
```

For mono, `wet=wL` and width has no effect. Use the `f32` mix scale `m`
from the control scaling above. Each output is
`F((1-m)*original_input + m*wet)`. This is a linear blend, not an
equal-power crossfade. At mix 0, finite input passes through exactly except
for the specified subnormal flush. The reverb still processes and keeps its
tail. At mix 100, no dry signal is included.

## Latency

Reported latency is **0 frames at 48 kHz and 0 frames at 96 kHz**, for every
parameter value. The dry path is undelayed and no lookahead is used.
Predelay, diffusion and FDN propagation are the intended effect, not latency
for compensation. The kernel MUST NOT report a parameter-dependent latency.

The wet impulse onset is not fixed. It depends on mode, size, predelay,
interpolation, phase and the channel injection. With default Hall delays,
the first FDN line is about 37.27 ms. Predelay adds to this onset; the direct
term of each input diffuser can reach the FDN without waiting for all three
diffuser delays. A comparison between two predelays can differ by one frame
from the nominal shift because the modulation runs during the predelay.

## Stereo behaviour

A mono instance accepts and returns one channel. It uses left input
diffusion, zero right injection, the shared eight-line FDN and the left
output vector. Mono is not a collapsed stereo instance.

A stereo instance accepts and returns two channels. Its inputs have separate
predelay and diffuser rings, with the right diffuser delays scaled by 1.113.
They inject through different orthogonal vectors into one shared FDN. Left
input can therefore produce right output and right input can produce left
output. There is no linked detector. Damping, size, decay, mode, predelay,
width and mix are common controls.

At 100% width, both wet outputs use their separate output vectors. For the
identical stereo impulse test below, their normalized correlation magnitude
MUST be below **0.35**. At 0% width, the wet left and right outputs MUST be
bit-identical in the reference. With a nonzero dry blend, unequal dry inputs
can still produce unequal final outputs.

## Reset and warm-up

Creation uses the descriptor defaults. All rings and absorption states start
at zero. Phases start at the table seeds and the coefficient clock starts at
zero. No calibration or discarded warm-up block is needed.

Reset keeps the mode and all parameter targets. It zeros every ring,
absorption, bass shelf and wet cut state, resets write indices, restores the phase seeds and resets
the coefficient clock. All smoothers jump to their targets; absorption
coefficients are recomputed from those values. Reset does not allocate.
After reset, an impulse response is the same as a new instance configured
with the same targets and reset before processing. Silence after reset
stays exactly zero. No pre-roll is needed before a vector test.

A populated reverb has a decaying tail, not a finite fixed warm-up time. No
state is cleared at a block boundary or because the input is silent.
`gain_reduction_db()` is always 0: this kernel has no dynamics meter.

## Vector tolerances

Tests use finite nominal full-scale inputs, at both supported sample rates.
Configure targets and reset before each static vector. Unless stated
otherwise, unlisted controls have their descriptor defaults. Every vector
includes all channels. A block must contain 1 to 1024 frames.

### Reference operation order and cross-implementation comparison

Two reference runs with the same input and frame-aligned parameter events
MUST be bit-identical. Splitting the same frames into blocks of 1, 7, 128 or
1024 MUST NOT change any output bit, even during a control ramp. A reset
response MUST be bit-identical to a fresh, settled instance with the same
targets. Modes 0 to 2 MUST stay bit-identical to the kernel before Classic
and Ambience were added; their vectors did not change. Modulation seeds, integer steps and control-update frame indices
MUST match, not merely have a similar frequency.

For another implementation, compare samples over each complete vector:

- Per-sample error: `abs(actual-reference) <= 2e-4 + 2e-3*abs(reference)`.
- Relative RMS error: `sqrt(sum(error^2)/sum(reference^2)) <= 0.005` for a
  nonzero vector. A zero vector has zero output after reset.
- Absorption DC and **48 kHz reference Nyquist** RT60, inferred from the
  rounded coefficients at both rates, MUST be within 0.01% of `T` and the
  pole-limited `TN` respectively. Recover the reference pole in `f64` as
  `a48_check=f64(stored_a)^(Fs/48000)`. Infer DC RT60 from `stored_g0` and
  reference Nyquist RT60 from
  `f64(stored_g0)*(1-a48_check)/(1+a48_check)`, using nominal `ti`. This
  checks the reference design and rate matching, not the actual Nyquist
  response at 96 kHz. Check all five modes, sizes 50 and 200%, decays
  200 and 10000 ms, and damping 0, 50 and 100%. `TN` uses the mode's `r`,
  including `kd`.

These are conformance limits, not permission to use a different interpolation,
modulation generator, matrix, or absorption design.

### Impulse energy decay

For each rate, render a ten-second mono impulse (`x[0]=1`, all later input
zero), Hall and Classic modes, decays 800 and 2400 ms, damping 0%, and
other defaults. Ambience is not measured this way: its early reflections
bend the start of the energy curve.
Compute the Schroeder energy decay in `f64`:

```text
E[n] = sum(output[k]^2, k=n..last_frame)
level[n] = 10*log10(E[n]/E[0])
```

Fit a straight line `level=slope*time+intercept` by ordinary least squares,
using every sample with level from -35 to -5 dB inclusive. Time is `n/Fs`
seconds. Infer RT60 as `-60/slope`. Each of the eight measurements MUST be
within **15%** of the setting. Ten seconds includes enough tail for these
settings; no noise-floor subtraction or dry-path sample removal is used.
Damping 0% isolates the RT60 law from the intentional high-frequency decay.

### Maximum-decay stability

Render 20 seconds of independent stereo noise for all five modes at both rates.
Set decay 10000 ms, damping 0%, size 50%, predelay 200 ms; keep width and mix
at 100%. The small size gives the highest feedback gains and shortest loops.
Start a test-only `u32` generator at `0x12345678` for each run. For each
frame, generate left first, then right:

```text
seed = (1664525*seed + 1013904223) mod 2^32
sample = f32(seed >> 8)/8388608 - 1
```

Every output sample MUST be finite and have magnitude **below 8.0**. This is
an engineering headroom check for this stimulus, not a limiter ceiling or a
bound for arbitrary input. The input diffusers and FDN contain no runtime
random generator; this generator is only the vector stimulus.

### Stereo decorrelation, predelay and dry latency

For each rate and each of the five modes, render a three-second stereo impulse with both
inputs 1 at frame zero. Use descriptor defaults except the selected mode.
Measure frames from 0.1 seconds inclusive to 2 seconds exclusive:

```text
correlation = sum(L*R)/sqrt(sum(L*L)*sum(R*R))
```

Its absolute value MUST be below **0.35**. Repeat a one-second impulse at
width 0%: both reference outputs MUST be bit-identical. This correlation is
an energy-normalized cross-correlation at zero lag, without mean subtraction.

For each rate and width, compare one-second Hall impulse vectors with
predelay 0 and 100 ms. Find the first nonzero left/mono output sample.
The onset shift MUST be within one frame of `Fs/10`. Repeat with mix 0%:
finite, non-subnormal input MUST pass through bit-identically, starting at
frame zero. The latency API MUST return 0.

### Control-ramp and reset regression

For each rate and width, generate one second of noise with the same generator
law, seed `0x89abcdef`. Fill each entire channel in channel-index order.
Create two default instances, then set decay 2700 ms, damping 75%, and size
120%, without reset. Render one with 1024-frame blocks and one with
seven-frame blocks. Outputs MUST match bit for bit. Reset both, render the
same input with one-frame and 1024-frame blocks, and compare both outputs to
a fresh instance settled at those targets. All three MUST match bit for bit.

### Maximum ring-read regression

At both rates, check every allocated ring at its maximum delay listed above.
Push one unit impulse, then zeros. A fractional tap with fraction `q` MUST
return `1-q` and `q` on its two adjacent frames. An integer predelay MUST
return the impulse at exactly its delay. Also process a stereo Hall frame
at size 200%, predelay 200 ms and the positive modulation peak. Run this
check in a debug build so integer overflow checks are on.

### Mode-change regression

At both rates, process settled Hall audio until delay and absorption state
are populated and the coefficient clock is not zero. Change to Room. Delay
contents, write indices, absorption state and phases MUST stay unchanged
at the update. After the next frame, absorption gains and poles MUST match
a fresh, settled Room instance at the same controls. Invalid mode 1.5 and
reserved ID 4 with value 1000 MUST change neither mode nor output relative
to an instance without those updates.

### Added controls

At both rates, both widths and all five modes, an instance that moves IDs
9 to 12 away and back to 0 Hz, 20000 Hz, 0% and 1, then resets, MUST give
the impulse response of a default instance bit for bit. With decay 800 ms,
a 500 Hz low cut MUST cut the DFT magnitude of a three-second mono impulse
response by more than 12 dB at 50 Hz and change it by less than 0.5 dB at
8 kHz; a 1000 Hz high cut MUST cut 8 kHz by more than 12 dB and change
50 Hz by less than 0.5 dB. Early reflections at 100% MUST raise the share of
energy in the first 30 ms by more than 0.05 for modes 0 to 3, and raise it
for Ambience. At bass decays 0.5, 1 and 2 with decay 1500 ms, the DC RT60
inferred from `g0*(1+k1)` MUST be within 0.01% of `1.5*b` seconds, and the
ratio of 60 Hz to 4 kHz energy after the first second MUST rise with `b`.
The maximum-decay stability test also runs Hall and Plate at bass decay 2
and early reflections 100%.

### Ambience early energy

At both rates, render a three-second mono impulse with predelay 0 and other
defaults. The share of output energy in the first 30 ms MUST be above 0.5
for Ambience (the reference gives about 0.92) and below 0.1 for Hall.
The block-split and reset regression above also runs in Ambience.

### Reference vector cases

`spec/vectors/reverb.cbor` holds the Room, Hall and Plate points with every
stimulus, a maximum-decay noise burst, an automation case, and 2048-frame
(per 48 kHz) 0.5 impulse cases `classic-impulse` and `ambience-impulse` at
predelay 0. The impulse cases `hall_cuts-impulse` (low cut 200 Hz, high
cut 4000 Hz), `hall_early-impulse` (early 60%) and
`hall_bass_decay-impulse` (bass decay 2, damping 0%) are Hall at predelay
0 with the added controls. All use the
per-sample and relative RMS bounds above.
