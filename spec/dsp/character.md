# Character compressor

Status: **draft, PC only**, 7 November 2026. Kernel:
`crates/lambda-dsp/src/fx/character.rs`, `CharacterCompressor`, FX wire code
17. Qubit does not run this kind yet. The requirements in
[README.md](README.md) also apply.

## Purpose

One compressor kind with a `model` choice. Each model is a circuit family:
VCA 160, VU 60, Console Bus, FET 76, Opto 2A, Blue Opto, Vari-Mu 67 and Stress VCA. A model
selects fixed traits: detector, topology (feed-forward or feedback), knee,
ratio and time rules, a two-stage release, and a harmonic colour shaper.
The labels are Lambda display names (renamed 28 November 2026; the
choice indices did not change). All models share one signal path, so the controls, the meter and the
latency are the same for every model. The models are named after circuit
families only. They do not emulate any product.

The colour shaper runs at twice the system rate with the half-band FIR pair
of [saturation.md](saturation.md). It adds a residual (the shaped signal
minus its input) to a 32-frame delay of the compressed signal. At colour 0
the residual is zero, so the wet path is an exact delay (Stress VCA keeps
its drive at colour 0). The latency is 32 frames for every model, at both
rates. A dry path with the same delay gives parallel compression.

## Parameters

Values MUST be finite and inside their ranges. Toggles are exactly 0 or 1.
A choice is a whole-number index. An unknown ID MUST have no effect.

`Ramp` means the shared 20 ms linear ramp (`Smoother`, `PARAM_RAMP_MS`):
`R = round(0.020 * Fs)` frames, 960 at 48 kHz and 1920 at 96 kHz. A new
target, also an equal one, starts a full ramp from the current value. The
last frame of a ramp lands exactly on the target. Smoothers advance once per
frame, before either channel is processed.

| ID | key | name | unit | min | max | default | taper | kind | smoothing |
| --- | --- | --- | --- | ---: | ---: | ---: | --- | --- | --- |
| 1 | `model` | Model | none | 0 | 7 | 0 | linear | choice: `VCA 160`, `VU 60`, `Console Bus`, `FET 76`, `Opto 2A`, `Blue Opto`, `Vari-Mu 67`, `Stress VCA` | None; next frame. Retargets the ratio ramp and the hold ramp |
| 2 | `threshold_db` | Threshold | dB | -60 | 0 | -18 | linear | continuous | Ramp in dB |
| 3 | `ratio` | Ratio | ratio | 1 | 20 | 4 | log | continuous | The model's ratio rule first, then ramp in ratio |
| 4 | `attack_ms` | Attack | ms | 0.02 | 100 | 10 | log | continuous | None; the model's rule, then an immediate time step |
| 5 | `release_ms` | Release | ms | 10 | 4000 | 150 | log | continuous | None; the model's rule, then an immediate time step |
| 6 | `auto_release` | Auto release | none | 0 | 1 | 0 | linear | toggle | None for the times; ramps the hold weight |
| 7 | `makeup_db` | Make-up gain | dB | 0 | 24 | 0 | linear | continuous | Ramp in dB |
| 8 | `colour_percent` | Colour | % | 0 | 100 | 25 | linear | continuous | Ramp in percent |
| 9 | `mix_percent` | Mix | % | 0 | 100 | 100 | linear | continuous | Ramp in percent |
| 10 | `key_hp_enabled` | Key high-pass | none | 0 | 1 | 0 | linear | toggle | Ramp the key blend from 0 to 1 |
| 11 | `key_hp_freq_hz` | Key high-pass frequency | Hz | 20 | 2000 | 80 | log | continuous | Ramp the filter coefficient b, not Hz |

IDs 10–11 are in group `Key filter`, index 1. The other IDs have no group.

The kernel stores the raw values of `ratio`, `attack_ms`, `release_ms` and
`auto_release`. It applies the current model's rules to them when they
change and when the model changes, so the parameter order does not matter.
A model change keeps all signal state (detectors, follower, filter and FIR
histories). It can click; change the model while the signal is quiet.

