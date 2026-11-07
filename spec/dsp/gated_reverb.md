# Gated reverb

Status: **draft, PC only**, 7 November 2026. Kernel:
`crates/lambda-dsp/src/fx/gated_reverb.rs`. FX kind: `GatedReverb` (wire
code 20). Qubit does not run this kind yet. This follows the conventions and
real-time rules in [README.md](README.md). It reuses the delay rings,
all-pass diffusers and eight-line FDN of [reverb.md](reverb.md).

## Purpose

The gated reverb makes the short, dense, abruptly cut reverb of 1980s drum
production. A dense FDN tail with a fixed long internal decay rings behind
a gate. Each hit of the dry input opens the gate: it stays open for the gate
time after the last frame at or above the threshold, then fades linearly to
silence over the release time. Three models set the space: Classic (a room
tail), Panned (the Classic tail, swept across the stereo field on each hit)
and Heavy (a larger, longer, brighter tail). The default output is 100% wet.

## Parameters

| ID | key | name | unit | min | max | default | taper | kind | smoothing |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `model` | Model | None | 0 | 2 | 0 | Linear | Choice: 0 Classic, 1 Panned, 2 Heavy | None; applies at once |
| 2 | `predelay_ms` | Pre-delay | ms | 0 | 100 | 5 | Linear | Continuous | 20 ms, linear in ms |
| 3 | `gate_ms` | Gate time | ms | 20 | 1000 | 250 | Log | Continuous | None; the next reload uses it |
| 4 | `release_ms` | Release | ms | 1 | 500 | 30 | Log | Continuous | None; the next frame uses it |
| 5 | `threshold_db` | Threshold | dB | -60 | 0 | -30 | Linear | Continuous | None; the next frame uses it |
| 6 | `density_percent` | Density | % | 0 | 100 | 75 | Linear | Continuous | 20 ms, linear in percent |
| 7 | `high_cut_hz` | High cut | Hz | 500 | 20000 | 10000 | Log | Continuous | Transform to a pole, then 20 ms linear in the pole |
| 8 | `low_cut_hz` | Low cut | Hz | 0 | 1000 | 100 | Linear | Continuous | Transform to a pole and an amount, then 20 ms linear in each |
| 9 | `mix_percent` | Mix | % | 0 | 100 | 100 | Linear | Continuous | Divide by 100, then 20 ms linear in the wet fraction |

A high cut of exactly 20000 Hz is off at both rates. A low cut of exactly
0 Hz is off. The kernel ignores a model value other than 0, 1 or 2, and
unknown IDs. Ramps follow the README rule: `N = round(0.020*Fs)` frames,
an `f32` step, the last tick lands on the target, and a new target restarts
a full ramp from the current value. Creation and reset have settled ramps.

## Signal flow

For each frame, in this order:

1. Tick the six ramps: predelay, density, high-pass pole, high-pass amount,
   low-pass pole, wet fraction. Clamp the used pole, amount and wet values
   to `[0, 1]`.
2. Predelay each input channel (reverb predelay rule: write, then read).
3. Detector: `k = max(abs(pL), abs(pR))` of the predelayed inputs, with
   `pR = 0` in mono. Advance the gate with `k` and get the envelope `e`.
4. Pass each predelayed channel through three serial all-pass diffusers.
5. Run one FDN frame with the model's fixed line delays (no modulation).
6. Panned model, stereo only: pan the mono sum of the wet pair.
7. Per channel: the feedback-style low cut, then the high cut, on the wet.
8. Multiply the filtered wet by `e`. Blend with the undelayed input.

The detector sees the same predelayed signal that feeds the diffusers, so
predelay moves the tail and the gate together. The gate acts on the wet
output only. The FDN keeps ringing while the gate is closed, as a gate on a
reverb return does; a new hit opens the gate onto the remaining tail.

## Equations

### Number format

Audio, rings, filter states, ramps and the all-pass gain use `f32`. Delay
positions, coefficient design, the gate envelope and the pan position use
`f64`. Do not use fused multiply-add in the reference operation order.
`F(x)` is the subnormal flush of the README (`abs(x) < 1e-20` gives 0).

### Models and the FDN

| Model | Line and diffuser bases | Internal RT60 `T` | Damping `d` |
| --- | --- | --- | --- |
| Classic | Reverb Room | 2.0 s | 0.30 |
| Panned | Reverb Room | 2.0 s | 0.30 |
| Heavy | Reverb Hall | 4.0 s | 0.15 |

