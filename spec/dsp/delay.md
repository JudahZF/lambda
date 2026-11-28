# Delay

Status: **implemented reference**, 3 October 2026; the bucket-brigade and
tape characters are a **draft**, 7 November 2026. Kernel:
`crates/lambda-dsp/src/fx/delay.rs`. FX kind: `Delay` (wire code 11).
This follows the conventions and real-time rules in [README.md](README.md).

## Purpose

Delay is a mono or stereo musical delay for a send/return bus. It has a
manual time or a tempo-synced time, filtered feedback, optional stereo
ping-pong, and a dry/wet mix. The feedback filters change later repeats.
Three characters set the delay line itself. Digital is a clean line: the
first wet tap is not filtered. Bucket brigade models an analogue BBD line:
its bandwidth falls as the delay time grows, a compander-style saturation
and optional faint clock noise colour the record path. Tape models a tape
echo: wow and flutter move the playback position, and saturation, a head
bump and high-frequency loss colour the record path. The analogue record
path applies on every trip through the line, so repeats get darker and
softer. Age sets how worn the analogue character is. Delay is a PC effect;
the current Qubit baseline does not advertise it.

## Parameters

IDs 1–4 retain the keys from the initial catalogue. IDs 5–9 came next.
IDs 10–12 (7 November 2026) add the characters. At their defaults (Digital)
the output is bit-identical to the kernel without them, whatever the age
and noise values.
Descriptor tapers describe the control mapping, not the smoothing domain.
A toggle uses 0 for off and 1 for on. A choice uses a whole-number index.
Unknown parameter IDs MUST have no effect. Values inside the descriptor
range are a caller precondition.

| ID | key | name | unit | min | max | default | taper | kind | smoothing |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `time_ms` | Time | ms | 1 | 2000 | 350 | Log | continuous | 20 ms linear crossfade between fixed taps, only when sync is off |
| 2 | `feedback_percent` | Feedback | % | 0 | 95 | 30 | Linear | continuous | Divide by 100, then ramp linear gain for 20 ms |
| 3 | `high_cut_hz` | High cut | Hz | 20 | 20000 | 8000 | Log | continuous | Transform to low-pass pole, then ramp the pole for 20 ms |
| 4 | `mix_percent` | Mix | % | 0 | 100 | 100 | Linear | continuous | Divide by 100, then ramp linear wet fraction for 20 ms |
| 5 | `sync` | Sync | none | 0 | 1 | 0 | Linear | toggle | Store immediately; crossfade to the resulting fixed tap for 20 ms |
| 6 | `tempo_bpm` | Tempo | BPM | 30 | 300 | 120 | Linear | continuous | Store immediately; crossfade to the resulting fixed tap for 20 ms when sync is on |
| 7 | `division` | Division | none | 0 | 10 | 2 | Linear | choice (labels below) | Store immediately; crossfade to the resulting fixed tap for 20 ms when sync is on |
| 8 | `low_cut_hz` | Low cut | Hz | 0 | 2000 | 120 | Linear | continuous | Transform to high-pass pole and bypass amount; ramp both for 20 ms |
| 9 | `ping_pong` | Ping-pong | none | 0 | 1 | 0 | Linear | toggle | Ramp the cross-channel feedback fraction for 20 ms; no audio effect in mono |
| 10 | `character` | Character | none | 0 | 2 | 0 | Linear | choice: 0 `Digital`, 1 `BBD Echo`, 2 `Tape Echo` (this document calls 1 and 2 Bucket brigade and Tape) | None; applies on the next frame (see "Analogue characters") |
| 11 | `age_percent` | Age | % | 0 | 100 | 25 | Linear | continuous | Ramp in percent for 20 ms; the analogue design follows every 32 frames |
| 12 | `noise` | Noise | none | 0 | 1 | 0 | Linear | toggle | None; applies on the next frame; only with an analogue character |

`tempo_bpm` uses `Unit::Bpm` (changed from `Unit::None` on 9 November
2026; the key and ID are the same). It takes any value in range. There is no clock input, tap detector, or
transport phase in this kernel. The host can supply a measured tempo
through parameter 6. Sync computes an interval, not a grid-aligned onset.

