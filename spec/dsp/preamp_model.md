# Preamp model

Status: **draft, PC only**, 28 November 2026. Kernel:
`crates/lambda-dsp/src/preamp_model.rs`, `PreampModel`. It is a stage of
the channel strip, not an FX kind: it has no wire code. Qubit does not run
it yet; an engine that does not run it passes the channel's audio through
with no latency and says so in its capabilities. The requirements in
[README.md](README.md) also apply.

## Purpose

A colour stage in the base chain of every channel, after trim and polarity
and before the stereo image ([base.md](base.md), "Signal flow"), as the
preamp models of a console sit after its trim. One kernel with a `model`
choice. Each model is a circuit family:

- **Dual-stage valve**: two valve stages in series. Stage one is a triode
  (mostly even harmonics) or a pentode (mostly odd harmonics); stage two is
  off, a triode or a pentode, and it overdrives more readily. Bias sets
  how asymmetric the stages are. Hi drive off: the stages break up and
  compress only at high levels. Hi drive on: a continuous overdrive. HF
  compensates the mid lift and high-frequency compression that drive gives.
- **Tube stage**: one valve stage with a simpler control set: a voice (six
  fixed settings of bias, stage character and tone, from subtle to full
  overdrive), drive and output.
- **Transformer**: a solid-state input with an input transformer: low
  frequency weighted saturation (the core saturates first at low
  frequencies), a gentle high-frequency roll-off that HF moves, and output.

The models are named after circuit families only. They do not emulate any
product.

The stage runs at twice the system rate between a 31-tap half-band FIR
pair, so its latency is **15 frames** at both system rates, for every
model. In `Off` the stage does not run: no kernel, no latency, no cost
(the engine leaves it out of the plan). With a model picked and `In` off,
the output is the input delayed by exactly 15 frames, so a comparison of
in and out does not move the channel in time.

## Parameters

Values MUST be finite and inside their ranges. Toggles are exactly 0 or 1.
A choice is a whole-number index. An unknown ID MUST have no effect.

`Ramp` is the shared 20 ms linear ramp (`Smoother`, `PARAM_RAMP_MS`).

| ID | key | name | unit | min | max | default | taper | kind | smoothing |
| --- | --- | --- | --- | ---: | ---: | ---: | --- | --- | --- |
| 1 | `model` | Model | none | 0 | 3 | 0 | linear | choice: `Off`, `Dual-stage valve`, `Tube stage`, `Transformer` | 20 ms crossfade between two models; to or from `Off`, a new engine plan (below) |
| 2 | `in` | In | none | 0 | 1 | 1 | linear | toggle | 20 ms crossfade to or from the delayed dry signal |
| 3 | `drive_db` | Drive | dB | 0 | 30 | 10 | linear | continuous | Ramp in dB |
| 4 | `stage_one` | Stage one | none | 0 | 1 | 0 | linear | choice: `Triode`, `Pentode` | 20 ms crossfade |
| 5 | `stage_two` | Stage two | none | 0 | 2 | 0 | linear | choice: `Off`, `Triode`, `Pentode` | 20 ms crossfade |
| 6 | `bias_percent` | Bias | % | 0 | 100 | 50 | linear | continuous | Ramp in percent |
| 7 | `hi_drive` | Hi drive | none | 0 | 1 | 0 | linear | toggle | 20 ms crossfade |
| 8 | `voice` | Voice | none | 0 | 5 | 0 | linear | choice: `Soft`, `Warm`, `Round`, `Bright`, `Crunch`, `Hot` | 20 ms crossfade |
| 9 | `hf_db` | HF | dB | -6 | 6 | 0 | linear | continuous | Ramp in dB |
| 10 | `output_db` | Output | dB | -24 | 12 | -10 | linear | continuous | Ramp in dB |

The kernel stores every value; a model reads only its own:

| Model | Reads |
| --- | --- |
| Dual-stage valve | Drive, Stage one, Stage two, Bias, Hi drive, HF, Output |
| Tube stage | Drive, Voice, Output |
| Transformer | Drive, HF, Output |

A crossfade request while a crossfade runs is stored and starts when the
running one ends; only the last stored request is kept. A model change
keeps the FIR histories, so the dry delay stays continuous.

**Engine plan.** A change between `Off` and any other model changes the
channel's latency (0 or 15 frames), so the engine makes a new plan and
fades the strip, as for any change of a strip's latency (architecture
section 5). A change between two models, `In`, and every other parameter
are real-time.

