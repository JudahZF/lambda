# Lambda DSP reference vectors

These files come from `tools/lambda-vectors` and the reference kernels in
`crates/lambda-dsp`. The contract is [the DSP specification](../dsp/README.md).
The files are per kernel, not per engine. Do not add the engine's block latency.
Reverb and delay are included for future implementations; neither is in the
current Qubit FX baseline.

## Generate and check

From the Lambda workspace, inside the pinned Nix shell:

```sh
nix develop -c cargo run -p lambda-vectors -- generate
nix develop -c cargo run -p lambda-vectors -- check
nix develop -c cargo test -p lambda-vectors
```

Both commands accept an optional directory after the command. The default is
this `spec/vectors` directory, resolved from the tool's manifest, not the current
working directory. `generate` replaces every CBOR file (one per kernel, the base operations, the
channel delay of the PC engine, the signal generator, the bus formats, the automixer and the
preamp model) and this
document. It
does not delete other files. `check` renders in memory, compares every byte,
and fails on missing, changed or unexpected `.cbor` files. It also checks this
document. It never writes. There are no timestamps, random seeds from the OS,
path names or unordered maps in the encoded data.

## CBOR format, version 1

Maps have unsigned integer keys, emitted in increasing order. All arrays and
maps have definite lengths. Numbers in parameter, meter and tolerance fields
are CBOR binary32 values. All audio planes use lossless packing:

1. Each sample is IEEE 754 binary32, in increasing frame order.
2. XOR each sample's 32 bits with the preceding sample's bits (initial previous
   bits = 0). This preserves every bit, including signed zero.
3. Split each XOR word into four little-endian bytes. Store all byte-0 values,
   then all byte-1 values, then all byte-2 values, then all byte-3 values. Each
   byte lane has exactly `samples` bytes. This is a lossless byte shuffle.
4. Compress these `4 * samples` bytes as one RFC 1950 zlib stream per plane,
   using pinned `miniz_oxide` 0.8.9, level 6. There is no sample quantization.

The compressed representation keeps long constant and coherent-sine warm-ups
and long sparse delay impulses small. A checker only needs CBOR and zlib; it
does not need the Rust compressor. Reject a plane unless its decoded byte
length is exactly `4 * samples`. Apply a decoded-size limit before decompression.
Do not interpret these byte strings as CBOR floating-point arrays.

### File map

| Key | Value |
| --- | --- |
| 0 | Format version, currently 1 |
| 1 | Kind code: 0 base (`base.cbor` and `channel_delay.cbor`); 1..27 the `FxKind` wire code; 256 the signal generator; 257 the bus formats (`panner.cbor`); 258 the automixer (`automix.cbor`); 259 the preamp model of a channel (`preamp_model.cbor`). 256 to 259 are not FX kinds |
| 2 | Human-readable kind name |
| 3 | DSP spec path relative to the Lambda workspace |
| 4 | Array of case maps |
| 5 | Shared audio table: array of `{0: sample_count, 1: zlib_xor_shuffled_bytes}` maps |

A case is identified by `(name, rate_hz, input_width)`, not name alone.

### Case map

| Key | Value |
| --- | --- |
| 0 | Named case |
| 1 | Sample rate: 48000 or 96000 |
| 2 | Input plane count |
| 3 | Output plane count |
| 4 | Frame count, including startup and any measurement warm-up |
| 5 | Complete initial parameters: array of `{0: ID, 1: key, 2: value}` maps |
| 6 | Frame-indexed commands: array of `{0: frame, 1: ID, 2: value}` maps |
| 7 | Input plane references, each `{0: sample_count, 1: empty_bytes, 2: audio_table_index}` |
| 8 | Expected output plane references, in the same encoding |
| 9 | Checks and tolerances, described below |
| 10 | Stimulus description; the stored input samples are authoritative |
| 11 | Fixed stimulus seed, if used; this optional key can be absent |
| 12 | Processing block lengths in frames, in order |
| 13 | Expected maximum gain reduction in dB for each block; empty for base |
| 14 | Base peak meter readouts `[left,right]`; empty for FX |
| 15 | Initialization and scope notes |
| 16 | Fixed algorithmic latency in frames; do not remove it from the comparison |
| 17 | Initial destination planes for adding operations; otherwise empty |
| 18 | Operation code, described below |
| 19 | First frame with stored expected audio; normally zero |