### Model traits

| # | Model | Topology | Detector | Knee | Ratio rule | Attack rule (ms) | Release rule (ms) | Auto fast release | Slow factor | Charge | Two-stage | Colour |
| --- | --- | --- | --- | --- | --- | --- | --- | ---: | ---: | ---: | --- | --- |
| 0 | VCA 160 | feed-forward | peak | centred 6 dB | 1..20 | 0.1..100 | 10..4000 | 40 ms | 20 | 300 ms | auto only | blend, 3 dB, b 0 |
| 1 | VU 60 | feed-forward | VU | hard (0 dB) | 1..20 | 0.1..100 | 10..4000 | 80 ms | 20 | 500 ms | auto only | blend, 6 dB, b 0 |
| 2 | Console Bus | feed-forward | peak | centred 3 dB | steps 2, 4, 10 | steps 0.1, 0.3, 1, 3, 10, 30 | steps 100, 300, 600, 1200 | 100 ms | 12 | 400 ms | auto only | blend, 6 dB, b 0 |
| 3 | FET 76 | feedback | peak | centred 2 dB | steps 4, 8, 12, 20 | 0.02..0.8 | 50..1100 | 50 ms | 16 | 250 ms | auto only | blend, 9 dB, b 0.15 |
| 4 | Opto 2A | feedback | RMS | centred 10 dB | 1..20 | 1..100 | 20..500 | 60 ms | 10 | 300 ms | always | blend, 6 dB, b 0.05 |
| 5 | Blue Opto | feedback | RMS | centred 12 dB | 1..20 | 5..100 | 30..500 | 60 ms | 20 | 600 ms | always | blend, 12 dB, b 0.35 |
| 6 | Vari-Mu 67 | feedback | RMS | upper 24 dB | 1..20 | 0.2..100 | 100..4000 | 250 ms | 10 | 800 ms | auto only | reactive, 12 dB, b 0.25 |
| 7 | Stress VCA | feed-forward | peak | hard (0 dB) | 1..20 | 0.02..100 | 10..4000 | 40 ms | 15 | 200 ms | auto only | drive 12..30 dB, b 0.3 |

`a..b` is a clamp. `steps` snaps to the nearest step on a log scale:
choose the step s that gives the smallest `abs(ln(v / s))`; a tie takes the
lower step. The hold weight of the two-stage release is 0.5 for every model.

### How each model uses the controls

- **Threshold.** Every model uses it. In a feed-forward model it is the input
  level where compression starts. In a feedback model it is the level of the
  gain-reduced signal where compression starts. A feedback circuit with a
  fixed threshold and an input-drive control acts the same way: drive of
  +D dB matches a threshold D dB lower. The kernel does not add the drive
  to the audio, so the output level does not rise with it; use make-up gain.
- **Ratio.** In the hard part of the curve, every model gives an output slope
  of 1/ratio in the steady state, for both topologies. Console Bus and FET 76 snap to
  their steps: Console Bus has no 1:1 and FET 76 compresses at 4:1 or more. Vari-Mu 67
  reaches the ratio only 24 dB above the threshold; below that the ratio
  rises with the level.
- **Attack and release.** These are the side-chain time constants after the
  model's rule. In a feedback model the loop makes the attack, and a release
  while still above the threshold, faster by up to the ratio (see the
  follower). A release below the threshold uses the side-chain time.
- **Auto release.** When on, the release control is ignored. The fast stage
  uses the model's auto fast release, and the hold weight ramps to 0.5, so
  the release is program-dependent. Opto 2A and Blue Opto always use the
  two-stage release; for them auto only replaces the release control by
  60 ms.
- **Colour.** Blend models add `colour/100` of the shaper residual. Vari-Mu 67
  adds more as the gain reduction rises. Stress VCA uses colour as drive and
  has harmonics at colour 0.
- **Make-up, mix, key high-pass.** Every model uses them in the same way.

## Signal flow

For each frame n:

1. Advance all ramps. If the colour ramp moved and the model is Stress VCA,
   redesign the shaper.