Division labels and their lengths in quarter-note beats MUST be:

| index | label | quarter-note beats |
| --- | --- | --- |
| 0 | `1/2` | 2 |
| 1 | `dotted 1/4` | 3/2 |
| 2 | `1/4` | 1 |
| 3 | `1/4 triplet` | 2/3 |
| 4 | `dotted 1/8` | 3/4 |
| 5 | `1/8` | 1/2 |
| 6 | `1/8 triplet` | 1/3 |
| 7 | `dotted 1/16` | 3/8 |
| 8 | `1/16` | 1/4 |
| 9 | `1/16 triplet` | 1/6 |
| 10 | `1/32` | 1/8 |

A low cut of exactly 0 Hz bypasses the high-pass filter. A high cut of
exactly 20000 Hz bypasses the low-pass filter at **both** sample rates.
20000 is an off sentinel, not a 20 kHz low-pass response. Below this
endpoint, high cut is a real cutoff. These bypass states are needed for
unfiltered feedback vectors. Changes into or out of bypass are smoothed.

## Signal flow

For each frame, in this order:

1. If no time crossfade is active, start a crossfade to the pending
   destination, if it differs from the current tap. Advance the crossfade
   and every smoother once, shared by both channels. Clamp the used
   smoother values to their legal ranges as specified below.
2. Read each channel's fixed old and new taps before writing the current
   frame. Interpolate stored samples only for fractional tap positions.
   During a time change, blend the two tap outputs with a linear crossfade.
   Otherwise read only the settled tap.
3. Update the feedback high-pass state from the crossfaded wet output.
   Blend the high-pass response with bypass using its smoothed amount.
4. Update the feedback low-pass state from that signal.
5. Blend same-channel and opposite-channel filtered feedback. Multiply
   by feedback gain. Add the channel's unmodified input. Digital writes
   the result to its delay line. An analogue character first passes it
   through its record path.
6. Output the linear dry/wet mix of the current input and the same
   crossfaded wet output used by the feedback path.
7. Advance the shared circular write index once.

Step 1 also advances the age and clock ramps once per frame, for every
character. For an analogue character it also advances the 32-frame design
clock, the transport generators and the noise generator; Digital holds
them (see "Analogue characters"). Only Tape uses the transport
offset in step 2; only an analogue character uses the record path in
step 5.

All channel tap outputs and both filter outputs MUST be computed before
either feedback write. Dry input is not filtered or cross-routed. The delay line and filters
continue to run at mix 0%; changing mix does not discard the tail. There is
no limiter, output clamp, oversampling, or gain-reduction meter. Only the
analogue record path saturates.

## Equations

### Number format and ramps

Let `Fs` be 48000 or 96000 Hz. Audio, circular memory, filter histories,
poles, gain-ramp states, and all audio arithmetic use `f32`. Pole and
synced-time formulas use `f64` and round once to `f32`. Each fixed tap
position is the exact `f64` conversion of the derived `f32` frame target.
Tap positions never slew. The crossfade fraction is computed from integer
elapsed frames in `f64`, then rounded once to `f32`. The reference uses
ordinary multiply and add operations, not an explicit fused multiply-add.

The time crossfade and other parameter ramps last
`R = round(Fs * 20 / 1000)` frames: 960 frames at 48 kHz and 1920 frames at
96 kHz. The following ramp rule applies to feedback, filter poles,
high-pass amount, ping-pong fraction and wet fraction, not to time.
When a target `t` changes, save the current raw ramp value `v0`, compute
`s = (t - v0) / R` in `f32`, and set the remaining count to `R`.
At the beginning of each audio frame:

- If the count is greater than 1, add `s` to the current value and
  decrement the count.
- If the count is 1, assign exactly `t` and set the count to 0.
- If the count is 0, retain the current value.

