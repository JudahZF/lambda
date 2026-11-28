# Rotary 122 (rotary speaker)

Status: **draft, PC only**, 7 November 2026. Kernel:
`crates/lambda-dsp/src/fx/rotary.rs`. FX kind: `Rotary` (wire code 25),
shown to operators as `Rotary 122` (renamed 28 November 2026).
This follows the conventions and real-time rules in [README.md](README.md).
Qubit does not run this kind yet.

## Purpose

`Rotary` models a rotating two-way speaker cabinet as heard through two
microphones. A crossover splits the input at 800 Hz. The high band feeds a
rotating horn and the low band a rotating drum. Each rotor gives each mic an
amplitude modulation (louder when the rotor faces the mic) and a Doppler
shift (a delay that is shortest when the rotor faces the mic). The rotors
have three speeds (Slow, Fast, Stop) and change speed with first-order
inertia, with separate acceleration and braking time constants for each
rotor. The model has no drive stage and no cabinet filter.

## Parameters

Descriptor tapers describe the control mapping, not the smoothing domain.
Unknown IDs MUST have no effect. Values inside the descriptor range are a
caller precondition.

| ID | key | name | unit | min | max | default | taper | kind | smoothing |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `mix_percent` | Mix | % | 0 | 100 | 100 | Linear | continuous | Divide by 100; 20 ms linear ramp of the wet fraction |
| 2 | `speed` | Speed | none | 0 | 2 | 0 | Linear | choice: 0 `Slow`, 1 `Fast`, 2 `Stop` | Not smoothed; the rotor inertia is the transition |
| 3 | `horn_accel_ms` | Horn acceleration | ms | 10 | 10000 | 160 | Log | continuous | Not smoothed; sets the time constant from the next frame |
| 4 | `horn_brake_ms` | Horn braking | ms | 10 | 10000 | 320 | Log | continuous | As ID 3 |
| 5 | `drum_accel_ms` | Drum acceleration | ms | 10 | 10000 | 4000 | Log | continuous | As ID 3 |
| 6 | `drum_brake_ms` | Drum braking | ms | 10 | 10000 | 1400 | Log | continuous | As ID 3 |
| 7 | `balance_percent` | Drum/horn balance | % | −100 | 100 | 0 | Linear | continuous | Divide by 100; 20 ms linear ramp of the position |
| 8 | `spread_percent` | Mic spread | % | 0 | 100 | 50 | Linear | continuous | Divide by 100; 20 ms linear ramp of the fraction |

IDs 3–4 are in group `Horn` (index 1) and IDs 5–6 in group `Drum` (index
2). The other IDs have no group.

Ramps follow the README rule (`R = round(Fs * 20 / 1000)` frames, the last
frame lands on the target). Used ramp values are clamped: mix and spread to
`[0, 1]`, balance to `[-1, 1]`.

The rotor rates are fixed:

| Rotor | Slow | Fast | Stop | AM depth `A` | Doppler base `B` | Doppler depth `P` | Angle after reset |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Horn | 0.8 Hz | 6.7 Hz | 0 Hz | 0.6 | 0.5 ms | 0.8 ms | 0 turns |
| Drum | 0.7 Hz | 5.9 Hz | 0 Hz | 0.3 | 0.5 ms | 0.3 ms | 0.25 turns |

## Signal flow

For each frame, in this order:

1. Advance the mix and balance ramps. If the spread ramp is not settled,
   advance it and recompute the mic angle.
2. Make the mono input: `x = 0.5 * (x_L + x_R)` in stereo, `x = x_0` in
   mono.
3. Split `x` into a low band and a high band (Linkwitz-Riley, 4th order,
   800 Hz).
4. Write the high band to the horn line and the low band to the drum line.
5. For the horn, then the drum: advance the rotor rate and angle, then read
   each mic's Doppler tap and apply its amplitude modulation. Add each
   rotor's mic signals, scaled by the balance gain, to the two mic sums.