## Signal flow

```text
x ─┬─► upsample ×2 ─► model(old) ─┐
   │                  model(new) ─┴─ model crossfade ─► downsample ×2 ─┬─ in crossfade ─► y
   └────────────────────────── 15-frame delay ─────────────────────────┘
```

1. Upsample by two with the half-band interpolator.
2. Run the model at the high rate: input gain (drive), the model's
   stages, its tone, then output gain. During a model or switch
   crossfade both settings run and their outputs blend linearly.
3. Downsample by two with the half-band decimator.
4. Blend with the input delayed by 15 frames while `In` crossfades; with
   `In` settled off, the output is exactly that delayed input.

At drive 0 dB, output 0 dB, HF 0 dB and a small signal (peak 1e-4), every
model's gain is within ±0.5 dB of unity from 50 Hz to 18 kHz at 48 kHz
(36 kHz at 96 kHz). A model does not add level by itself: its output gain
is the only make-up. Drive is a pure input gain, so the defaults (Drive
10 dB, Output -10 dB) keep a small signal at unity: turning a model on
with its defaults does not change the level of a quiet signal.

## Equations

### Numeric rules

`Fs` is 48000 or 96000 Hz; `Fh = 2 * Fs` is the high rate. `n` indexes
base-rate frames and `m` high-rate frames. Histories at negative indexes
are zero after creation or reset. Samples, states, gains, ramps, FIR
products and sums are binary32 in the CPU reference. Filter and curve
constants are designed in binary64 and rounded once to binary32, unless a
line says binary32. There is no hard clipping. `F` is the state flush of
[saturation.md](saturation.md): `F(v) = 0` if `abs(v) < 1e-20`, else `v`.
Flush every filter output and state, each model output before it enters
the decimator history, and the output; do not flush the dry delay or
partial FIR sums.

### Half-band FIR coefficients

Both rate converters use one symmetric 31-tap FIR h, indexed 0 to 30,
midpoint 15, cutoff `Fs / 2`. All odd-index taps are zero except
`h[15] = 0.5`. Define `q[j] = h[2*j]`, j = 0 to 15. The recipe is an
ideal half-band with a Kaiser window:

```text
w[i] = I0(5.8 * sqrt(1 - ((i-15)/15)^2)) / I0(5.8)
r[i] = w[i] * sin(pi*(i-15)/2) / (pi*(i-15)), for even i
q[j] = r[2*j] * (0.5 / sum(r[2*k], k=0..15))
```

`I0` is the zeroth-order modified Bessel function of the first kind.
Design in binary64, enforce symmetry, then round to binary32; do not
normalise the centre tap. These are the **normative reference
coefficients**; the other half is `q[15-j] = q[j]` for j = 0 to 7.

| j | q[j] |
| --- | --- |
| 0 | -3.786528e-4 |
| 1 | 1.9571292e-3 |
| 2 | -5.556913e-3 |
| 3 | 1.2482682e-2 |
| 4 | -2.4822762e-2 |
| 5 | 4.7129627e-2 |
| 6 | -9.5384374e-2 |
| 7 | 3.1457326e-1 |

The cascade of the pair is within 0.02 dB of unity to 18 kHz at 48 kHz
and about -0.8 dB at 20 kHz; above `0.625 * Fs` each filter rejects at
least 54 dB.

### Polyphase interpolation and decimation

With base-rate input x and zero stuffing `z[2n] = x[n]`, `z[2n+1] = 0`,
interpolation is `u[m] = 2 * sum(h[i] * z[m-i], i=0..30)`:

```text
u[2n]   = 2 * sum(q[j] * x[n-j], j=0..15)
u[2n+1] = x[n-7]
v[m]    = F(model(u[m]))
```

Accumulate the sum from j = 0 to 15, then multiply by 2. The model runs
`u[2n]` first, then `u[2n+1]`. Decimation keeps the **even** phase:

```text
wet[n] = 0.5 * v[2(n-8)+1] + sum(q[j] * v[2(n-j)], j=0..15)
```

Start with the centre term, then add j in increasing order. `v[2n]` is
used at frame n; `v[2n+1]` is stored for later frames. The dry signal is
`x[n-15]`, the input sample itself (not flushed).

### Ramps and per-frame controls

Drive D, bias B, HF H and output O use `Smoother` (20 ms, `R = 960`
frames at 48 kHz, 1920 at 96 kHz), advanced once per base-rate frame
before either side. Both high-rate samples of a frame use the same
values. During a ramp the derived values below are recomputed from the
ramped value each frame:

```text
g_d = 10^(D/20), g_o = 10^(O/20)      (binary32, as db_to_gain)
b_T = 0.05 + 0.006 * B                triode bias, binary32
b_P = 0.0006 * B                      pentode bias, binary32
```

### Valve curves

A curve has slope 1 and value 0 at 0: `c(x) = (g(x + b) - g(b)) * k`.
`g(b)` is evaluated in binary32, so `c(0) = 0` exactly.

```text
triode:  g(x) = tanh(x)                 k = 1 / (1 - g(b)^2)
pentode: g(x) = x / sqrt(sqrt(1 + x^4)) k = (1 + b^4)^(5/4)
```

In binary32 the pentode computes `s = x*x`, then `x / sqrt(sqrt(1 + s*s))`.
The triode is asymmetric for `b > 0` (`c(x) ≈ x - g(b) x^2`): mostly even
harmonics. The pentode is symmetric at `b = 0`, has no cubic term
(`g(x) ≈ x - x^5/4`) and a harder knee: mostly odd harmonics. A stage
with input gain a is `S(x) = c(a*x) / a`; every a is a power of two, so
small signals keep unity.

### Coupling high-pass and low-pass

At `Fh`, `K = tan(pi * f0 / Fh)`, in transposed direct form II with one
state s:

```text
high-pass (f0 = 10 Hz):   c = 1/(1+K)   y = F(c*x + s)  s = F(-c*x - p*y)
low-pass  (f0 = 120 Hz):  c = K/(1+K)   y = F(c*x + s)  s = F( c*x - p*y)
p = (K - 1) / (K + 1)
```

### Shelves

HF and the voice tone are the first-order high shelf of
[saturation.md](saturation.md) ("First-order shelves"), designed at `Fh`
with `K = tan(pi * f0 / Fh)` and redesigned each frame of an HF ramp: the
dual-stage valve HF at **4000 Hz**, the transformer HF at **8000 Hz**,
the voice tone at **3000 Hz**. At 0 dB a shelf is exactly transparent.

### Dual-stage valve

Stage gains: Hi drive off `a1 = 0.5`, `a2 = 1`; on `a1 = 2`, `a2 = 4`.
Stage two has twice the gain of stage one, so it overdrives more
readily. Off, the stages stay near linear until high levels, then break up
and compress; on, they overdrive at normal levels. With `C1`, `C2` the
curves of the chosen stage types at the triode or pentode bias:

```text
d = g_d * u
s = HP_i(S1(d))                 S1(x) = C1(a1*x) / a1
s = S2(s), if stage two is on   S2(x) = C2(a2*x) / a2
y = g_o * HF_4k(HP_o(s))
```

### Tube stage

Each voice has fixed stages, biases and gains, and a tone shelf on the
distortion residual (output less input), so the tone colours the
distortion only and small signals keep unity:

| Voice | Stage one, bias | Stage two, bias | a1 | a2 | Tone dB |
| --- | --- | --- | ---: | ---: | ---: |
| Soft | triode, 0.15 | off | 0.5 | - | -3 |
| Warm | triode, 0.35 | off | 1 | - | -4 |
| Round | triode, 0.25 | triode, 0.25 | 0.5 | 1 | -2 |
| Bright | pentode, 0.05 | off | 1 | - | +3 |
| Crunch | triode, 0.35 | pentode, 0.05 | 1 | 2 | 0 |
| Hot | triode, 0.45 | triode, 0.35 | 2 | 4 | -2 |

```text
d = g_d * u
s = HP_i(S1(d)); s = S2(s), if the voice has stage two
y = g_o * HP_o(d + TONE_3k(s - d))
```

### Transformer

The core saturates first at low frequencies: a 120 Hz low band takes a
`tanh` with gain 2; the band above it passes. A gentle symmetric `tanh`
with gain 0.5 follows (the solid-state input). Both curves are symmetric:
mostly odd harmonics.

```text
d = g_d * u
l = LP_120(d)
c = d - l + 0.5 * tanh(2 * l)
y = g_o * HF_8k(HP_o(2 * tanh(0.5 * c)))
```

### Off

`Off` at the model stage is the identity (`model(u) = u`) and sets the
`In` target to off. A settled `Off` stage outputs `x[n-15]` exactly, as
`In` off does. The engine does not run the kernel in `Off`; this keeps it
well defined.

### Crossfades