Thus the first affected sample uses one step, not `v0`. A new target during
one of these ramps restarts a full `R`-frame ramp from the current raw
value, even when the target is unchanged. Used ramp outputs MUST be
clamped: feedback to `[0, 0.95]`, and both poles, high-pass amount,
ping-pong fraction, and wet fraction to `[0, 1]`. These clamps do not
overwrite the raw smoother state. They guard against accumulated rounding
near an endpoint. Time changes use the distinct pending rule below.

### Time and interpolation

Let `B` be the selected division length in quarter-note beats. The target
interval is computed in `f64`:

```text
sync off: T_ms = f64(time_ms)
sync on:  T_ms = clamp(60000 * B / f64(tempo_bpm), 1, 2000)
D_target = f32(T_ms * Fs / 1000)
```

The manual time remains stored while sync is on. Turning sync off requests
that time with the same 20 ms crossfade and pending rule. A synced interval
above 2 s MUST saturate at 2 s; it MUST NOT wrap or use a longer allocation.
For example, 30 BPM at `1/2` requests 4 s and produces 2 s. At 120 BPM,
`1/4` is 500 ms, `dotted 1/8` is 375 ms, and `1/8 triplet` is 500/3 ms.

A time change uses a **linear crossfade between two fixed taps**. If idle,
a changed derived frame target starts a crossfade from the current tap to
that target. The old and new delay distances MUST remain fixed for all
`R` frames. No intermediate delay distance is read, so large changes do
not sweep through unrelated stored audio or modulate a moving tap's pitch.
Only the two audible tap signals contribute during the change.

While a crossfade is active, a further time change MUST NOT restart it or
move either tap. Store only the latest requested destination, replacing
any earlier pending destination. Finish the active fade first. On the
**next frame**, start a new full `R`-frame fade from its completed
destination to the latest request, if they differ. A request equal to the
active destination cancels a previously pending fade. A request equal to
the old tap queues a return fade; it does not reverse the active fade.
There is one pending destination, not a growing queue.

An unchanged derived target does not start or restart a fade. This includes
manual-time edits during sync and tempo or division edits while sync is
off. All time controls use the same rule. Several writes before the first
audio frame still retain the first active destination and the latest
pending destination.

The circular memory has `L = 2*Fs + 1` two-channel frames. It is allocated
at creation, including for mono instances. The extra frame allows reading
both interpolation endpoints at the maximum delay. Its sample storage is
768008 bytes at 48 kHz and 1536008 bytes at 96 kHz. Let `w` be the current
write index and `M[i,c]` the stored frame and channel. For each fixed tap
`D`, in `f64` frames, clamp `D` to `[Fs/1000, 2*Fs]` and read:

```text
k = floor(D)
u = f32(D - f64(k))
i_near = (w + L - k) mod L
i_far  = (i_near + L - 1) mod L
near = M[i_near,c]
far  = M[i_far,c]
tap_c(D,n) = flush(near), if u = 0
           = flush(near + u * (far - near)), otherwise
```

Let `j=1..R` count frames in the active crossfade. `D_old` and `D_new`
are fixed throughout that fade. Its wet output is:

```text
old = tap_c(D_old,n)
new = tap_c(D_new,n)
a = f32(f64(j) / f64(R))
d_c[n] = flush(old + a * (new - old)), for 1 <= j < R
d_c[n] = new, exactly, for j = R
```

On frame `R`, settle the current tap to `D_new`. Do not start a pending
fade on that same frame. When idle, `d_c[n] = tap_c(D_current,n)`.
The first affected frame uses `a=1/R`, not zero. For finite nominal audio,
the crossfaded output stays between the two tap outputs, within `f32`
rounding and the flush floor. Linear weights, not equal-power weights,
prevent a gain burst when the tap signals are correlated. The same
`d_c[n]` feeds the output mix and the feedback filters below.

Read before writing. Advance `w = (w+1) mod L` after the whole stereo frame.
For a settled integer `D=N`, an input impulse at frame 0 first appears at
frame `N`. For `D=N+u`, `0<u<1`, the first wet impulse has samples `1-u`
at frame `N` and `u` at frame `N+1`. This interpolation applies to all
repeats; fractional repeats are not single-sample impulses.

### Feedback filters