6. In mono, the wet signal is the mean of the two mics.
7. Make each output channel from the dry input and its mic (stereo) or the
   mean (mono).

## Equations

### Numbers

`Fs` is 48000 or 96000. Audio, the lines, the Hermite read, the AM gains,
the balance and the mix use `f32`. Filter states, rotor rates, angles,
mic angles and Doppler delays use `f64`. `f32(v)` is one rounding from
`f64`. The reference uses plain multiply and add.

### Crossover

The crossover uses the TPT state-variable section of [eq.md](eq.md) with
`k = sqrt(2)` (Butterworth) and `g = tan(pi * min(800, 0.49*Fs) / Fs)`:

```text
a1 = 1 / (1 + g * (g + k))
a2 = g * a1
a3 = g * a2
v3 = in - ic2
v1 = a1 * ic1 + a2 * v3
v2 = ic2 + a2 * ic1 + a3 * v3
ic1 = flush64(2*v1 - ic1)
ic2 = flush64(2*v2 - ic2)
low-pass output  = v2
high-pass output = in - k*v1 - v2
```

`flush64(v)` is 0 if `|v| < 1e-20`, else `v`. Two low-pass sections in
series make the low band and two high-pass sections in series make the high
band; all four have their own state and take `f64(x)`:

```text
low  = flush(f32(LP(LP(x))))
high = flush(f32(HP(HP(x))))
```

Each band is −6.02 dB at 800 Hz. The two bands sum to a second-order
all-pass, so `low + high` has a flat magnitude at all frequencies.

### Doppler lines

Each rotor has a mono line with the same layout and read as the pitch
shifter's delay line ([pitch.md](pitch.md), "Delay line"): a power-of-two
length `L` with room for `B + P` ms plus 3 frames, flushed writes, and a
4-point Catmull-Rom read with the delay clamped to `[1, L - 3]`. `s(0)` is
this frame's write. The Doppler delays here are at least 24 frames and below
`L - 3`, so the clamp never applies.

### Rotor motion

For each rotor, `T` is the rate of the selected speed from the table. The
time constants `tau_a` (acceleration) and `tau_b` (braking), in ms, set:

```text
c_a = 1 - exp(-1000 / (tau_a * Fs))
c_b = 1 - exp(-1000 / (tau_b * Fs))
```

Per frame, with rate `f` (Hz) and angle `theta` (turns, in `[0, 1)`):

```text
c     = c_a if T > f, else c_b
f     = f + c * (T - f)
f     = 0 if |f| < 1e-20
theta = theta + f / Fs
theta = theta - floor(theta)
```

So a speed change is an exponential approach: after `round(tau * Fs)`
frames, the rate has covered `1 - e^-1` (63.2 %) of the step. Acceleration
uses `tau_a` and slowing down (to Slow or to Stop) uses `tau_b`. At Stop
the rotor coasts down and keeps its last angle. The rate and the angle
update before they are used in this frame.

### Mics

The mics are at angles `-phi` (left) and `+phi` (right), with
`phi = 0.25 * spread` turns (`spread` in `[0, 1]`). So 0 % puts both mics
together and 100 % puts them 180° apart. With `(C, S) = (cos, sin)` of
`2*pi*phi` and `(c, s) = (cos, sin)` of `2*pi*theta`, the facing of a rotor
to each mic is the cosine of the angle between them:

```text
facing_L = c*C - s*S        (= cos(2*pi*(theta + phi)))
facing_R = c*C + s*S        (= cos(2*pi*(theta - phi)))
```

For a rotor with constants `A`, `B`, `P` and a mic with facing `F`:

```text
away  = 0.5 * (1 - F)                          (0 facing, 1 away; f64)
delay = (B + P * away) * Fs / 1000             (frames, f64)
gain  = 1 - A * f32(away)                      (f32)
mic   = gain * read(delay)
```

