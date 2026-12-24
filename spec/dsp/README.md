# Lambda DSP specification

Status: **draft**, 3 October 2026.

A DSP spec is the contract for one kernel. The PC kernels in `crates/lambda-dsp` are the reference implementation. A second implementation (FPGA, fixed point) follows the same spec.

`tools/lambda-vectors` renders reference vectors from the PC kernels. A second implementation runs the same inputs and compares the outputs against the tolerances in each spec. Vectors are per kernel, not per engine, so engine latency does not change them.

The Lambda Mixer role on Qubit was a second implementation. It stopped at round 3 on 5 November 2026. Its simulation used `base`, `eq_band`, `hp_lp`, `eq4`, `eq8`, `compressor`, `gate`, `expander`, `deesser` and `tone_saturation`; its dynamics, de-esser and saturation engines are removed, and its base strip and EQ remain. No second implementation has run the other files, which today only detect changes of the PC kernels. The operator sees each kind by its `FxKind::name`; the documents name kinds by their wire names.

The key words MUST, MUST NOT, SHOULD, SHOULD NOT and MAY are used as in RFC 2119 and RFC 8174.

## Documents

| File | Kernels | FX kinds (wire code) |
| --- | --- | --- |
| [base.md](base.md) | Base strip: trim, polarity, alignment delay, ramped mute, fader, pan or balance | none |
| [eq.md](eq.md) | EQ band, HP/LP section, 4-band, 8-band and 12-band EQ (12-band PC only) | `EqBand` (1), `HpLp` (2), `Eq4` (3), `Eq8` (4), `Eq12` (28) |
| [dynamics.md](dynamics.md) | Compressor, gate, expander | `Compressor` (5), `Gate` (6), `Expander` (7) |
| [deesser.md](deesser.md) | Wideband de-esser | `DeEsser` (8) |
| [saturation.md](saturation.md) | Valve Preamp: tone + 2× oversampled saturation, with an optional second stage | `ToneSaturation` (9) |
| [reverb.md](reverb.md) | Reverb (PC only) | `Reverb` (10) |
| [delay.md](delay.md) | Delay (PC only) | `Delay` (11) |
| none | A hosted VST3 plug-in (PC only); no kernel here | `Plugin` (12) |
| [graphic_eq.md](graphic_eq.md) | 31-band graphic EQ (PC only) | `GraphicEq` (13) |
| [console_eq.md](console_eq.md) | Inductor 73: a British console-style EQ with transformer drive (PC only) | `ConsoleEq` (14) |
| [multiband.md](multiband.md) | Dynamic EQ and multiband compressor (PC only) | `DynamicEq` (15), `Multiband` (16) |
| [character.md](character.md) | Character compressor with circuit models (PC only) | `CharacterCompressor` (17) |
| [dynamics.md](dynamics.md) | Source Expander: a dual-threshold expander (PC only) | `DualExpander` (18) |
| [enhancer.md](enhancer.md) | Transient shaper and Sub Synth, the bass enhancer (PC only) | `TransientShaper` (19), `BassEnhancer` (26) |
| [gated_reverb.md](gated_reverb.md) | Gated reverb (PC only) | `GatedReverb` (20) |
| [modulation.md](modulation.md) | Chorus, flanger, phaser (PC only) | `Chorus` (21), `Flanger` (22), `Phaser` (23) |
| [pitch.md](pitch.md) | Pitch shifter and doubler (PC only) | `PitchShift` (24) |
| [rotary.md](rotary.md) | Rotary 122: a rotary speaker (PC only) | `Rotary` (25) |
| [limiter.md](limiter.md) | Look-ahead peak limiter (PC only) | `Limiter` (27) |
| [vocal_tuner.md](vocal_tuner.md) | Vocal Tuner: live pitch correction to a key and scale, with the shared pitch detector, scales and shifter (PC only) | `VocalTuner` (29) |
| [harmoniser.md](harmoniser.md) | Harmoniser: four scale-aware or fixed harmony voices (PC only) | `Harmoniser` (30) |
| [amp_cab.md](amp_cab.md) | Amp + Cab: a 2× oversampled guitar and bass amp with cabinets (PC only) | `AmpCab` (31) |
| [meters.md](meters.md) | Loudness (BS.1770-4, EBU R 128, Tech 3342), true peak (annex 2) and correlation meters of metered taps; not kernels, control thread (PC only) | none |
| [generator.md](generator.md) | Signal generator (sine, white and pink noise) and talkback, sources of buses | none |
| [automix.md](automix.md) | Gain-sharing automatic microphone mixer of a group of channels, a stage of the channel strip (PC only) | none |
| [preamp_model.md](preamp_model.md) | Preamp model (PC only) | none: a channel stage |

## Document format

Each document has these sections, in this order. A document that covers several kernels repeats the sections for each kernel, or states once what they share.