These are first-order filters. Their cutoff definition is the exponential
pole formula below, not an exact digital −3 dB point and not a bilinear
transform. Let `F` be the stored low-cut parameter and `H` the stored
high-cut parameter. Targets computed in `f64`, then rounded to `f32`, are:

```text
F_design = F, if F > 0; otherwise 20 Hz
A_target = f32(exp(-2*pi*f64(F_design)/Fs))
e_target = 1, if F > 0; otherwise 0
C_target = 0, if H == 20000 Hz
         = f32(exp(-2*pi*f64(H)/Fs)), otherwise
```

`A` and `C` are the smoothed high-pass and low-pass poles. `e` is the
smoothed high-pass amount. The 20 Hz design while high-pass is bypassed
keeps a bounded, running filter history; at `e=0` it has no audio effect.
High-pass bypass is a response blend, so enabling it does not switch in
an unsmoothed response. Low-pass bypass uses `C=0`, also reached by a ramp.

Each channel has separate low-frequency state `z_c` and low-pass state
`l_c`. Update them once per frame:

```text
z_c[n] = flush((1-A[n])*d_c[n] + A[n]*z_c[n-1])
h_c[n] = d_c[n] - e[n]*z_c[n]
l_c[n] = flush((1-C[n])*h_c[n] + C[n]*l_c[n-1])
```

For fixed coefficients and no flush, the feedback-filter transfer is:

```text
H_HP(z) = 1 - e*(1-A)/(1-A*z^-1)
H_LP(z) = (1-C)/(1-C*z^-1)
H_feedback(z) = H_HP(z) * H_LP(z)
```

At `e=1`, `H_HP(z) = A*(1-z^-1)/(1-A*z^-1)`. At `e=0` it is unity.
At `C=0`, the low-pass response is unity. A pole has the state decay
constant `tau = -1/(Fs*ln(pole))` seconds; with the specified nonzero
cutoff this equals `1/(2*pi*cutoff_hz)` before `f32` rounding. These are
filter decay constants, separate from the 20 ms parameter ramps.

### Feedback routing and mix

Let `g` be smoothed `feedback_percent/100`, `p` the smoothed ping-pong
fraction, and `m` smoothed `mix_percent/100`. In stereo, `other(L)=R` and
`other(R)=L`. In mono, `other(0)=0` even when ping-pong is on.

```text
r_c[n] = l_c[n] + p[n]*(l_other(c)[n] - l_c[n])
M[w,c] = flush(x_c[n] + g[n]*r_c[n])   // Digital; see "Analogue characters"
y_c[n] = (1-m[n])*x_c[n] + m[n]*d_c[n]
```

This is a linear mix, not an equal-power curve. At settled `m=0`, copy
`x_c[n]` directly instead of evaluating the two-term mix. This also
preserves signed zero and subnormal input bits; the musical delay is still
running.
At `m=1`, the output is only the wet tap. No gain is applied to the first
wet tap. With integer time, bypassed filters, and fixed feedback `g`, the
first repeat has amplitude 1, the second `g`, the third `g^2`, and repeat
`j` has amplitude `g^(j-1)` before flushing. Feedback is limited to 0.95,
not unity. Mix, time, and ping-pong do not change that limit.

`flush(v)` returns +0 if `abs(v) < 1e-20`; otherwise it returns `v`. Flush
after fractional tap interpolation, after a tap crossfade, after each
filter-state update, and after each memory write. The final dry/wet output is not flushed, so a settled dry
mix also preserves finite input below the state-flush floor.

### Analogue characters

`character` selects the record path `P` in the memory write above:

```text
Digital:            M[w,c] = flush(v_c[n])
Bucket brigade, Tape: M[w,c] = flush(P_c(v_c[n]))
v_c[n] = x_c[n] + g[n]*r_c[n]
```

Digital is the kernel of the sections above, bit for bit, at any age and
noise value. On a Digital frame only the two ramps of item 1 below advance.
The design clock, the generators, the drift state and both phases keep
their values; Digital never reads them. A later change to an analogue
character finds them in a defined state: it designs on its first frame and
continues the generator sequences from where they stopped. The analogue
state is thus a function of the analogue frames since creation or reset,
not of all frames.