The gain is 1 when the rotor faces the mic and `1 - A` when it faces away.
The delay goes from `B` to `B + P`; its rate of change is the Doppler
shift. At Fast, the horn's peak pitch deviation is about
`pi * P * 6.7 Hz = 1.7 %` (about 29 cents), the drum's about 0.6 %.

### Balance, mix and mono

With `b` the ramped balance:

```text
horn_gain = min(1, 1 + b)
drum_gain = min(1, 1 - b)
wet_c = (0 + horn_gain * horn_mic_c) + drum_gain * drum_mic_c
```

`b = -1` is the drum only and `b = +1` the horn only. In a mono instance,
`wet = 0.5 * (wet_L + wet_R)`. The output, with `m` the ramped wet
fraction:

```text
y_c = (1 - m) * x_c + m * wet_c,  if m > 0
    = x_c, exactly,               if m <= 0
```

### Flush

`flush(v)` returns +0 if `|v| < 1e-20`, else `v`. Flush the crossover
states (`flush64`), both band outputs, each line write and the rotor rate.
The output is not flushed.

## Latency

The reported latency MUST be **0 frames** at 48 kHz and at 96 kHz. The dry
path is not delayed. The wet path has the Doppler delay, 0.5 to 1.3 ms for
the horn and 0.5 to 0.8 ms for the drum, plus the crossover phase. These are
part of the effect and are not aligned away.

## Stereo behaviour

A stereo instance sums its input to mono, `0.5 * (x_L + x_R)`, as a real
cabinet has one input. The left output is the left mic and the right output
the right mic. The dry path keeps each channel. A mono instance outputs the
mean of the two mics, so its output equals the mean of a stereo instance's
two outputs for the same mono input.

## Reset and warm-up

Creation allocates both lines, sets every parameter to its default, then
resets. `reset` clears the crossover states and both lines, sets each rotor
rate to the rate of the selected speed (no spin-up) and each angle to its
reset angle (horn 0, drum 0.25 turns), jumps the mix, balance and spread
ramps to their targets and recomputes the mic angle. Stored parameters,
including the speed and the time constants, stay. No allocation, release,
lock or I/O occurs in `process`, `set_param` or `reset`.

The wet output starts after the crossover and the Doppler delay fill, a
few milliseconds. No other warm-up is needed for zero-state vectors. To
test a spin-up, reset at one speed and change the speed without a reset.
Outputs MUST NOT depend on block boundaries for the same frame-indexed
parameter events.

## Vector tolerances

The vectors are in `spec/vectors/rotary.cbor`. Every case runs at both
rates and both widths. Set the listed parameters, reset, then present the
input, except where an event list says otherwise.

| Case | Stimulus and points | Checks |
| --- | --- | --- |
| `slow_defaults-*` | All five stimuli at the defaults (512 frames at 48 kHz) | Sample error ≤ 1e-4 absolute; every output finite and below 8 |
| `fast_wide-*` | Impulse and sine; Fast, spread 100 % | As above |
| `spin_up-sine` | 1 kHz sine, 100 ms; spread 100 %; reset at Slow, then Fast at frame 0 without reset | As above |

The kernel tests also check, at both rates: each speed's settled rotor
rates (within 1e-9 Hz) and the angle turned in one second (within 1e-6
turns); the four time constants (63.2 % of the step after `round(tau*Fs)`
frames, within 1e-6); Stop brings both rotors to rest and holds their
angles; the crossover sum is flat within 0.01 dB from 40 Hz to 15 kHz and
each band is −6.02 ± 0.05 dB at 800 Hz; with a constant input, the drum
alone and both mics together give a gain curve from 0.35 to 0.5 that
repeats at the Fast drum rate; mono output is the mean of the two mics;
mix 0 is bit-exact dry; block splits do not change the output; 3 s of
full-scale noise at the extremes stays finite and bounded; and reset gives
the output of a fresh instance.
