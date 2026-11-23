# Loudness, true-peak and correlation meters

Status: **draft, PC only**, 14 November 2026. Code:
`crates/lambda-dsp/src/loudness.rs` (`Loudness`, `KWeighting`),
`crates/lambda-dsp/src/true_peak.rs` (`TruePeak`, the annex 2 table) and
`crates/lambda-dsp/src/correlation.rs` (`Correlation`). The engine side is
in `docs/architecture.md` section 5.2, "Metered taps". The Qubit role does
not offer these meters; its capabilities leave out key 20.

## Purpose

The meters of a metered tap: loudness after ITU-R BS.1770-4 and EBU R 128
(momentary, short-term, integrated and loudness range after EBU Tech 3342),
the true peak of each side after BS.1770-4 annex 2, the phase correlation
of a stereo tap, and the goniometer pairs. They are not kernels: they do not
change audio, they run on the control thread from a copy of the tap, and
they have no parameters, no latency and no reference vectors. The tests in
the files above are the checks; the tolerances are in "Tolerances".

LUFS is loudness, not sound pressure level. Nothing here measures a sound
level in a room.

## Input

A metered tap is a strip at a meter tap (`spec/dsp/base.md`, "Engine
meters"). The meters get every frame of the tap, the left and right sides
apart, in order, at the system rate. A mono tap is one channel. A tap of
a surround bus (more than two channels) is metered as its fold to stereo
(`spec/dsp/base.md`, "Fold to stereo"), in this version: the loudness,
true peak, correlation and goniometer read `Lo, Ro`, not the channels of
the format, and the loudness has no per-channel BS.1770 weights. A gap (a
full ring, see the architecture) drops frames; the meters then go on with
the next frames, and the engine reports the count of dropped frames.

## Loudness

### K-weighting

Each channel goes through two second-order sections in `f64`, direct form
I: a high shelf (the head) and then a high pass (the revised low-frequency
B curve). Both come from their analogue prototypes by the bilinear
transform with the centre frequency prewarped, at 48 kHz and at 96 kHz.
The 96 kHz coefficients are not the 48 kHz table.

```text
Shelf:     f0 = 1681.974450955533 Hz, G = 3.999843853973347 dB,
           Q = 0.7071752369554196
           K = tan(pi * f0 / fs), Vh = 10^(G / 20), Vb = Vh^0.4996667741545416
           a0 = 1 + K / Q + K^2
           b0 = (Vh + Vb * K / Q + K^2) / a0
           b1 = 2 * (K^2 - Vh) / a0
           b2 = (Vh - Vb * K / Q + K^2) / a0
           a1 = 2 * (K^2 - 1) / a0
           a2 = (1 - K / Q + K^2) / a0
High pass: f0 = 38.13547087602444 Hz, Q = 0.5003270373238773
           K = tan(pi * f0 / fs), a0 = 1 + K / Q + K^2
           g = a0(48000) / a0                  // 1 at 48 kHz
           b = [g, -2 g, g]
           a1 = 2 * (K^2 - 1) / a0
           a2 = (1 - K / Q + K^2) / a0
y[n] = b0 x[n] + b1 x[n-1] + b2 x[n-2] - a1 y[n-1] - a2 y[n-2]
```

The numerator `[1, -2, 1]` of the table gives the high pass a pass-band
gain of its `a0`: +0.0433 dB at 48 kHz, but +0.0217 dB at 96 kHz. The
factor `g` keeps the gain of the 48 kHz table at every rate, so a 96 kHz
meter reads programme as a 48 kHz meter does. (Before 14 November 2026 the
96 kHz meter used `b = [1, -2, 1]` and read 0.022 LU low.)

The prototype values are those that reproduce the 48 kHz table of
BS.1770-4 (as in the open-source libebur128). At 48 kHz they give the
table within 1e-8:

| Section | b0 | b1 | b2 | a1 | a2 |
| --- | --- | --- | --- | --- | --- |
| Shelf | 1.53512485958697 | -2.69169618940638 | 1.19839281085285 | -1.69065929318241 | 0.73248077421585 |
| High pass | 1.0 | -2.0 | 1.0 | -1.99004745483398 | 0.99007225036621 |

An output below 1e-20 in magnitude is stored as 0, so silence reads
`-inf`.

The gain of the filter, computed from the prototype at the warped
frequency and checked on a sine through the filter (within 0.002 dB):

| Frequency | 48 kHz (the table) | 96 kHz | Prototype, not warped |
| ---: | ---: | ---: | ---: |
| 100 Hz | -1.1335 dB | -1.1335 dB | -1.1335 dB |
| 1 kHz | +0.6977 dB | +0.7020 dB | +0.7035 dB |
| 10 kHz | +4.0419 dB | +4.0412 dB | +4.0409 dB |

The two rates differ by at most 0.0043 dB from 100 Hz to 10 kHz: the
warping of the shelf. Both columns include the +0.0433 dB of the table's
high pass.

### Blocks and windows

```text
B          = 0.100 * fs frames          // 4800 at 48 kHz, 9600 at 96 kHz
z[j]       = sum over the frames of block j and the channels of y^2, / B
lufs(z)    = -0.691 + 10 * log10(z)     // 0 gives -inf
M          = lufs(mean of the last 4 blocks)     // momentary, 400 ms
S          = lufs(mean of the last 30 blocks)    // short-term, 3 s
```

Each channel has the weight 1. Blocks before the meter started count as
silence, so M and S read low for their first 400 ms and 3 s. The values
move in steps of one block (10 per second); a meter frame shows the latest.

### Integrated loudness

A gating block is the 400 ms window that ends at a block: the blocks
overlap by 75%. A gating block counts once the meter has seen 4 blocks.

```text
l_g        = lufs(mean of the 4 blocks of gating block g)
absolute   : keep g with l_g > -70 LUFS
G_r        = lufs(mean of z over the kept blocks) - 10 LU
I          = lufs(mean of z over the kept blocks with l_g > G_r)
```

The meter keeps a histogram, not the blocks, so its memory is fixed over a
show of any length: 65 536 bins of 0.002 LU from -70 LUFS up, to
+61.072 LUFS, with a count per bin (`u32`), and the count and the energy
sum of every bin. A gating block counts at the centre of its bin:

```text
k          = floor((l_g + 70) / 0.002)            // the bin of l_g
c_k        = -70 + (k + 0.5) * 0.002              // its centre, LUFS
z_k        = 10^((c_k + 0.691) / 10)              // its energy
```

The gates and the mean then run block by block on the blocks at their
centres: a bin is kept when `c_k > G_r`, and the mean is
`sum(count_k * z_k) / sum(count_k)` over the kept bins. This is exactly
BS.1770-4 on an input whose every gating block moved by at most 0.001 LU
(half a bin). **Error bound:** where no gating block lies within 0.001 LU
of `G_r`, `I` is within 0.001 LU of block-by-block gating on the exact
blocks. A block within 0.001 LU of the gate can fall on the other side of
it, as the rounding of any implementation can; a whole bin can no longer
fall on the wrong side (the bins of the earlier 0.1 LU histogram took or
dropped every block of the bin from its mean, and a case with half the
blocks at -50.09 and half at -50.01 LUFS read -20.5 LUFS in place of
-37.3). The `lambda-dsp` tests compare the histogram with a plain list of
blocks on that case and on random level sequences.

A gating block at or above +61.072 LUFS is over range: `I` (and LRA, for
a short-term value) then reads `+inf` until the next reset, not a number.
Internal audio is floating point and can be that loud, about 58 dB over a
full-scale sine. `I` reads `-inf` until a block passes both gates.

### Loudness range

After EBU Tech 3342. A short-term value is S at the end of a block, once
the meter has seen 30 blocks (10 per second).

```text
absolute   : keep values s_k > -70 LUFS
G_r        = lufs(mean of the energies of the kept values) - 20 LU
kept       : values with s_k > G_r (by bin, as above)
LRA        = P95 - P10 of the kept values
P(p)       = the value at index round((n - 1) * p) of the sorted kept values
```

A second histogram of the same shape holds the short-term values; the gates
and the percentiles run on the values at their bin centres, so each
percentile is within 0.001 LU of the exact one and LRA within 0.002 LU,
with the same condition at `G_r` as above. LRA reads 0 until two values
pass the gates, and `+inf` once a value is over range.

### Running, stopped and reset

While a tap runs, its blocks reach the integrated loudness and the range.
Stopped, M, S, the true peak and the correlation run on; I and LRA hold.
After a start, a gating block (and a short-term value) counts once all of
its 100 ms blocks lie wholly after the start: the block in which the start
falls does not count, so audio from before a start never reaches I or
LRA. A stop takes effect at the next 100 ms block end: a gating block
counts if the meter runs when it ends.

Reset clears I, LRA, the held true-peak maximum and the true peak since
the last frame, and starts the gating windows empty, as a start does: a
gating block (and a short-term value) counts once all of its 100 ms blocks
lie wholly after the reset, so the first gating block after a reset holds
only audio after it. M and S are readings of the signal and show it on.
The K-weighting filters and the true-peak history keep their state, so a
signal that goes on through a reset has no edge. Reset does not change the
running state. A new metered tap runs.

The engine applies Start, Stop and Reset at a defined point of the tap's
frame stream (architecture section 5.2, "Metered taps"): from the first
DSP block that it latches after the request. Audio queued before that
point is measured as before the action.

## True peak

The interpolator is the 48-tap FIR of BS.1770-4 annex 2, in 4 phases of 12
taps. Phase p gives the point `(p + 0.5) / 4` of a sample after `x[n - 6]`:

```text
v_p[n] = sum(h_p[k] * x[n - k] for k = 0 .. 11)     // f32
```

| k | phase 0 | phase 1 | phase 2 | phase 3 |
| ---: | ---: | ---: | ---: | ---: |
| 0 | 0.0017089843750 | -0.0291748046875 | -0.0189208984375 | -0.0083007812500 |
| 1 | 0.0109863281250 | 0.0292968750000 | 0.0330810546875 | 0.0148925781250 |
| 2 | -0.0196533203125 | -0.0517578125000 | -0.0582275390625 | -0.0266113281250 |
| 3 | 0.0332031250000 | 0.0891113281250 | 0.1015625000000 | 0.0476074218750 |
| 4 | -0.0594482421875 | -0.1665039062500 | -0.2003173828125 | -0.1022949218750 |
| 5 | 0.1373291015625 | 0.4650878906250 | 0.7797851562500 | 0.9721679687500 |
| 6 | 0.9721679687500 | 0.7797851562500 | 0.4650878906250 | 0.1373291015625 |
| 7 | -0.1022949218750 | -0.2003173828125 | -0.1665039062500 | -0.0594482421875 |
| 8 | 0.0476074218750 | 0.1015625000000 | 0.0891113281250 | 0.0332031250000 |
| 9 | -0.0266113281250 | -0.0582275390625 | -0.0517578125000 | -0.0196533203125 |
| 10 | 0.0148925781250 | 0.0330810546875 | 0.0292968750000 | 0.0109863281250 |
| 11 | -0.0083007812500 | -0.0189208984375 | -0.0291748046875 | 0.0017089843750 |

Source: the table of ITU-R BS.1770-4 annex 2, written from memory of the
published recommendation; no copy of the document was at hand. The checks
that the table passes: it is one symmetric 48-tap filter (phase 3 is phase
0 reversed, phase 2 is phase 1 reversed), each value is a multiple of 2^-13,
and the DC gains are exactly 1.0015869140625 (phases 0 and 3, +0.014 dB)
and 0.9730224609375 (phases 1 and 2, -0.24 dB). An implementation that has
the published document MUST check the table against it.

- 48 kHz: all 4 phases (4× oversampling): points 1/8, 3/8, 5/8 and 7/8 of
  a sample after each sample.
- 96 kHz: phases 0 and 2 (2×): points 1/8 and 5/8 of a sample after each
  sample, so the gaps between the sample and the points are 1/8, 1/2 and
  3/8 of a 96 kHz sample. The largest gap is a quarter of a 48 kHz sample,
  as at 48 kHz: the oversampled grid is at least as fine in time as the
  4× grid at 48 kHz, which is what BS.1770-4 asks of a lower ratio at a
  higher rate.

The level of a channel is the largest of `abs(x[n])` and every
`abs(v_p[n])`. Each side has its own value. The meter reports, per meter
frame, the largest level since the last frame, and a held maximum since the
start or the last reset, both in dBTP (`20 * log10`, `-inf` for silence).
The points lag the input by 6 samples. The meter applies no headroom
attenuation: it works in floating point.

A reset starts from silence: the held maximum and the peak since the last
frame go to 0. The 12-sample history stays, so a signal that goes on
through the reset has no edge; a point counts again once both samples that
it lies between come after the reset (6 samples). A transient just before
the reset therefore leaves only the ringing of the filter's outer taps in
the points after it (below -12 dBTP for a 0.9 impulse on the last sample).
Audio that the engine measures as before a reset goes into the history
only.

## Correlation

For a stereo tap only; a mono tap has none.

```text
c       = -expm1(-1000 / (300 * fs))        // a 300 ms time constant
P_LR   += c * (L * R - P_LR)                 // f64, per frame
P_LL   += c * (L * L - P_LL)
P_RR   += c * (R * R - P_RR)
rho     = P_LR / sqrt(P_LL * P_RR), clamped to -1 .. +1
rho     = 0 when P_LL * P_RR < 1e-20         // silence
```

+1 is the same signal on both sides (mono), -1 is one side inverted, 0 is
two unrelated signals or silence.

## Goniometer

For the one metered tap that a client asks for. The engine keeps every
k-th frame of the tap, `k = max(1, floor(fs * 0.033 / 256))` (6 at 48 kHz,
12 at 96 kHz), in a ring of 256 pairs, and sends the ring in each meter
frame, oldest first. A pair is `(L, R)`; each value is a signed byte,
`round(127 * clamp(x, -1, 1))`. A mono tap sends `L = R`. A view draws
`(R - L, L + R)` rotated by 45°, the usual vector scope.

## Tolerances

The tests in the three files check, with generated signals:

| Check | Signal | Tolerance |
| --- | --- | --- |
| K-weighting table | 48 kHz coefficients | Within 1e-8 of the BS.1770-4 table |
| Level (EBU Tech 3341 cases 1 and 2) | 1 kHz stereo sine at -23 and -33 dBFS peak, 20 s, 48 and 96 kHz | M, S and I within 0.1 LU of the level |
| Mono | 1 kHz mono sine at -23 dBFS | 3.01 LU below the stereo reading, within 0.01 |
| Gates (Tech 3341 case 3, and a quiet middle) | -36, -23, -36 dBFS for 10, 60, 10 s; -23, -36, -23 dBFS for 20, 10, 20 s | I within 0.1 LU of -23 |
| Loudness range (Tech 3342 case 1) | 20 s at -20 dBFS, then 20 s at -30 dBFS | 10 ±1 LU |
| K-weighting away from 1 kHz | Sine at 100 Hz, 1 kHz and 10 kHz through the filter, both rates | The prototype's gain at the warped frequency (the table at 48 kHz) within 0.002 dB |
| Gating | Gating blocks: 49.5 % at -50.09, 49.5 % at -50.01, 1 % at -20.50 LUFS; 40 random level sequences | I within 0.001 LU of block-by-block gating; I and LRA equal to block-by-block gating on the bin centres within 1e-9, and within 0.001 (I) and 0.002 LU (LRA) of the exact blocks when no block is within 0.001 LU of a gate |
| Loud and over range | 20 s at +45 dBFS, then 20 s at +35 dBFS; then 1 s at +70 dBFS | LRA 10 ±0.1 LU; then I and LRA `+inf` |
| Reset and start | 10.05 s at -10 dBFS, reset, 450 ms at -40 dBFS; 2.05 s at -10 dBFS stopped, start, 1 s at -40 dBFS | I within 0.1 LU of -40 (before the fix: -11.25 after the reset) |
| True peak | Sine at fs/4, 45° of phase, both rates | 3.01 ±0.2 dB over the sample peak |
| True peak at 96 kHz | Sine of peak 0.5 at fs/4 and 45°, and at 20 kHz over 64 phases, after 200 samples | 0.045 ±0.005 dB over the peak; 20 kHz at worst 0.12 dB under, and 96 kHz no worse than 48 kHz |
| True-peak reset | 0.1 for 50 samples, a read, a 0.9 impulse 100 or 1 samples before a reset, then silence | Held maximum `-inf`; below -12 dBTP |
| Correlation | L = R; L = -R; two independent noise sources; silence | +1 and -1 within 1e-6; 0 within 0.1; 0 |
| Stop and reset | A level, then stop and a quieter level, then reset | I holds while stopped, M follows; reset gives `-inf` |

Measured on 14 November 2026: the -23 dBFS sine reads -22.993 LUFS (M, S
and I) at 48 kHz and -22.989 at 96 kHz (the shelf's 1 kHz gain differs by
0.0043 dB between the rates after the transform); -33 dBFS reads -32.993
and -32.989. The gate cases read -23.014 and -23.024 at 48 kHz, -23.010 and
-23.020 at 96 kHz. The range case reads 10.00 LU at both rates. The
adversarial gating case reads -37.2977 LUFS against -37.2987 block by
block. A sine of peak 0.5 at fs/4 and 45°, after its first 200 samples,
reads 0.045 dB over its true peak at both rates (3.055 dB over its sample
peak: phases 1 and 2, 1/8 of a sample from the crest, have a gain of about
+0.21 dB at fs/4); from the first sample, with the start edge, it reads
3.09 dB over the sample peak at 48 kHz. A 20 kHz sine reads at worst
0.108 dB under its peak at 48 kHz and 0.019 dB under at 96 kHz, over 64
phases. (An earlier text gave 2.84 dB for the fs/4 sine; that was the
geometry of the points alone, not a measurement.)