**Per-frame order.** After the step-1 ramps, and before the taps are read:

1. Tick the age ramp `age_percent` and the clock ramp `clock_ms` (both
   `f32`, 20 ms linear). `clock_ms` follows the derived target time:
   every time-control write (time, sync, tempo, division) sets its target
   to `f32(T_ms)`, the same value that sets `D_target`. Creation settles it
   at 350 ms; reset jumps it to its target. This item runs for every
   character. For Digital, stop here: the noise values and `o` are 0 and
   items 2–4 do not run.
2. If the design clock is 0, design the record path from the ramped values
   (below). Then advance the clock by one, modulo 32. The clock is 0 at
   creation and reset, and any write to `character` sets it to 0, so the
   next frame designs. Other writes do not restart it.
3. Advance the drift generator, read the wow and flutter phases, then
   advance both phases (below).
4. Draw two noise values, left then right, also in mono.

A change of `character` to a different value clears the four one-pole
states and both bell states of the record path. The delay memory, the
feedback filters and the generators keep their state. There is no
crossfade; a change can click in a running tail. A `noise` write applies
on the next frame.

**Generators.** Both random generators are xorshift32 on a `u32` state `x`:

```text
x = x ^ (x << 13);  x = x ^ (x >> 17);  x = x ^ (x << 5)
u = f32(x >> 8) / 8388608 - 1          // uniform in [-1, 1), exact
```

The noise state starts at `6d2b79f5` and the drift state at `9e3779b9`
(hexadecimal), at creation and reset. The two phases are `u32`
accumulators: wow starts at `00000000` with
`step_w = round(0.55*2^32/Fs)`, flutter starts at `40000000` with
`step_f = round(6.3*2^32/Fs)`, computed in `f64` at creation. The
parabolic sine of a phase is, in `f64`:

```text
t = 1 - 2*(f64(phase)/4294967296)
S(phase) = 4*t*(1 - abs(t))
```

It is 0 at phase 0, +1 at a quarter turn and -1 at three quarters, with a
continuous slope. The drift is one-pole low-passed noise at 1.5 Hz, scaled
to unit RMS and clamped:

```text
k64 = 1 - exp(-2*pi*1.5/Fs)              // f64, at creation
k   = f32(k64);   K = f32(sqrt(3*(2-k64)/k64))
drift = flush(drift + k*(u_drift - drift))  // f32; 0 at creation and reset
R = clamp(K*drift, -2, 2)                // f32
```

**Design**, every 32 frames, in `f64` from `a = f64(age_percent)*0.01`:

| Value | Bucket brigade | Tape |
| --- | --- | --- |
| Low-pass cutoff `f_lp` | `clamp(1200/(f64(clock_ms)*0.001), 1000, 12000) * (1 - 0.5*a)` Hz | `10000*(1 - 0.65*a)` Hz |
| Drive `k_d` | `f32(0.2 + 0.6*a)` | `f32(0.3 + 1.2*a)` |
| Head bump `G` | none | `1.5 + 2.5*a` dB at 100 Hz, Q 0.9 |
| Wow depth `W` | 0 | `(0.2 + 1.4*a)*Fs*0.001` frames |
| Flutter depth `Q_f` | 0 | `(0.01 + 0.05*a)*Fs*0.001` frames |
| Noise gain `n_g` | `f32(10^(-78/20)*(1 + 3*a))` | the same |

The low-pass pole is `Lp = f32(exp(-2*pi*f_lp/Fs))`. A digital design does
nothing. The bucket-brigade bandwidth tracks the clock of a real BBD line:
a longer delay needs a slower clock, so the line is darker. At age 0 it is
12 kHz up to 100 ms, 3.43 kHz at the default 350 ms, 1.2 kHz at 1 s and
1 kHz from 1.2 s; age 100% halves it.