1. **Purpose.** What the kernel does, in one paragraph.
2. **Parameters.** One table with the columns: ID, key, name, unit, min, max, default, taper, kind (continuous, toggle, or choice with its labels), smoothing. It MUST match the parameter list of the kind in `lambda-catalogue` (`FxKind::params`), which the kernel type in `lambda-dsp` uses. Say how each parameter is smoothed (ramp time and domain) or that it is not. The units are dB, Hz, ms, ratio, %, semitones, cents, BPM, degrees and none. A kind with parts (bands, voices, stages, a key filter) names the group of each part below the table: a name and an index from 1, unique within the kind; band `n` is group `Band n`, index `n`. A parameter that moves in steps states its step; a parameter without a step takes any value in its range.
3. **Signal flow.** The order of operations from input to output, as a list or a diagram. Name the detector path and the gain path of dynamics kernels.
4. **Equations.** The filter designs, static curves, ballistics and gain laws, with enough detail to implement them again: coefficient formulas, the domain of each value (linear or dB), and where state is flushed.
5. **Meters.** Only for a kind with meter values beyond the gain reduction. One table with the columns: ID, key, name, unit, read, group. It MUST match the meter list of the kind in `lambda-catalogue` (`FxKind::meters`), which the kernel type in `lambda-dsp` uses. Then what each value measures, in the terms of the equations.
6. **Latency.** The latency in frames at 48 kHz and 96 kHz. It MUST be fixed for the kind and rate and MUST NOT depend on parameter values. `Plugin` has no kernel and no spec: an engine hosts it in a rack (`docs/architecture.md` section 5.1) and declares the rack's latency itself, one block plus the sum of the plug-ins' latency reserves. That latency is fixed while a show runs; a plug-in that reports more than its reserve falls back to dry audio.
7. **Stereo behaviour.** For a stereo instance: independent channels or linked, and how they are linked (for example, the detector uses the larger of the two channel levels).
8. **Reset and warm-up.** The state after `reset` and after creation, and how many frames the kernel needs before its output meets the tolerances.
9. **Vector tolerances.** The checks that compare an implementation with the vectors: stimuli, parameter points, measured values (magnitude response at named frequencies, static curve points, time constants, residual error) and the tolerance of each.

## Conventions

These follow `docs/architecture.md` section 3.

- Audio samples are `f32`, nominal full scale ±1.0. Coefficients are computed in `f64` and stored as `f32` unless the kernel spec says otherwise.
- Gains are in dB. `-inf` dB (`f32::NEG_INFINITY`) is off. Kernels convert to linear gain.
- Times are in milliseconds. Frequencies are in hertz.
- System rates are 48 000 and 96 000 Hz. A block has 1 to 1024 (`MAX_BLOCK_FRAMES`) frames. A kernel's output MUST NOT depend on how the input is split into blocks.
- Buffers are planar: one slice per channel. An instance is mono or stereo; its input width equals its output width.
- Kernels keep their state free of subnormal numbers. `flush_subnormal` sets values below 1e-20 in magnitude to zero.
- Parameter IDs and keys are stable. A new parameter gets a new ID; a removed ID is never reused. Keys are `snake_case` and end in the unit where there is one (`freq_hz`, `threshold_db`, `attack_ms`).
- Gain reduction for meters is a positive number of dB: the largest reduction in the last block.
- Meter values (`Kernel::METERS`, `FxKind::meters`) describe what a kernel does, for views. Each has an ID and a key, stable as parameter IDs and keys are, a unit from the parameter units, and a read mode. After each block the kernel gives one value per entry (`Kernel::meters`). The engine combines the blocks between two reads: `max` keeps the largest value, `last` keeps the value of the last block. A meter value MUST NOT change the audio: a kernel computes it from state that the audio path already has, at most one comparison or copy per frame. A kind has at most `MAX_METERS` (4) values. A kind with none has no Meters section.
- Unless the spec says otherwise, a continuous parameter change ramps linearly over 20 ms (`PARAM_RAMP_MS`), as below.

### Exact ramp rule

All ramps use the shared `Smoother`. A ramp has `N = round(0.020 Fs)` frames:
960 at 48 kHz, 1920 at 96 kHz. There is no exponential time constant.

On every accepted `set_param`, including a repeated target, the affected
smoother stores the target `t`, sets `remaining = N`, and sets
`step = (t − current) / N`. These operations use binary32 arithmetic.
Before each frame:

1. If `remaining > 1`, decrement it and set `current = current + step`.
2. If `remaining == 1`, set `current = t` exactly and set `remaining = 0`.
3. If it is zero, keep `current` unchanged.

So the first frame after a change uses the first step, and a new target
during a ramp restarts a full N-frame ramp from the current value. Smoothers
advance once per frame, not once per channel or block. Creation and `reset`
have settled smoothers at their targets.

## External key

A dynamics kind may take an external key: its
detector reads key channels that the engine gives (read only, 1 or 2
channels) in place of its own input, and its gain acts on its own input.
`FxKind::takes_key` names the kinds: Compressor, Gate, Expander, DeEsser,
DynamicEq, Multiband, DualExpander and CharacterCompressor. The kernel spec of each
says what its key filter does with the key; [dynamics.md](dynamics.md), "External key", has the common
rules. A kernel that takes no key has no keyed call, and the keyed call
without key channels is bit-identical to `process`.

## Real-time rules

Kernels follow `docs/architecture.md` section 4. A kernel allocates only when it is created. Processing, parameter changes and reset do not allocate, lock, do I/O, block or panic on valid input.