The base frame tables are the Room and Hall rows of
[reverb.md](reverb.md), "Delay sets and input diffusion". With
`rate_scale = Fs/48000` (`f64`), FDN line `i` reads `base[i]*rate_scale`
frames and diffuser stage `j` reads `base[j]*rate_scale*cs` frames, where
`cs` is 1 on the left or mono input and 1.113 on the right. All of these are
whole frames at both rates. There is no size control and no delay
modulation.

The diffuser gain is `c = 0.4 + 0.35*(density_percent*0.01)` in `f32`, from
the ramped density, in that operation order: 0.4 at 0%, 0.6625 at the
default, 0.75 at 100%. Each stage applies the reverb all-pass rule
(`d = R(D)`, `y = F(d - c*x)`, write `F(x + c*y)`).

The absorption design is the reverb design with size `s = 1`, `T` and
`r = 1 - 0.9*d` from the table (`r` is 0.73 for Classic and Panned, 0.865
for Heavy). It runs at creation and on each valid model change. The FDN
frame (taps before writes, absorption, Hadamard, injection and output
vectors, including the final `h` scale) is exactly the reverb's. Its
outputs are `wL` and `wR`; mono uses `wL` and a zero right injection.

A model change takes effect on the next frame. It keeps ring contents,
absorption states, the gate and the filters, and redesigns the absorption
at once. There is no crossfade; a change can click in a live tail.

### Gate

Let `H = max(1, round(gate_ms*Fs/1000))`, `Rl = max(1,
round(release_ms*Fs/1000))` and `A = round(0.001*Fs)` (48 or 96), all in
`f64` arithmetic. The attack step is `a = 1/A`, the release step is
`b = 1/Rl`, both `f64`. The threshold is `theta = f32(10^(threshold_db/20))`.
The gate state is an integer counter `c`, the envelope `e` (`f64`), the pan
position `p` (`f64`), the pan direction `q` (+1 or -1) and the pan step `v`
(`f64`). Per frame, with detector level `k`:

```text
if k >= theta:
    if c == 0:            // an onset
        q = -q
        v = 2/H
    c = H
else if c > 0:
    c = c - 1

if c > 0:
    e = 1         if e + a > 1 - 0.5*a
        e + a     otherwise
else:
    e = 0         if e - b < 0.5*b
        e - b     otherwise

p = clamp(p + q*v, -1, 1)
```

`H` is read when the counter reloads, so a gate-time change applies from
the next frame at or above the threshold. `b` applies from the next frame,
also inside a running fade. Consequences, for one hit at frame `n0` and no
later frame at or above `theta`, starting closed:

- The gate is open (`c > 0`) on frames `n0` to `n0+H-1`: exactly `H`
  frames. Each later frame at or above `theta` restarts the hold, so the
  gate closes `H` frames after the **last** such frame.
- The attack reaches 1 on frame `n0+A-1`, 1 ms after the hit.
- The fade starts on frame `n0+H` with `e = 1-b`. The envelope is exactly
  0 on frame `n0+H+Rl-1` and later: the fade lasts exactly `Rl` frames.
  The half-step snaps make these counts exact despite rounding.
- The output is exactly zero (at 100% mix) from frame `n0+H+Rl-1` until the
  next frame at or above `theta`.

The detector is the raw peak of the two predelayed channels: no envelope
follower, no hysteresis and no lookahead. The hold bridges zero crossings,
because the shortest gate time (20 ms) is longer than half a period of any
audio-band input.

### Panned model

At reset `p = -1` (left) and `q = -1`, so the first onset sets `q = +1`.
Each onset reverses the direction and sweeps `p` toward the other side at
`2/H` per frame: one full sweep lasts the hold time. A hit during a sweep
turns it around from where it is; `p` never jumps. For a stereo instance
of the Panned model:

```text
m  = (wL + wR) * f32(1/sqrt(2))
wL = m * f32(sqrt(0.5*(1-p)))
wR = m * f32(sqrt(0.5*(1+p)))
```

The two gains have constant power. Classic and Heavy use `wL` and `wR`
unchanged. In a mono instance, Panned is the same as Classic. The pan
position runs for every model, so a model change to Panned starts from the
current position.

### Wet filters, gate and mix

Per channel, on the wet signal `w`, with ramped poles `Ahp`, `Clp` and the
ramped amount `E`:

```text
Ahp_target = f32(exp(-2*pi*f64(Fl)/Fs)), Fl = low_cut_hz if > 0, else 20
E_target   = 1 if low_cut_hz > 0, else 0
Clp_target = 0 if high_cut_hz == 20000, else f32(exp(-2*pi*f64(high_cut_hz)/Fs))
z  = F((1-Ahp)*w + Ahp*z)
h  = w - E*z
l  = F((1-Clp)*h + Clp*l)
y  = (1-m)*x + m*(f32(e)*l)      // when the ramped wet fraction m > 0
y  = x                           // when m = 0, bit for bit
```

These are the first-order filters of [delay.md](delay.md) ("Feedback
filters"), on the wet output instead of the feedback. The final output is
not flushed.

## Latency

**0 frames at 48 kHz and 0 frames at 96 kHz**, for every parameter value.
The dry path is undelayed. Predelay, diffusion and the FDN are the effect.
The first wet sample after a hit arrives one FDN line later: Room line 0 is
1013 frames (21.1 ms) at 48 kHz, Hall line 0 is 1789 frames (37.3 ms), plus
the predelay.

## Stereo behaviour

A mono instance uses the left predelay, diffusers and injection. A stereo
instance has separate predelays and diffusers (right delays scaled by
1.113) that inject into one shared FDN, as in the reverb. The detector is
**linked**: it uses the larger of the two predelayed channel magnitudes, so
one gate and one envelope serve both channels. The filters are per channel
with shared coefficients. Panned sweeps the mono sum of the tail from one
side to the other on each hit; Classic and Heavy keep the decorrelated FDN
output vectors.

## Reset and warm-up

Creation uses the descriptor defaults and designs the Classic absorption.
All memory is allocated at creation: two predelay rings for 100 ms, two
banks of three diffusers sized for the Hall bases (times 1.113), and eight
FDN lines sized for the Hall bases. Ring capacity is
`ceil(maximum_delay)+2`, as in the reverb.

Reset keeps the model and every target. It zeros all rings, absorption and
filter states, sets `c = 0`, `e = 0`, `p = -1`, `q = -1`, `v = 0`, and
jumps every ramp to its target. Silence after reset stays exactly zero. A
reset instance matches a fresh instance with the same targets, bit for bit.
No warm-up is needed. `gain_reduction_db()` is always 0.

## Vector tolerances

Vectors run at both rates and widths. Set the targets and reset before each
static case. Compare over the whole vector:

- Per sample: `abs(actual-reference) <= 2e-4 + 2e-3*abs(reference)`.
- Relative RMS error per nonzero plane: at most 0.005.
- Where the reference is exactly zero (before the first FDN tap, after the
  gate closes, below the threshold), `abs(actual) <= 1e-7`.
- Gate cases: `FinitePeak` below 8.0.

Two reference runs MUST match bit for bit. Block splits of 1 to 1024 frames
MUST NOT change any output bit, even during ramps and model changes.

| Case | Stimulus and parameters | What it shows |
| --- | --- | --- |
| `classic_mix50` | All five stimuli, 512 frames per 48 kHz, predelay 0, mix 50% | The dry half and the silent wet onset |
| `heavy_predelay` | Impulse and sine, 512 frames, Heavy, predelay 4 ms | The silent onset with predelay |
| `classic`, `panned`, `heavy` `-gate50_release10` | 0.5 impulse at frame 0; predelay 0, gate 50 ms, release 10 ms; 80 ms | The tail, the fade and exact zero from frame `0.06*Fs - 1` |
| `below_threshold-minus31db` | -31 dBFS impulse, threshold -30 dB; 80 ms | The gate stays closed: all output is zero |
| `automation` | Noise burst; density, cuts and predelay move at frame 0; model to Panned and gate 30 ms at 10 ms | Ramps, a live model change and a gate-time change |

The kernel tests also check, at both rates: the exact envelope sequence
(1 ms attack, `H` open frames, `Rl` fade frames, exact zero) for one hit
and for two hits 30 ms apart; that -29 and -30 dBFS hits open a -30 dB gate
and -31 dBFS does not; that Panned puts at least 3 times more energy on the
left than on the right early in the hold and the reverse late in the hold,
and reverses on the next hit, while Classic stays within a factor of 2; 5 s
of full-scale stereo noise at maximum density with the gate held open stays
finite and below 8.0 for every model; mix 0 is bit-exact dry; block-split
invariance and reset equivalence.