The head bump is the `eq.md` bell band (the state-variable form of
`EqBand`, shape Bell) with `A = 10^(G/40)`, `g = tan(pi*100/Fs)`,
`k = 1/(0.9*A)`, mix `[1, k*(A*A-1), 0]`, run in `f64`. Its peak gain is
exactly `A*A = 10^(G/20)` at 100 Hz and it is at least 1 everywhere. The
bump scale is `s_b = f32(10^(-G/20))`, so `s_b * bell` is at most 1 at
every frequency: the bump lifts the low end relative to the rest by `G` dB
and the mid band drops by `G` dB.

**Record path** `P_c(v)`, in `f32` except the bell:

```text
y = v / (1 + k_d*abs(v))                 // saturation
y = y + n_g*u_noise_c   if noise is on    // c = 0 left/mono, 1 right
y = s_b * f32(bell_c(f64(y)))   Tape only
s1_c = flush((1-Lp)*y    + Lp*s1_c)
s2_c = flush((1-Lp)*s1_c + Lp*s2_c)
P_c(v) = s2_c
```

The saturation has slope 1 at zero, is odd, and satisfies
`abs(y) <= abs(v)` and `abs(y) < 1/k_d`. It models the gain compression of
a BBD compander and of tape at high level. There is no oversampling.

**Tape transport.** For Tape only, both tap positions of step 2 move by

```text
o = W*(0.7*S(wow_phase) + 0.3*f64(R)) + Q_f*S(flutter_phase)
tap_c(D_old + o, n),  tap_c(D_new + o, n)
```

using the phases before this frame's advance. The offset is shared by both
channels (one transport) and `abs(o) <= 1.3*W + Q_f`: at most 0.26 ms at
age 0 and 2.14 ms at age 100%. The tap clamp to `[Fs/1000, 2*Fs]` frames
still applies. For the other characters `o` is exactly 0 and the positions
are not changed.

**Stability.** The loop gain is the product of the feedback gain
(`<= 0.95`), the feedback filters (`<= 1`), the record-path filters
(`<= 1`: each one-pole and the scaled bell) and the saturation
(`abs(y) <= abs(v)`). It stays below 1 at every frequency and setting, so
no character can run away. The saturation also bounds every analogue
memory write below `1/k_d + n_g`, at most 5.01.

## Latency

The reported compensation latency MUST be **0 frames** at both 48 kHz and
96 kHz, for all parameter settings. The dry signal is immediate. The wet
tap's 1–2000 ms delay is the musical effect, not an algorithmic latency to
be aligned away by the graph compiler. The PC engine's block latency is
outside this kernel.

## Stereo behaviour

Both channels use the same delay interval, parameter ramps, feedback gain,
filter coefficients, and wet fraction. They have separate memory and
filter histories. With ping-pong off, no signal crosses channels. With
ping-pong on, feedback crosses channels **after** each channel's filters.
The first wet tap stays on the input side. An impulse in left produces
left at `D`, right at `2D`, left at `3D`, and so on. An impulse in right
produces the mirrored pattern. Stereo input is not summed to mono. Mono
input in a stereo instance must be supplied on the desired input side by
the caller; equal input on both sides remains equal on both sides.

During a ping-pong change, the feedback matrix is a linear blend:
`[[1-p,p],[p,1-p]]`. Output taps and the dry path do not change their side.
In a mono instance, ping-pong has no effect on audio, but its smoother
still advances.

The analogue record path has separate per-channel filter states and the
same coefficients. The tape transport offset is shared by both channels.
The noise generator draws a left and a right value on every analogue frame,
so the two sides get different noise and a mono instance uses the left
value.

## Reset and warm-up

Creation allocates the full delay memory, clears it, sets the write index
to 0, clears both channels' filter histories, and settles all smoothers
at descriptor defaults. No allocation, release, lock, I/O, or blocking
occurs in `process`, `set_param`, or `reset`.