Audio table indices are zero-based. Table records contain packed data and no
reference key. Case records reference the table and have an empty byte string;
their sample count must equal the table record's count. Identical audio is
stored once per file, in first-use order (case input, output, destination).
There are no recursive references. The 20 Hz high-Q bell retains all 9 s of
input but stores only the last 1 s of expected output. Its first 8 s are the
specified signal warm-up, not a pass/fail transient segment. All other cases
store the full output, including startup. Always process all input frames;
key 19 specifies an output comparison offset, not an input skip.

All initial FX and Base parameter values are listed, including defaults.
Configure them, then reset before frame 0. A live event applies immediately
before its indexed frame, without reset. Preserve event order when several
writes have the same frame. Blocks are cut at event positions. Frame numbers
are zero-based. A ramp's first affected frame uses its first step.

### Operation codes

| Code | Operation and direct control IDs |
| --- | --- |
| 0 | FX; parameter IDs are the kind's descriptors |
| 1 | Base in-place strip; IDs are `Base::PARAMS`; meter is post-fader, pre-pan |
| 2 | Shared gain; 1 = gain dB; creation is settled at the listed gain |
| 3 | Polarity; 1 = inverted side, 0 left/mono or 1 right; all other sides normal |
| 4 | Alignment; 1 = whole-sample delay; reset clears history and settles the tap |
| 5 | Shared mute; 1 = muted toggle, 0 or 1 |
| 6 | Pan/balance; 1 = direct position -1..+1; mono expands to stereo |
| 7 | Send; 1 = gain dB, 2 = direct position; adds to key 17's destination |
| 8 | Ordered sum; 1 = linear gain; input planes are ordered sources, not sides |
| 9 | Sample peak meter; no parameters; audio output is unchanged |
| 10 | Bus delay; 1 = whole-sample delay; as code 4 with a 680 ms ring (32 640 frames at 48 kHz, 65 280 at 96 kHz) |
| 11 | Stereo mode and width of a stereo channel; 1 = mode code 0..5 (L/R, R/L, mono, L/L, R/R, M/S), 2 = width 0..1; stereo input only |
| 12 | Signal generator; IDs are `Generator::PARAMS` (1 kind, 2 frequency Hz, 3 level dBFS, 4 on); no input planes (input width 0), one output plane |
| 13 | Channel delay of the PC engine; 1 = whole-sample delay; as code 4 with a 340 ms ring (16 320 frames at 48 kHz, 32 640 at 96 kHz). In `channel_delay.cbor`. Code 4 is the 10 ms ring of the Qubit role |
| 14 | Panner gains of a bus format; 1 = format code (the channel count), 2 = azimuth °, 3 = elevation °, 4 = divergence 0..1, 5 = centre share 0..1, 6 = LCR pan −1..+1. One input frame of 1.0; one output plane per channel holding its gain. In `panner.cbor` |
| 15 | Fold to stereo; 1 = format code. Input planes are the bus channels in order; output planes are Lo and Ro. In `panner.cbor` |
| 16 | Automix group; 1 = member count N, 2 = mode (0 gain sharing, 1 NOM), 3 = NOM threshold dB, 4 = NOM step dB, 10 + i = sides of member i (1 or 2), 30 + i = weight of member i in dB, 50 + i = 1 if member i takes part, 70 + i = 1 if member i is a chair. Input and output planes are the sides of every member in member order. Each member starts with its weight and participation settled and its gate closed; events set IDs 30 + i, 50 + i and 70 + i. In `automix.cbor` (`spec/dsp/automix.md`) |
| 17 | Preamp model of a channel; IDs are `preamp_model::PARAMS` (`spec/dsp/preamp_model.md`). Make a new stage, set every listed parameter in table order, then reset. Blocks repeat 1, 31, 480, 512 frames, cut at events. In `preamp_model.cbor` |

The generator cases start from a new generator (off, sine, 1 kHz, -20 dBFS,
noise at its seed `0x6C616D62`, key 11). Set every listed parameter in table
order before frame 0, with no reset: the level and on ramps start at frame 0.
A block in which the generator is silent writes zeros.

Shared controls advance once per frame, not once per side. Ordinary stereo
stimuli use a different signed right input. Noise is independent, generated
left then right per frame with the fixed LCG seed. For the meter-only case,
accumulate all input, read twice, reset, and read once more; key 14 contains
these three readouts. For other base meter cases, read/reset after every block.

### Check encoding

Each check is `[code, [fields]]`; a fieldless check is `[code, []]`.
Unknown codes are an error, not an instruction to skip a check. Let `r` be
reference output, `a` actual output and `e=a-r`. Evaluate all listed checks.