2. Key: per channel, update the key high-pass and blend the raw and filtered
   key. Take the largest key magnitude `p` of the channels.
3. Update all three detectors (peak, RMS, VU) with `p`. Read the level `L`
   of the model's detector, in dB.
4. Gain computer: `over = L - T` (feed-forward) or `L - T - R[n-1]`
   (feedback). Apply the knee and slope to get the target reduction `r`.
5. Follower: update the fast and slow stages, then
   `R[n] = max(F, h * S)`. Add `R[n]` to the meter maximum.
6. Gain `g = 10^(-R[n]/20)`. Per channel, the compressed sample is
   `w = x * g`.
7. Colour (per channel, at `2 * Fs`): interpolate `w`, shape, take the
   residual, decimate. High-pass the residual at 5 Hz.
8. `wet = w[n-32] + residual`. Output
   `y = (1 - M) * x[n-32] + M * G_makeup * wet`.

The detector path is steps 2 to 5. The gain path is steps 6 to 8. The key
high-pass never changes the audio.

### External key

*Added 10 November 2026* (PC only). The character compressor takes an
external key (`FxKind::takes_key`) under the rules of
[dynamics.md](dynamics.md), "External key": with key channels, step 2 reads
the key channels in place of the audio `x`, with one key high-pass state per
key channel, and `p` is the largest key magnitude over the key channels.
Steps 6 to 8 act on the audio as before. The gain of key frame n acts on
audio frame n, which reaches the output 32 frames later, as for its own key.
Without key channels the kernel is bit-identical to `process`. Listen writes
the blended key of step 2, one listen channel per key channel. The latency
stays 32 frames.

## Equations

### Numbers and flush

`Fs` is 48000 or 96000 Hz. Audio, detector states, gains, FIR products and
sums are binary32. Coefficients are computed in binary64 and stored as
binary32. **Exception:** the two follower states and its output are binary64,
so the slow stage still moves at time constants of many seconds; the time
steps are the stored binary32 values, widened. Qubit MAY use other number
formats if it meets the vector tolerances.

`F(v) = 0 if abs(v) < 1e-20, else v`. Flush every detector state, both
follower states (in binary64), every key filter state, every stored dry,
compressed and residual sample, both DC-blocker states, and every output
sample. Do not flush partial FIR sums.

A time step for a time constant `t` in ms is

```text
step(t) = 1 - exp(-1000 / (t * Fs))        // binary64, stored as binary32
```

### Key high-pass

As in [dynamics.md](dynamics.md): `b = 1 / (1 + tan(pi * f / Fs))`. Per
channel, with states `x1`, `y1`:

```text
k_hp = b * (x - x1) + (2b - 1) * y1
x1 = F(x);  y1 = F(k_hp)
k = x                        if e == 0      (e is the ramped key blend)
    (1 - e) * x + e * y1     otherwise
p = max over channels of abs(k)
```

The filter always runs, also while the key high-pass is off.

### Detectors

All three detectors update every frame from `p`, whatever the model:

```text
P  = F(P  + a_rms * (p*p - P))          a_rms = step(10 ms)
V1 = F(V1 + a_vu  * (p - V1))           a_vu  = step(15 ms)
V2 = F(V2 + a_vu  * (V1 - V2))

L_peak = 20 * log10(max(p,  1e-20))
L_rms  = 10 * log10(max(P,  1e-30))
L_vu   = 20 * log10(max(V2, 1e-20))
```

For a constant input all three read the same level. For a sine of peak A,
RMS reads `A / sqrt(2)` (-3.01 dB) and VU reads the mean of `abs(x)`,
`2A / pi` (-3.92 dB). The VU pair is critically damped: a step reaches 99%
after `6.64 * 15 ms`, about 100 ms.

### Gain computer

With T and ρ the ramped threshold and ratio:

```text
over = L - T                    feed-forward
over = L - T - R[n-1]           feedback (R[n-1] rounded to binary32)

centred knee, width K:
  excess = max(over, 0)                 if K == 0 or over >= K/2
         = 0                            if over <= -K/2
         = (over + K/2)^2 / (2K)        otherwise
upper knee, width W:
  excess = 0                            if over <= 0
         = over^2 / (2W)                if over < W
         = over - W/2                   otherwise

slope = 1 - 1/ρ    feed-forward
slope = ρ - 1      feedback
r = slope * excess                      (binary32, then widened)
```

The feedback slope `ρ - 1` makes the steady state match the ratio. Above
the knee, `R = (ρ - 1) * (L - T - R)` gives `R = (1 - 1/ρ) * (L - T)`. In
the knee, the steady state is the fixed point of `R = slope * excess(L - T -
R)`. For Vari-Mu 67 at 4:1 and T = -20 dB: `R = (20 - R)^2 / 16` at 0 dBFS
(R = 8.4041 dB) and `R = (10 - R)^2 / 16` at -10 dBFS (R = 3.0336 dB). The
output slope rises from 1:1 at the threshold to about 1.4:1 over the first
10 dB, about 2.2:1 over the next 10 dB, and 4:1 above 24 dB.

Feedback is modelled in the log domain: the detector reads the input level
less the last reduction. For a peak detector this is the level of the
gain-reduced signal. For RMS it is an approximation that keeps the averaging
outside the loop, so the loop stays first order.

### Follower

States `F` (fast) and `S` (slow), binary64, zero after reset. Let
`a_att = step(attack)`, `a_rel = step(fast release)`, `a_chg =
step(charge)`, `a_slow = step(fast release * slow factor)`, all from the
model's rules. The fast release is the model's auto fast release when auto
is on, else the release control after the model's rule. In a feedback model,
each fast step is limited so the loop stays monotone:

```text
c_att = min(a_att, 1/ρ),  c_rel = min(a_rel, 1/ρ)    feedback
c_att = a_att,            c_rel = a_rel              feed-forward

F = F + (r > F ? c_att : c_rel) * (r - F)
S = S + (F > S ? a_chg : a_slow) * (F - S)
F = F(F);  S = F(S)
R[n] = max(F, h * S)
```

`h` is the ramped hold weight. Its target is 0.5 when the model has an
always-on two-stage release or auto release is on, else 0.

Time behaviour:

- Feed-forward, a step above the knee: R rises with the attack time
  constant and falls with the release time constant (one pole each).
- Feedback, above the knee: the loop pole is `1 - c * ρ`. A step from below
  the threshold rises with time constant `-1 / ln(1 - c_att * ρ)` frames.
  With FET 76 at 4:1 and 0.8 ms, that is 9.2 frames at 48 kHz instead of 38.4.
  A step to below the threshold opens the loop (`r = 0`); R then falls with
  the side-chain release time.
- Two-stage: S charges towards F with the charge time. When F falls, S
  follows it with the slow time, so after a long hold R falls quickly to
  half and then slowly. After hold time t_h at reduction R0, a release to
  below the threshold gives, for t well after the fast stage,
  `R(t) ≈ 0.5 * S0 * (s * exp(-t/s) - f * exp(-t/f)) / (s - f)`, with f and
  s the fast and slow times and `S0 ≈ R0 * (1 - exp(-t_h / charge))`. A short
  burst does not charge S, so its release is fast: the release depends on
  the program.

The meter value is the largest `R[n]` in the block, rounded to binary32.

### Gain and compressed signal

```text
g = 10^(-R[n] / 20)                 (binary32, from R[n] rounded to binary32)
w_c[n] = F(x_c[n] * g)
```

`w` goes into the interpolation history. The same 32-entry history gives
`w[n-32]` (read before the write).

### Colour shaper

The shaper has drive `d = 10^(D/20)`, bias `b`, and unity slope at zero:

```text
S(u) = (tanh(d*u + b) - tanh(b)) / (d * (1 - tanh(b)^2))
e(u) = blend * (S(u) - u)
```

`d`, `tanh(b)` and the scale `1 / (d * (1 - tanh(b)^2))` are computed in
binary64 and stored as binary32. A bias of 0 gives odd harmonics only; a
bias above 0 adds even harmonics. With `c = colour / 100`:

| Colour mode | D (dB) | blend |
| --- | --- | --- |
| blend | fixed per model | `c` |
| reactive (Vari-Mu 67) | 12 | `c * (0.25 + 0.75 * min(R[n] / 15, 1))` |
| drive (Stress VCA) | `12 + 18c` | 1 |

Vari-Mu 67 adds four times more colour at 15 dB of reduction or more than at
none. Stress VCA redesigns `d` every frame while the colour ramp moves.
A model change and `reset` redesign the shaper from the current colour
value.

### Oversampling and residual

Use the half-band coefficients `q[0..31]` of [saturation.md](saturation.md).
For channel c and frame n, with `W` the 32-entry history of `w`:

```text
u[2n]   = w[n-16]
u[2n+1] = 2 * sum(q[j] * w[n-j], j = 0..31)
v[m]    = F(e(u[m]))         if blend != 0; v[m] = 0 if blend == 0
E[n]    = 0.5 * v[2(n-16)] + sum(q[j] * v[2(n-j-1)+1], j = 0..31)
```

Evaluate both 32-tap sums in the folded order `S` of saturation.md
("Folded odd-phase sum"): `u[2n+1] = 2 * S(x)` with `x[j] = w[n-j]`, and
`E[n] = 0.5 * v[2(n-16)] + S(x)` with `x[j] = v[2(n-j-1)+1]`, the folded sum
first and the centre-tap product added last. The current odd sample
`v[2n+1]` MUST NOT be used in `E[n]`. `E[n]` lines up with `w[n-32]`.

The residual then passes a one-pole DC blocker at 5 Hz, because a biased
shaper makes a DC offset:

```text
b5 = 1 / (1 + tan(pi * 5 / Fs))
E_hp = F(b5 * (E - E1) + (2*b5 - 1) * Y1)
E1 = F(E);  Y1 = E_hp
```

The blocker acts only on the residual, so colour 0 is still an exact
delay. A constant input loses its shaper residual over about 0.1 s.

### Output

```text
wet[n] = w[n-32] + E_hp[n]
y[n]   = F((1 - M) * x[n-32] + M * G * wet[n])
```

M is the ramped mix / 100 and G is `10^(makeup/20)` from the ramped make-up
(recomputed only while that ramp moves). At M = 0 the output is exactly
`x[n-32]`. With ratio 1:1 (not Console Bus or FET 76), colour 0, make-up 0 and mix
100%, the output is exactly `x[n-32]`, apart from the flush and the sign of
zero.

## Meters

*Added 9 November 2026.* This value adds to `gain_reduction_db()`; it does
not change it or the audio.

| ID | key | name | unit | read | group |
| --- | --- | --- | --- | --- | --- |
| 1 | `detector_db` | Detector level | dB | max | none |

`detector_db` is `max(L[n])` over the frames of the last block: the level of
the model's detector in dBFS (step 3 of the signal flow), before a feedback
model subtracts `R[n-1]`. With an external key it reads the key in use.
Silence reads the detector floor. A view places
this level on the static transfer curve. After creation and after reset it
reads -inf until the next block. The reference vectors do not hold meter values; the `lambda-dsp` tests
check them.

## Latency

| System rate | Latency |
| --- | --- |
| 48000 Hz | **32 frames** (0.667 ms) |
| 96000 Hz | **32 frames** (0.333 ms) |

The half-band pair has 64 high-rate frames of group delay, 32 base-rate
frames. The dry delay and the `w` delay are also 32 frames. The latency MUST
NOT change with the model, colour, mix or any other parameter. The gain is
computed from the undelayed input, so it reaches the output 32 frames after
the frame that caused it. The meter is not delayed.

## Stereo behaviour

Linked. The key level is the larger of the two channel keys (step 2), so
all detectors and the follower are shared and both channels get the same
gain. The key filters, the FIR and dry histories and the DC blockers are
per channel; the shaper is applied to each channel on its own. A stereo
channel with the louder signal gives the same samples as a mono instance
with that signal. Silence in one channel stays exactly zero.