`reset` MUST clear all circular memory and filter histories, restore the
write index to 0, retain every stored parameter, and jump all smoothers
to their current targets. It also clears the record-path states, restores
both generator seeds, both phases and the drift state, sets the design
clock to 0 and designs the record path at once from the settled targets.
Silence after reset stays exactly zero unless noise is on with an
analogue character. Select the latest requested time as the settled
tap, including a pending destination, and cancel the active and pending
crossfades. This includes pending bypass, mix, or ping-pong changes.
The first subsequent sample uses those settled targets.
No filter warm-up is required for zero-state vectors. At 100% wet the
output starts at zero and the first nonzero tap arrives at the specified
delay. There is no startup fade. To make a static-parameter vector, set
its parameters, call `reset`, and then present the input. For an automation
vector, do not reset; the first frame of a new fade uses its first
crossfade step. A change during a fade only updates its pending destination. Outputs MUST be independent of block boundaries for the same
frame-indexed parameter events.

## Vector tolerances

Run all vectors at both sample rates. Use mono and stereo where relevant.
Frame 0 is the input impulse frame. Unless stated otherwise, set the
parameters and reset before rendering; mix is 100%, feedback is 0%, low
cut is 0 Hz, high cut is 20000 Hz, sync is off, and ping-pong is off. An
implementation MUST satisfy these checks:

| stimulus and parameter points | measurement | tolerance |
| --- | --- | --- |
| Unit impulse; time 1, 350, and 2000 ms; each input side | First wet impulse index and silent prefix | Exactly `Fs*T_ms/1000`; no frame offset; silent-prefix absolute error ≤ 1e-7 |
| Same integer-time impulse | First wet peak and surrounding zeros | Peak absolute error ≤ 1e-6; surrounding absolute error ≤ 1e-7 |
| Unit impulse; time 1.01 ms | Two interpolation samples at `floor(D_target)` and the following frame | Each amplitude differs from `(1-u,u)` by ≤ 2e-6; no other output above 1e-7 |
| Unit impulse; time 1 ms; feedback 0, 50, and 95%; first nine repeats | Repeat `j` amplitude `g^(j-1)`, using `f32` gain and products | Absolute error ≤ 2e-6; off-grid samples ≤ 1e-7 |
| Unit impulse; every division; tempo 30, 120, and 300 BPM; sync on | Interval from the stated beat factors, saturated at 2 s | Frame index exact for these integer-frame points; amplitude error ≤ 1e-6 |
| Sync on, edit manual time; then turn sync off | Stored inactive manual time and derived target | No interval change while synced; after reset with sync off, manual interval applies exactly |
| Unit impulse in left, then a separate vector in right; time 1 ms; feedback 50%; ping-pong on | First five repeats alternate sides, first tap stays on input side | Exact side and frame; peak absolute error ≤ 1e-6; other side ≤ 1e-7 |
| Mono version of the preceding vector | Ping-pong does not change repeats | Residual absolute error ≤ 1e-7 against ping-pong off |
| Bounded nonzero input; mix 0%; feedback 95%; time 1 ms; ping-pong on | Dry residual while the delay tail runs | Reference `f32` output bit-identical; another implementation absolute error ≤ 1e-7 |
| Unit impulse; time 10 ms; feedback 50%; low cut 500 Hz; high cut 3000 Hz | First tap is raw; first 65 samples of the second repeat equal half the impulse response of `H_feedback` | Absolute error ≤ 2e-6; no filtered tail on the first tap above 1e-7 |
| Input `x_c[n]=0.5*sin(0.17*(n+29*c))`; feedback 0%; after 50 ms at settled time 10 ms, set time 20 ms | Fixed-tap crossfade and endpoint | For `j=1..R`, compare with `x_c[n-D_old]+(j/R)*(x_c[n-D_new]-x_c[n-D_old])`; error ≤ 2e-6; frame `R` uses only the new tap |
| Time 10 ms to 2000 ms; two fixed tap signals at +0.25 and -0.25 throughout the fade; intervening history at +1 (mirror signs on right) | No burst from intermediate history; linear envelope | Output stays in [-0.25, +0.25] within 2e-7; residual against the two-tap crossfade ≤ 2e-7; endpoint exact in reference |
| During a 10 to 20 ms fade, request 30 then 40 ms; separate vectors request 30 then 10, and 30 then 20 ms | One latest pending destination; completed fade is not restarted | Old and active destination positions stay exact for `R` frames; next fade starts on frame `R+1` at weight 1/R to 40 or 10 ms; a last request of 20 ms cancels the pending fade; audio residual ≤ 2e-6 |
| Nonzero two-channel history; time 10 to 2000 ms; bypassed filters, feedback 50%, ping-pong on | Feedback uses the same crossfaded wet output | Every write equals `x_c[n]+0.5*d_other(c)[n]` (same side in mono); absolute error ≤ 1e-7 |
| Start at 1999.75 or 1999.99 ms, then change to 2000 ms; also 1.01 to 1 ms; zero input | Fractional fixed positions and bound handling | Both positions remain exact until the endpoint; current position equals the target exactly after `R` frames; no panic, non-finite output, or read beyond allocation; output stays zero |
| Nonzero history, partial parameter ramps, then reset | No old tail, target parameters retained, fresh-instance equivalence | Silence after reset exact in reference; residual against fresh settled instance ≤ 1e-7 |
| Same input and frame-indexed time, feedback, cutoff, mix, sync, and ping-pong events; blocks of 1 versus varying blocks up to 1024 | Block partition invariance | Reference bit-identical; another implementation residual ≤ 1e-7 |
| Noise input; time 3.3 ms, feedback 80%, ping-pong on; character Digital with age 100% and noise on, after a change to Tape and back | Digital ignores the analogue controls | Reference bit-identical to the same vector at the defaults |
| Named points `bucket_brigade_5ms` and `tape_5ms`: time 5 ms, feedback 50%, filters off, age 50%, noise on; impulse and sine | Record path, noise and (tape) transport against the reference | Per sample ≤ 2e-5 + 2e-3·abs(reference); relative RMS ≤ 0.005; samples where the reference is zero (before the first tap) ≤ 1e-7 |
| 3 kHz sine, peak 0.01; bucket brigade, feedback 0%; time 50, 600 and 2000 ms at age 0, and 600 ms at age 100% | Steady first-tap gain against two one-poles at `f_lp` (12000, 2000, 1000, 1000 Hz) | Within 0.1 dB |
| Constant 0.5; time 1 ms, feedback 0%; both analogue characters at age 0 and 100% | Settled output `0.5/(1+0.5*k_d) * s_b` (`s_b = 1` for bucket brigade) | Absolute error ≤ 1e-4 |
| 100 Hz and 1 kHz sines, peak 0.01; tape, time 10 ms, feedback 0%; age 0 and 100% | Level difference equals `G` plus the two-one-pole loss difference | Within 0.3 dB |
| Tape transport for 10 s at age 0 and 100% | Offset stays within `1.3*W + Q_f`, spans more than `W`, repeats after reset; zero for the other characters | Exact bound; sequences bit-identical |
| Silence for 0.5 s, age 100%, time 10 ms, feedback 50% | Noise appears only with an analogue character and noise on; it differs between sides | Peak above 0 and below 1e-3 when on; exactly zero otherwise |
| Full-scale independent stereo noise for 3 s; time 1 ms, feedback 95%, ping-pong on, filters off, noise on; every character at age 0 and 100% | Loop stability | Every output finite and below 25 in magnitude |
| Impulse 0.5 left; sync on, 120 BPM, 1/16; feedback 50%, ping-pong on, low cut 200 Hz; every character | Sync, ping-pong and low cut with each character | Energy at `D` on the left and at `2D` on the right exceeds the other side by 1e4; the sum of the second repeat is below 2% of the first |

For the filter check, with settled poles `A` and `C`, the high-pass impulse
is `h[0]=A` and `h[k]=-(1-A)*A^k` for `k>0`. The low-pass impulse is
`b[k]=(1-C)*C^k`. The expected second-repeat sample is
`0.5 * sum(i=0..k, b[i]*h[k-i])`. This analytic check is separate from
reference-vector residuals. Parameter-automation vectors SHOULD also
retarget a delay before its previous crossfade completes and enter and leave
both filter bypass states. Such vectors compare against the sample
recurrences above, not a steady-state response approximation.