| Code | Fields, in order | Comparison |
| --- | --- | --- |
| 0 | absolute, relative | Every sample: `abs(e) <= absolute + relative*abs(r)` |
| 1 | absolute, relative | Each output plane: `RMS(e) <= absolute + relative*RMS(r)` |
| 2 | limit | Each nonzero output plane: `sqrt(sum(e²)/sum(r²)) <= limit`; a zero plane must stay exactly zero |
| 3 | frequency Hz, first frame, frame count, tolerance dB | In this range, compare actual and reference response in dB using the stored input; see below |
| 4 | first frame, frame count, target reduction dB, tolerance dB | For nonzero constant input, inferred applied reduction `-20*log10(abs(output/input))` agrees with the named target over this range |
| 5 | first frame, crossing reduction dB, rising, expected frames, fraction tolerance | First sample crossing the named applied reduction after the transition; one-based elapsed count must be within `max(1, fraction*expected)` of expected |
| 6 | channel, frame | Largest absolute output sample has exactly this frame index; no alignment search |
| 7 | channel | Every output sample on this channel is exactly zero |
| 8 | exclusive limit | Every output is finite and its absolute magnitude is below this limit |
| 9 | tolerance dB | Each block's maximum reduction agrees with key 13 |
| 10 | absolute | Each peak readout agrees with key 14; read-after-clear and mono right are exactly zero |
| 11 | none | Output bits match, including signs of zero |
| 12 | scale | Every sample: `abs(e) <= scale*max(1,abs(r))` |
| 13 | absolute | Samples whose reference is zero: `abs(actual) <= absolute`; this also checks silent prefixes and off-grid delay samples |

All outputs must be finite, even if a case is diagnostic only. Do not shift,
resample, clip or normalize either stream before comparison. Do not discard
startup samples for general residual comparisons. Exact timing, endpoint zeros,
polarity, and reset zeros in the base spec remain exact requirements in addition
to numeric residual bounds.

For code 3's EQ and de-esser sines, calculate the input/output RMS power ratio
over the named range for both implementations. Compare those dB ratios. This
retains the specified de-esser ripple. EQ uses 1 s measurement windows after
1 s warm-up, or 8 s for the 20 Hz, +18 dB, Q=10 bell. Also check the ideal RBJ or
Butterworth value in the linked spec; a reference trace is not a substitute
for the written equations. For saturation spectra, use complex projection
`A(f)=2/N*abs(sum(y[k]*exp(-i*2*pi*f*k/Fs)))` after 4096 frames, with a coherent
0.1 s window and no window function. Compare actual/reference amplitudes in
dB. Harmonics below -80 dBc in the reference are not subject to the 0.5 dB
harmonic-amplitude check. Compute THD from the stored reference and actual
windows using the linked specification.

Saturation code 0 and 1 absolute allowances include its 24-bit input-referred
step (`q_gain`) at the largest gain in the case. No allowance hides a different
latency. Dynamics code 5 uses signed constant inputs, not sine peak estimates;
the decoupled detector's release includes the specified following attack stage.

## Coverage and limits

Every FX kind and the base primitives have named points at both rates and both
widths; the generator, a mono source, has its cases at both rates, and the automixer its groups of one
to three members. The small stimulus set includes impulses, continuous sine sweeps,
constant level steps, and short fixed-seed noise bursts. Extra cases cover
settled EQ response, ordered EQ bands, static dynamics and detector time steps,
de-esser waveform steps, saturation latency and spectra, all reverb modes,
and long and fractional delay taps and ping-pong routing.

EQ parameter-change morph/sweep pass/fail vectors are **not generated**. The
Qubit bank-update schedule and checkpoint warm-up have not been agreed. Short
EqBand and HP/LP zero-state impulse/sweep/noise traces are diagnostic only;
they carry no sample residual check. Settled response cases carry the allowed
response tolerance. Eq4/Eq8 numbered-series and flat cases use the explicit
sample tolerances in the spec. There is no invented FPGA ordered-sum precision
budget; the `2^24` cases document CPU rounding and are diagnostic for FPGA.

This is a compact reference set, not an exhaustive parameter grid or a copy of
every kernel unit test. The 20 s sustained-noise reverb stability and 10 s RT60
runs, long-release dynamics runs, private-state detector and coefficient tests,
and the full EQ Cartesian response grid remain in the DSP conformance specs
and kernel tests. The reverb files contain short tails, not an RT60 assertion.

Byte stability is checked with the pinned Rust toolchain and compressor. Stimuli
use portable `libm` for sine generation. The reference kernels still use native
transcendental functions; bit identity across different OS math libraries is
not promised. CI must use the same pinned Linux reference environment when
checking these golden bytes. Cross-implementation audio checks use the recorded
tolerances, not golden CBOR byte identity.