A setting is the model with the switches that it reads (stage one, stage
two and Hi drive for the dual-stage valve; voice for the tube stage).
The others are held at their defaults, so a change to a switch that the
model does not read starts no crossfade. A setting change and an `In`
change each use the queued switch of `Crossfade` with a 20 ms fade
(`R` frames as above): a request during a fade is stored, only the last
is kept, and the next fade starts on the frame after the running one
ends. The `In` target is `in = 1 and model != Off`.

Two copies of the model state run during a setting fade. When a fade
starts, the incoming copy starts from zero state. At fade frame k
(1 to R-1), `alpha = k / R` in binary64, and for each high-rate sample:

```text
v = F(round_f32(old + (new - old) * alpha))     binary64 blend
```

On frame R the incoming setting plays alone and the outgoing copy stops.
The `In` fade blends `F(wet[n])` and `x[n-15]` with the same rule after
decimation; settled on it plays `F(wet[n])`, settled off `x[n-15]`.

### Small signal and level

At drive 0, output 0 and HF 0, a small signal passes every model with
unity gain apart from the coupling high-passes (two in the valve models,
about -0.34 dB at 50 Hz; one in the transformer) and the FIR pair. Drive
is a pure input gain with no compensation: at the 10 dB default, small
signals gain 10 dB in every model, and the models stay within about 3.5 dB
of each other for a 1 kHz sine up to -18 dBFS peak. Hi drive and the
heavy voices compress more at higher levels.

## Latency

15 frames at 48 kHz and at 96 kHz, for every model and for `In` off. The
engine counts it as the channel's input latency: the pre-insert tap and
every tap after it are 15 frames later, and the compiler aligns buses,
outputs, keys and direct outputs to it as it does insert latency.

## Stereo behaviour

A stereo channel runs one stage on each side with linked controls; every
ramp and crossfade advances once per frame, not once per side. The model
does not mix the sides.

## Reset and warm-up

`reset` clears the FIR histories, the model state and the delay, and
settles every ramp and crossfade on its target. After a reset, the first
15 output frames are the response to silence before the input.

## Vector tolerances

`spec/vectors/preamp_model.cbor` (operation 17) has every case at both
rates and both widths. Each case makes a new stage, sets every listed
parameter in table order, resets, then runs blocks of 1, 31, 480 and 512
frames, cut at events. Stereo right input is -0.5 times the left. These
tolerances apply to a second implementation; the CPU reference is
bit-exact with itself.

| Check | Stimulus and settings | Required result |
| --- | --- | --- |
| General agreement | Each model, stage choice, Hi drive and voice: 1 kHz sine, peak 0.25, default drive; dual-stage valve and transformer sweeps with non-default drive, bias, HF and output; a model crossfade with a queued model and voice request; stage, Hi drive, bias, `In`, HF and output changes during a sine | Every sample: `abs(e) <= 1e-4 + 2e-3*abs(r)`; each plane: `RMS(e) <= 2e-5 + 2e-3*RMS(r)`; all outputs finite, below 64 in magnitude |
| Latency | Impulse 1e-4 at frame 0, drive 0, each setting | Largest absolute sample at **frame 15 exactly**; every sample within `2e-7 + 2e-3*abs(r)` |
| `In` off and `Off` | Log sweep; dual-stage valve with `In` off at drive 30 dB; `Off` at drive 30 dB | Output bits equal the input delayed by 15 frames, with 15 leading zeros |
| Small-signal passband | Kernel test: sine at peak 1e-4, drive 0, output 0, HF 0, every setting; 50, 1000, 10000 and 18000 Hz (36000 Hz at 96 kHz) after an 8192-frame warm-up, 0.1 s window | Gain inside **±0.5 dB** |
| Harmonic character | Kernel test: dual-stage valve, stage two off, drive 20 dB, 1 kHz sine at peak 0.25 | Triode: `A(2f) > A(3f)`; pentode: `A(3f) > A(2f)` |
| Model crossfade | Kernel test: 100 Hz sine, peak 0.25, default controls; dual-stage valve to transformer after 0.2 s | The largest `abs(y[n] - y[n-1])` from the change on is at most **1.25 times** the larger value of the two settled models |
| Stereo | Kernel test: left 1730 Hz sine, right silence, 7-frame blocks, ramps running | Left bit-equal to a mono stage with the same controls; right exactly zero; ramps end together |

`A(f)` is the complex-projection amplitude of
[saturation.md](saturation.md).