## Reset and warm-up

Creation sets the table defaults and the reset state. `reset` keeps the
targets and stored raw values, jumps every ramp to its target, recomputes
the make-up gain and the shaper, and zeros the detectors, the follower,
the key filters, all histories, the DC blockers, the cursor and the meter.
After reset the output equals a new instance with the same targets.

The first 32 output frames are the zero history. The detectors need about
5 time constants (RMS 50 ms, VU 100 ms) and the follower needs its own
attack time. Static vectors settle for 0.15 s. Spectrum vectors discard
4096 frames.

## Vector tolerances

File: `spec/vectors/character_compressor.cbor`. Unlisted parameters are at
their defaults. Each case sets its targets and resets before frame 0, except
the automation events. Check codes are in
[vector-format.md](../../tools/lambda-vectors/vector-format.md).

Every case carries the general checks: per sample
`abs(e) <= 5e-5 + 2e-3 * abs(y_ref)`, per plane
`RMS(e) <= 1e-5 + 2e-3 * RMS(y_ref)`, and each block meter within 0.05 dB.
Startup samples are included.

| Case | Rates, widths | Settings | Extra check |
| --- | --- | --- | --- |
| `vca_defaults-*` | both, both | defaults; impulse, sine, levels, noise, sweep | none |
| `<model>-impulse`, `<model>-sine` | both, both | each model 1..7; T -30, 4:1, attack 1, release 50, colour 50 | none |
| `latency32-mix0`, `latency32-mix100` | both, both | colour 100; impulse 1e-4 on the left | largest sample at frame 32; right channel exactly zero |
| `<model>-static-<L>dbfs` | 48 kHz, mono | each model, T -20, attack 1, release 50, colour 0; constant level L | reduction in the last 64 frames within 0.05 dB of: VCA 160, VU 60, Stress VCA 4:1 at -5: 11.25; Console Bus 3:1 (snaps to 4:1) at -5: 11.25; FET 76 6:1 (snaps to 8:1) at -5: 13.125; Opto 2A, Blue Opto 3:1 at 0: 13.3333; Vari-Mu 67 4:1 at -10: 3.0336 |
| `vca-attack_release` | both, mono | T -20, 4:1, attack 2, release 20, colour 0; -40 → -10 dBFS at 20 ms → -40 at 70 ms | 63.2% of 7.5 dB after `2 ms * Fs` frames; 36.8% after `20 ms * Fs`; both within 10%, counted from 32 frames after each step |
| `fet-attack_release` | both, mono | FET 76, T -20, 4:1, attack 0.8, release 50, colour 0; same steps | 63.2% after `ceil(-1 / ln(1 - 4 * min(step(0.8), 0.25)))` frames (10 at 48 kHz, 19 at 96 kHz), within 1 frame; release 36.8% after `50 ms * Fs` within 10% |
| `opto_tube-colour100_1khz` | 48 kHz, mono | Blue Opto, 1:1, colour 100; 1 kHz sine, peak 0.25 | after 4096 frames, over a 20 ms coherent window, amplitudes at 1, 2, 3 and 5 kHz agree with the reference within 0.5 dB |
| `automation` | both, both | at frame 0: T -30, 8:1, auto on, make-up 6, colour 60, mix 70, key high-pass on at 300 Hz; at half the ramp: model FET 76, T -24; levels stimulus | general checks only |

The kernel tests also check, at both rates: the static points above; the
VCA 160 and Console Bus (stepped) time constants; the FET 76 loop time constant; the
two-stage release after long and short holds for Opto 2A and VCA auto; the
detector ballistics; colour 0 as an exact delay for models 0 to 6; odd-only
harmonics for VCA 160, VU 60 and Console Bus and even harmonics for FET 76, Blue Opto and
Vari-Mu 67 at colour 100; the Vari-Mu 67 colour rise with gain reduction; no DC
from a biased shaper; fixed latency for all models; block-split and reset
invariance; stereo link; and finite output with loud noise at every
extreme and with model changes.
