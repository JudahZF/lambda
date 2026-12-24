# Lambda: architecture

This document is the design contract for the Lambda workspace. Keep it true:
when the code changes a rule here, change the rule in the same commit.

Other documents:

- [remote-control.md](remote-control.md): the TLS WebSocket server and
  client, pairing, certificate pins, reconnects and DNS-SD.
- [osc.md](osc.md): OSC addresses and their execution.
- [preamp-drivers.md](preamp-drivers.md): the guide for a preamp driver
  author and the contract of a driver; [`spec/preamp-driver.cddl`](../spec/preamp-driver.cddl)
  is the schema of its messages and manifest.
- [`spec/protocol.cddl`](../spec/protocol.cddl): the control messages and the
  show document.
- [`spec/dsp/`](../spec/dsp/README.md): one spec for each DSP kernel.
- [`spec/vectors/`](../spec/vectors/README.md): the DSP reference vectors.

## 1. Crates

| Crate | Internal and product dependencies | Purpose |
| --- | --- | --- |
| `lambda-catalogue` | nothing in the workspace | MIT-licensed FX catalogue: FX kinds, parameter descriptors, sample rate and format types. No I/O. |
| `lambda-dsp` | `lambda-catalogue` | Kernels for the base strip operations and every FX kind. No threads, no I/O, no allocation after `prepare`. |
| `lambda-model` | `lambda-catalogue` | The versioned show model: stable IDs, channels, buses, inserts, FX instances, patch, cue bus, scenes, recall safes, MIDI and OSC maps, templates, AES67 streams, surface layers. Presets and the factory preset table. Validation, edits and migrations. No I/O. |
| `lambda-protocol` | `lambda-model` | Control messages, their CBOR encoding, capabilities, admission results, revisions. No transport. The CDDL schema is `spec/protocol.cddl`. |
| `lambda-engine` | `lambda-dsp`, `lambda-model`, `lambda-protocol` | The CPU engine: control side, plan compiler, cost model and admission, DSP worker pool (`exec`), plug-in racks (`rack`, the engine side only), scenes, show store and preset store, offline runner. Block in, block out. No OS audio, no sockets, no async runtime, no worker processes. |
| `lambda-client` | `lambda-model`, `lambda-protocol` | The remote engine link, with no audio: the TLS WebSocket + CBOR transport (`RemoteLink`), reconnect after link loss (`Connection`), pairing, DNS-SD browsing (`discover`, `Browser`), and token and pin storage behind `CredentialStore` (`FileStore` on the desktop). Its `wire` module is the wire format that the server shares. It must not depend on `lambda-host` or `lambda-engine`, and must build for `aarch64-linux-android` (section 2). |
| `lambda-host` | `lambda-engine`, `lambda-model`, `lambda-protocol`, `lambda-dsp`, `lambda-client` (`wire`, and a backup's link to its main), `lambda-preamp-driver`, `quanta-audio-io`, `quanta-aes67`, Tunnel, Superposition (Unix: `sp-rack-lane`, `sp-shared-memory`, `sp-shared-memory-os`, `sp-supervisor`, `sp-protocol`, `sp-window-stream`; Linux also: `sp-wine`, `sp-ivshmem`, `sp-vm-agent`) | The `Host` (section 8): clock selection, engine sessions, audio backends, Tunnel device, MIDI, OSC, WebSocket server, pairing, the DNS-SD advertisement, data directory, the redundancy role, the plug-in supervisor (section 8.9), the preamp backends and the preamp driver supervisor (section 8.10). The async runtimes live here and in `lambda-client` only. |
| `lambda-preamp-driver` | nothing in the workspace | The preamp driver protocol (section 8.10): the messages and their CBOR, the framing, the manifest, the `Driver` trait and `run` for driver authors, and a test harness that plays the host. The schema is `spec/preamp-driver.cddl`; the guide is `docs/preamp-drivers.md`. |
| `ah-dt-preamp` | nothing in the workspace | Codecs for Allen & Heath DT expander preamps (gain, pad, +48 V), recovered from stock firmware and never tested on a real unit: direct A&H ConMon messages, and the Port B Plus Dante card path of a dLive or Avantis with a sans-IO driver. |
| `web/` | React 19, Tailwind v4, shadcn/ui, `@ui-sdk/react`, `@ui-sdk/core` | Operator web UI: dark-room console SPA built with Vite, served by `lambda-engine serve --web` and embedded in the desktop shell. Talks to an engine over the deterministic CBOR WebSocket protocol and Tauri IPC. |
| `apps/lambda` | `tauri` 3, `tauri-runtime-cef`, `lambda-client`, `lambda-host`, `lambda-model`, `lambda-protocol`, `tunnel-types`, `tunnel-device` | Desktop app (`lambda`): Tauri 3 + Chromium (CEF) shell hosting the local engine, server, and `web/dist`, plus remote engines through `lambda-client` (section 9). |
| `apps/lambda-engine` | `lambda-host`, `lambda-engine`, `lambda-model`, `lambda-protocol`, `quanta-audio-io`, `tunnel-types` | Headless engine (package `lambda-engine-bin`, binary `lambda-engine`) (section 9). Serves `web/dist` on the control port via `serve --web`. |
| `tools/lambda-vectors` | `lambda-dsp` | Renders and checks the DSP reference vectors in `spec/vectors/`. |
| `tools/preamp-driver-example` | `lambda-preamp-driver`; its tests also `lambda-host`, `lambda-engine`, `lambda-model`, `lambda-protocol`, `lambda-client`, `quanta-audio-io` | An example preamp driver with one simulated box in the shape of an Allen & Heath DT, and the tests that run it as a package under the host (section 8.10). |
| `tools/ah-dt-driver` | `lambda-preamp-driver`, `ah-dt-preamp` | The preamp driver for Allen & Heath DT expanders (DT168, DT164-W) over the `ah-dt-preamp` codecs, to a real DT or a simulated one (section 8.10). `ah-dt-driver dante` lists the Dante devices and their subscriptions for a person. |

External: `quanta-audio-io` (AUHAL on macOS, the JACK API on Linux),
`quanta-aes67` (AES67 I/O), Tunnel (`tunnel-*`) and, on Unix,
Superposition's plug-in crates (section 8.9). All are pinned git revisions
on public remotes, and each revision is on the `main` of its repository
(`tools/check.sh` checks Cargo.lock). A revision on another branch, or on a
history that is rewritten later, disappears. So a change to one of these
repositories is merged to its `main` before Lambda pins it. Superposition is
pinned at `711c4a5`. The flake's Superposition input, which builds the
plug-in helpers, must be at the same revision.

## 2. Build

Build inside the Nix dev shell. It pins Rust 1.95 and provides JACK, `jackd`,
ALSA, pkg-config and the GUI libraries. On Linux it sets `RUSTFLAGS` to select
the shell's libc for linking ALSA, so no manual linker workaround is needed:

```sh
nix develop -c cargo test --workspace
nix develop -c cargo clippy --workspace --all-targets
nix develop -c cargo fmt --all --check
```

Tests that need `jackd`, the ALSA sequencer or multicast are `#[ignore]`.
Run them with `-- --include-ignored`. The README lists them.

`lambda-client` must build for Android. On x86_64 Linux, the `android` dev
shell adds the `aarch64-linux-android` Rust target and the NDK clang (API
level 26) as C compiler and linker. The NDK is unfree, and the shell accepts
the Android SDK licence for it:

```sh
nix develop .#android -c cargo check -p lambda-client --target aarch64-linux-android
```

`nix flake check` builds the Linux tarball and runs the appliance VM test
(section 9). The Nix build fetches the git dependencies at their
`Cargo.lock` revisions from their public remotes.

The workspace forbids `unsafe` code. A crate that needs FFI (only
`quanta-audio-io`) allows it in one module, and each `unsafe` block states
why it is sound. Clippy runs with `all` and `pedantic` at warning level, and
the workspace keeps zero warnings.

## 3. Units and numbers

- Audio samples are `f32`, nominal full scale ±1.0. Coefficients are computed
  in `f64` and stored as `f32` unless a kernel's spec says otherwise.
- Gains in the model and in parameters are in dB. `f32::NEG_INFINITY` dB is
  off. Kernels convert to linear gain.
- Times in parameters are in milliseconds; frequencies in hertz.
- System rates are 48 000 and 96 000 Hz. A block has 1 to `MAX_BLOCK_FRAMES`
  (1024) frames.
- Buffers are planar (one slice per channel). A channel or an FX instance
  is mono or stereo. A bus has a format: mono, stereo, LCR, 5.1, 7.1, 5.1.4
  or 7.1.4, 1 to 12 channels in a fixed order (`spec/dsp/base.md`, "Bus
  formats"). An FX instance has the width of the strip it is inserted on
  (stereo on a surround bus, which runs it per channel group): input width
  equals output width.
- Kernels keep their state free of subnormal numbers.

## 4. Real-time rules

These apply to the I/O callback, every DSP worker and every kernel `process`
call. They match Tunnel `docs/architecture.md` section 10.

1. No allocation and no free. Every buffer exists before the first block.
2. No lock that another thread can hold, no file or log I/O, no blocking
   system call. The only waits are for the next block and for the tasks of
   the earlier layers.
   A plug-in rack never waits for its workers: it reads and publishes
   memory, and wakes them with a non-blocking call (section 5.1).
3. Hand-offs between threads are wait-free single-producer single-consumer
   rings (`rtrb`) or atomics.
4. Objects that leave the real-time side (old plans, old buffers) go back to
   the control thread through a ring and are freed there.
5. Tests run the real-time side under an allocation-checking allocator.

## 5. DSP execution

- The engine adds one block of latency. The I/O callback copies input block
  N in and output block N−1 out, then wakes the lead worker.
- Latency is constant. The compiler delays each path so that every bus
  receives its sources aligned, and every output plays at the latency of
  its alignment group: one block plus the longest compensated path to an
  output of the group ("Alignment groups" below). The declared latency is
  the largest group latency. FX
  latency is compensated; a bypassed insert keeps its latency. Both the FX
  and delayed dry path run on every block; bypass crossfades to the dry
  output over 10 ms (`spec/dsp/base.md`, "Insert bypass") without freezing
  or resetting either history. An operator's
  alignment delay (a channel, before the inserts: 0 to 340 ms on the PC
  engine) or bus delay (0 to 680 ms, after the bus inserts) is a
  deliberate offset: it is not
  compensated, it is not part of the declared latency, and changing it does
  not recompile; it crossfades its taps over 5 ms. A bus also has trim and
  polarity on its summed sources, before its inserts. Every bus keeps the
  memory of a full 680 ms delay per side from the plan's start: 130 564
  bytes per side at 48 kHz and 261 124 at 96 kHz. Every channel keeps the
  memory of a full 340 ms alignment per side from the plan's start: 65 284
  bytes per side at 48 kHz and 130 564 at 96 kHz. The plan build allocates
  both on the control thread. The compensation delays are separate: chains
  of 10 ms stages (`COMPENSATION_STAGE_MS`), whatever the channel range.
  Admission prices a bus's trim, polarity and delay as one `Op::BusInput`
  per bus, and a channel's alignment is part of its `Op::Strip`. Every
  stage of a compensation delay runs on every block, except the delay of a
  settled bus source, which reads the history of its tap ("Settled sends"
  below). The op that holds a
  delay (a bus source, an output, a key, a rack's dry and wet delays, a
  cue delay) covers its first stage; each further stage costs one
  `Op::BusInput` per delay channel (`Op::Wide` past two). That op measures
  one delay line per channel with trim and polarity, so it bounds a stage,
  and the calibration format does not change. So a long fixed latency or
  a long compensation path is in admission and the load report.
- **Settled sends** (22 December 2026, `plan/mix.rs`). A strip keeps its
  taps, with their mute gains, for as many blocks as the longest
  compensation delay of its sends. A send of a mono or stereo strip into a
  mono or stereo bus reads the delayed samples there, and its own delay
  rests even during a single-stage delay crossfade. A chain of stages
  uses its private delay during a crossfade and until all stages settle
  and matching samples refill the delay's full capacity. Its own delay
  also runs while it holds other samples than the tap: a new send that
  rises, a new route, a new pre-fader point.
  While no source of a bus moves, the bus keeps its sources as a list and
  adds them up to 8 in a pass, in source order, so every sum has the bits
  of one pass per source. A set of any value of a source, and a plan
  change, drop the list for that block. Off sends are not in it. The
  prices do not count on this: a source keeps the price of its own delay
  with every ramp in motion.
- **Bus formats** (14 November 2026, the faults and console features plan,
  E1; the arithmetic is `spec/dsp/base.md`, "Bus formats"). A surround bus
  (LCR and up) has taps of N channels and no pan stage; its output is the
  post-fader tap, on N consecutive outputs. Trim, the strip fade, mute and
  fader are linked over the channels; polarity is one switch; the delay
  runs per channel. A send into it reads the tap before pan and runs a
  `SurroundPan` (lambda-dsp): the send's own position, or, for a
  post-fader send from a channel with follow pan, a copy of the channel's
  pan and position that takes the channel's parameter records, so it ramps
  as the channel does. The LFE channel gets only the send's LFE level. A
  surround bus sends channel for channel to a bus of its format, and its
  fold to stereo (BS.775, LFE dropped) to a stereo or mono bus, to the cue
  bus (PFL, AFL and the idle source), to a side-chain key and to the
  analyser and meter slots; validation refuses any other pair
  (`ModelError::SendFormat`). A native FX runs one kernel per channel group
  (each left and right pair stereo, C and LFE mono) with one wet share; a
  kind that takes a key keys every group from the fold of its input (or
  its external key), so the groups act as one processor. Dynamics kinds
  without a key input run their groups unlinked. A plug-in on a surround
  bus is a placeholder (decision 8). Meters carry one peak per channel.
  The engine states the formats it runs (`Capabilities::bus_formats`, key
  41; absent means mono and stereo); admission refuses a show with another
  format (`Limit::BusFormat`, never a silent fold). Admission prices a
  surround stage as `Op::Wide`: channels times the per-channel cost, the
  larger of the measured mono op and half the measured stereo op; a
  source into a surround bus counts source channels times bus channels, a
  fold one source per bus channel, an FX one measured kernel per group.
  The bus formats need no new calibration op. The source price holds while
  positions move: a position panner computes its gains once per 16-frame
  segment and ramps them linearly between (`spec/dsp/base.md`, "Moving
  positions"), and the panner that a send does not use only advances its
  values (review of 16 November 2026: per-frame gains of both panners cost
  about five times the admitted price of a busy 7.1.4 show).
- **Recompile.** A new plan takes over the state of what survives: a strip
  by its ID and format (a channel's width), an FX instance by its ID, kind,
  width and the format of its strip (also after `MoveFx`), a bus source by
  its sending strip, that strip's format, the bus and the bus's format, a
  rack by its strip, format and plug-in IDs. So effects, delay lines
  and ramps continue. A new strip or send fades in from off (the 10 ms
  gain ramp). A width change (`Edit::SetWidth`), or a bus format change
  (`Edit::SetBusFormat`), keeps the strip's ID in the model but rebuilds
  its path: its strip state, sends, kernels (with
  the show's values) and rack start again at the new width. A change of
  structure does not click (`spec/dsp/base.md`, "Structure changes"):
  - **Inserts with no latency.** A new instance on a strip that does not
    fade starts dry and crosses to wet over 10 ms (the bypass crossfade).
    One that the new plan leaves out (removed, disabled, or now a
    placeholder) crosses to dry first, and the new plan waits 10 ms.
  - **The strip fade.** `Plan::build` (control thread) marks the strips
    of the plan before that the change affects: a strip that does not
    carry (removed, or a width change), a strip where an FX with latency
    or a plug-in comes or goes or an FX moves, a strip with a delay (bus
    source, cue source) that keeps its identity but changes its
    `Compensation` stage count, so that it starts empty, a strip with a
    send that changes what it reads, between the pre-insert tap and the
    tap after the inserts (the bus's pre-fader point, or the send's tap in
    a new plan), and a strip with a carried
    instance whose side-chain key comes, goes or does not carry. The lead
    holds the new plan and asks the plan before to fade those strips down:
    the 5 ms mute ramp after the inserts and the bus delay, on every tap
    after them, on the key listen of their instances, and on the
    pre-insert tap too when the path before the inserts changes (also
    when the old or the new send reads that tap). It installs the new
    plan after the fade and the longest dropped old delay that reads a
    faded strip, counted in frames of blocks, never in wall time, so
    offline renders stay deterministic. Plans behind it wait, in order.
    The new plan holds those strips at zero until their new delays are
    full (the insert latency, and a new alignment or bus delay), then
    fades them up. So the affected strip dips (5 ms down, the flush, the
    fill, 5 ms up), and the change takes effect about 5 ms later. A change
    that affects no strip, send or output installs at once, as before.
    Before the first block (or with no clock) the lead installs at once:
    nothing plays.
  - **New and removed paths.** A new bus source (a new send, or one
    whose delay starts empty) and a new output patch entry fade up over
    5 ms at the input of their delay, so the delay fills with silence and
    the first sample that leaves it does not step, whatever the delay. A
    send that the new plan leaves out closes its 5 ms gate (after its
    delay) before the plan installs. An output entry that the new plan
    leaves out (unpatched, or the output takes a new source) fades out
    over 5 ms at the input of its delay, and the plan installs once the
    delay holds only silence; the new source fades in. So does an entry
    that stays but whose delay changes its stage count: it fades out and
    in on its own, and its strip does not fade for it, so no other output
    of the strip moves. A cue entry fades on its copy into the output
    block.
  - **Keys.** A new key delay in a running engine starts empty; until it
    is full, the keyed instance's detector reads its own input, as with no
    key, not the silence of the empty delay. Then it reads the key.
  - **Key listen.** The listen of an instance follows its strip's fade
    and, through the key tap, the key strip's fade. An instance with no
    latency that goes crosses to dry, and its listen fades with that
    crossfade. When the listen ends, it fades out and the solos and the
    idle source fade back over 5 ms (ramps that carry over a recompile);
    so a listen
    that ends because its instance or strip goes fades out and back, and
    does not cut.
  - **Installed revision.** The control side commits an edit when it
    accepts it, but a held plan reaches the audio 5 to 10 ms later (more
    with long new delays). `EngineControl::installed_revision` gives the
    newest revision that the audio side runs: the revision at the compile
    of the oldest plan that the lead has not installed (a rack recompile
    commits no revision, so its plan keeps the revision), or the show revision if
    the lead runs the newest plan (a parameter record reaches the audio
    at the next block). The control side maps plan IDs to those
    revisions and reads the lead's installed plan ID (an atomic in
    the runtime's shared state, `RuntimeLink::installed`), so the audio
    path takes no lock. Redundancy can use it to count a backup ready
    only when its audio runs the main's revision (section 8.8).
  - **The longest path.** A change of the longest path of a group (a
    limiter on the main bus) moves the compensation of every other output
    of the group. An output or
    bus source whose delay keeps its stage count crossfades two taps over
    5 ms: for 5 ms the listener hears the old and the new alignment mixed
    (a short comb), with no step. A bus source whose stage count changes
    dips with its strip's fade; an output whose stage count changes dips
    with its own fade. A group with a fixed latency does not move while the
    path stays inside it ("Alignment groups" below), and no fade in another
    group reaches its outputs.
- **Alignment groups** (`Patch::groups`, `OutputPatch::group`, the faults
  and console features plan, item C2). The show holds up to 16 named
  output groups with stable IDs; each output patch entry may name one, and
  an output that names none is in the default group. Sums are aligned as
  before; only the last step, `compensate_outputs`, works per group: each
  output is delayed to the longest path of its group, not of the show.
  The paths of a group are those of the taps that its outputs play and,
  if an output of the group plays a cue bus, those of every strip (any
  strip can be soloed). The two cue buses have one alignment, so every
  group with an output of Cue A or Cue B plays at the largest latency of
  those groups. A show
  with no group compiles to the plan before groups, bit for bit.
  - **Re-patch.** The group belongs to the output. A `PatchOutput` that
    names no group and replaces the entry at the same first output keeps
    that entry's group, whatever its source; one that names a group puts
    the entry there; an entry at a new first output starts in the default
    group. `SetOutputGroup` moves an entry. The model decides it, so every
    client (the Patch matrix and list, the output picker of the strip,
    remote clients) keeps a monitor output's fixed latency when it changes
    the source.
  - **Fixed latency.** A group, also the default group, can hold a fixed
    latency in µs (0 to 100 ms, rounded up to a frame), which covers the
    one block and the path, not the AES67 receive delay. While the
    longest path of the group is inside it, the group plays at it, so an
    edit that changes the longest path inside it moves no other output of
    the group (no delay crossfade, no strip fade for that). Over it, the
    group plays at its longest path, and its capabilities entry says
    `over`.
  - **Report.** `Capabilities::groups` (key 16) gives each group's
    latency (one block, its path and D, as key 3), its fixed latency (with
    D) and `over`; key 3 stays the largest. A new value publishes new
    capabilities.
  - **Compensation off** (`FxInstance::uncompensated`, key 8,
    `Edit::SetFxUncompensated`). The FX still delays its own audio, but
    the compiler leaves its latency out of the strip's aligned latency:
    no other path is padded for it, and its strip arrives late by that
    latency. Where the same signal reaches a sum by two paths, it combs.
    For a plug-in rack, the switch on a plug-in leaves out that plug-in's
    reserve; the rack's one block is left out only when every plug-in of
    the rack has the switch on. The compiler carries the real latency of
    every strip and bus through the graph apart from the aligned one: a
    bus that a late source feeds is late by as much, and so is every bus
    after it, at any depth. Keys and the strip fade use the real latency.
    Structure, as Disable: not in scenes; templates and presets keep it.
    A preset or a paste onto an FX of the same kind sets both switches as
    the copy holds them, as it does on an empty position.
  - **Multi-channel.** The groups do not depend on a strip's width: a
    group latency is per output entry, whatever its channel count.
- A stereo channel has a **stereo mode** (L/R, R/L, mono, L/L, R/R, M/S)
  and a **width** (0 to 100 %), after trim and polarity and before the
  alignment delay (`spec/dsp/base.md`, "Stereo mode and width"). Both are
  parameters in the Input scene group; a mode change crossfades over 5 ms
  and the width ramps, so neither recompiles or clicks. A mono channel has
  neither. Admission prices them as one `Op::StereoImage` per stereo
  channel, whatever the values, so a change needs no admission.
- A channel has a **preamp model** stage after polarity and before the
  stereo image (`spec/dsp/preamp_model.md`): Off, Dual-stage valve, Tube
  stage or Transformer, with its values (`Channel` key 38,
  `ParamRef::Preamp`, the Input scene group). Off, it has no kernel, no
  latency and no cost. On, it runs 2× oversampled with a latency of 15
  frames, which is the channel's **input latency**: the pre-insert tap and
  every tap after it are 15 frames later, and the compiler aligns buses,
  outputs, keys and direct outputs to it as it does insert latency. A
  change between Off and a model moves that latency, so it builds a new
  plan, as a send tap that moves the alignment does, and the strip fades
  with its pre-insert tap; a new plan that carries the strip keeps the
  stage that it built. Between two models, In and every other value are
  real-time crossfades and ramps. Admission prices one
  `Op::PreampModel(width)` per channel whose model is on.
- **Click-free switches** (`spec/dsp/base.md`, "Engine switches"). No
  parameter steps the audio. Trim, fader, mute, pan, send level, pan,
  on/off and LFE level, positions, width, delays, bypass, cue level, dim,
  cue mono and PFL trim ramp; the stereo mode crossfades. The switches
  that have no ramp of their own fade over 5 ms, the length of the mute
  ramp and the tap crossfade, with no allocation in the run path:
  - the source side (A/B) of a channel crossfades the old input into the
    new one, also to or from a side with no patch (silence);
  - polarity crossfades the old sign into the new one, through zero;
  - a change of send tap or follow pan dips the send: its route gate
    closes, the send takes the new route with an empty delay, and the gate
    opens when the delay is full;
  - a solo that starts fades in at the input of its cue delay (which starts
    empty), one that ends fades out and runs until its delay is silent, a
    change between PFL and AFL fades out and in, and the idle source
    crossfades with the solos; a change of the idle source (an edit, so a
    new plan) closes the old source's gate in the handover, and the new
    source's gate opens from zero when its delay is full;
  - key listen crossfades with the solos and the idle source, in and out;
    the instance's strip writes its key until the fade-out ends;
  - the external input of a cue bus opens and closes over 5 ms, and solo
    in place mutes and releases through the strips' mute ramps; the cue
    output delay crossfades its taps over 5 ms.


  A preamp pad is not a plan parameter (section 8.10). A direct output tap,
  a pre-fader point and an input patch are structure: they go through a
  new plan and its fades ("Recompile").
- A channel **direct output** (`OutputSource::Direct`) sends one channel to
  outputs at the channel's width. It is never panned. Its tap
  (`DirectTap`) is one of:
  - `PreInsert`: after trim, polarity, the preamp model, the stereo image
    and alignment, before the inserts;
  - `PreFader`: after the inserts, before mute and fader;
  - `PostFader`: after mute and fader, before pan.

  A pre-insert tap has no insert latency, only the channel's input
  latency (its preamp model); the other taps have both. The output task delays each direct output to the latency
  of its alignment group, as it does for a bus output, from the latency of
  the tap that it uses: a pre-insert direct output is not padded for the
  inserts. The tap is in the patch, so a change of it is an edit and a new
  plan. Only a strip with a patched
  pre-insert output, or with a send to a bus that takes its pre-fader
  sources before the inserts, keeps an extra tap buffer. Removing a channel
  removes its direct outputs.
- A **tie line** (`OutputSource::Tie`, 25 November 2026) feeds one engine
  input straight to an output: no channel, no gain, no processing, as the
  tie lines of a console with stage boxes (a split to a recorder, a second
  console or a broadcast truck). The input is any engine input: a device,
  AES67 or Tunnel channel, or a player track from `VIRTUAL_BASE`; the
  output any engine output, also a recorder track, so `In 1 → Rec 1`
  records a raw multitrack with no channel. A tie line is mono; a pair is
  two tie lines. It is bit-exact: the output task copies the input
  samples into the output entry, with no delay and no gain while its
  fade is settled. It is **outside output compensation**: it neither
  sets nor follows the latency of its alignment group, so it plays at
  the minimum latency, the one block of the engine; the group of its
  entry is kept (the group belongs to the output) but has no effect. An
  AES67 send that carries tie lines and outputs of a group plays two
  latencies, so the host refuses it as for two groups. Patch and unpatch
  are output patch entries as any other: a new tie line fades in over
  5 ms and a removed one fades out, so neither clicks ("New and removed
  paths" above). Admission refuses a tie line whose input or output is
  past the engine's I/O (`Limit::IoChannels`); the plan leaves out one
  that does not fit, as any patch entry. It costs one mono source op in
  its output task and one I/O copy in the assembly.
- Each bus sets its **pre-fader point** (`Bus::pre_point`,
  `Edit::SetPreFaderPoint`): its pre-fader sources come from after the
  inserts (the default) or from the sending strip's pre-insert tap. The
  edit makes a new plan: it changes tap buffers and compensation. A bus
  aligns each source at the tap that its send uses now: a pre-fader send
  to a bus with the pre-insert point has the sending strip's input
  latency, with no insert latency, so a monitor mix of such sends is not
  padded for inserts that it does not hear. The arrival latency of the bus
  is that of its latest source at its tap. Each source keeps the delay of
  both of its taps (a tap later than the arrival gets none); a tap change
  dips the send ("Click-free switches") and starts the new tap's delay
  empty. The tap of a send is a parameter (in scenes): where the
  bus takes its pre-fader sources before the inserts and the sending
  strip's inserts have latency, also latency that alignment leaves out
  (`Plan::tap_moves_alignment`), the control thread sends the new tap to a
  new plan, not to the old one, and the strip fade covers the change of
  tap (the send moves in time, also when its delay keeps its stage
  count); the plan builds and is admitted before the set commits, and if
  it cannot build, the set is refused with the reasons and nothing
  changes (also in a scene recall that holds the set). Any
  other tap change keeps the time of the send and needs no new plan. Each stereo
  bus has **follow
  pan** (`BusParam::FollowPan`, a parameter in the Sends scene group): off,
  its post-fader sources arrive from before the sending strip's pan, with
  only the send's pan. A change dips each post-fader send to the bus.
  `spec/dsp/base.md` ("Engine signal widths") has the rules. The PC engine runs all three taps
  (`Capabilities::direct_taps`).
- A strip's **mute stops every send** of the strip, pre-fader and
  post-fader, with the 5 ms mute ramp (`spec/dsp/base.md`, "Engine signal
  widths"). The strip task keeps the mute gain of each frame of a ramp
  (only a strip with a send keeps it); a bus task applies it to a tap
  before the mute, before the source's compensation delay. While the mute
  is settled at unity, a send does no extra work. PFL, the pre-fader meter
  and the direct outputs read the tap before the mute, so they do not
  follow it.
- **DCA groups and mute groups** (`Dca`, `MuteGroup`) have no audio path
  and no place in a plan. The control thread folds them into the members'
  fader and mute targets (`spec/dsp/base.md`, "DCA groups and mute
  groups"): every fader target that goes to a plan is the acting fader,
  the strip's own dB plus its DCA faders, summed in `f64` in show order
  and rounded once (`combined_fader_db`); every mute target is the acting
  mute, the strip's own mute or any group's. A DCA fader set becomes one
  fader record per member; a DCA mute or a mute group switch becomes one
  mute record per member; a ramp of a DCA fader steps on the control side
  as a strip fader ramp does. A group edit (add, remove, move, rename,
  colour, a member) needs no new plan: the members whose acting values
  change get new targets, and the strips' own 10 ms gain and 5 ms mute
  ramps smooth them. A new plan reads the acting values for its install
  targets and its new strip state. So a group costs no DSP work and no
  admission; nothing in a plan grows with the groups.
- **Automix groups** (`AutomixGroup`, show key 23, `spec/dsp/automix.md`,
  25 November 2026; NOM, the chair and the monitor rule 26 November
  2026). A show holds up to 4 groups of up to 64 channels; a channel is in
  at most one group. A group has a mode: gain sharing (each member's gain
  is its share of the group's summed level, the Dugan principle, so the
  gains add up to 1) or NOM (a gate per member near the loudest member and
  clear of its noise floor, 0.5 s hold, −15 dB closed, the last microphone
  stays open, a chair closes the others, and every member down by the NOM
  step for each doubling of open members). Membership, the mode and the
  monitor switch are structure (edits 149 to 152 and 159, a new plan); the
  group's On, threshold and step and each member's weight, bypass and
  chair are parameters (`ParamRef::AutomixGroup`, `ParamRef::AutomixMember`):
  scenes hold the group's values in the Groups scene group and the
  member's in Inserts of its channel.
  - **Where it acts.** On a member channel, after the inserts, before the
    mute and fader, so the fader still sets the mix level. By default the
    gain comes after the pre-fader tap (as an Avantis keeps its monitor
    sends outside its automixer): the pre-fader meter, PFL, pre-fader sends
    and monitor mixes, pre-fader direct outputs and keys take the signal
    before it, so a monitor mix does not pump with the other microphones;
    the post-fader taps and the mix have it. With the group's "Automix the
    monitor sends too" (`AutomixGroup::monitors`) the gain comes before the
    strip fade and the pre-fader tap, and the pre-fader taps have it too.
    The pre-insert tap never does. A muted member (the acting mute) or a
    bypassed one, and every member of a group that is off, leaves the
    group and passes at unity over a 5 ms ramp. A change of mode or of the
    monitor switch fades every member's strip down and up (5 ms each way,
    Recompile), so neither the mix nor a monitor send steps.
  - **Alignment.** The detectors of a group read every member at the same
    moment of the input. The compiler delays each member after its inserts
    by the longest real insert latency of the group's members less its own
    (the alignment pad, a `Compensation` delay per channel); the pad adds
    to the member strip's latency, as an insert does, so compensation
    counts it, and a bus that sums the members pads them no further. A
    membership change that changes a pad changes the strip's insert
    latency, so the strip fades (Recompile).
  - **Scheduling.** The gain of each frame needs every member's detector at
    that frame. A group's members run in one task of their level
    (`Job::Automix`), not in channel batches: each member's input, inserts,
    pad and detector, then the group's pass (in member order: the sum, or
    the NOM gates and open count), then each member's gain and the rest of
    its strip. So the result is exact frame
    by frame, with no lag, and bit-identical for any worker count; the cost
    is that a group's members run on one worker. Every member of a group
    has the same level: the level of a member counts every strip that any
    member comes after. The model refuses a key between two members of a
    group (`ModelError::KeyCycle`): the gain of each member depends on the
    inserts of all.
  - **Recompile.** A member's detector carries over by group, channel and
    format; its pad by channel and format, in any group, when its stage
    count stays (so a move to another group with the same pad does not
    empty it). A member that the new
    plan leaves out (removed, moved to another group, its group removed)
    ramps to unity in the plan before (5 ms, `Handover`) before the plan
    installs; a new member rises from unity into the group over 5 ms. A
    group that keeps its mode keeps its NOM gain. No state that moves
    between plans holds an index of the old plan's member list: the last
    microphone is a flag of each member's kernel, so it moves with its
    member or leaves with it (review round 3: an index of the old list
    could point past the new one and panic the DSP task).
  - **Cost and placeholders.** Admission prices a member as a channel plus
    one `Op::Automix` at its width (its detector, gain and the group's
    pass over two members, in the costlier mode) and, with a pad, one `Op::Source` with its
    stages. The calibration measures `Op::Automix` in its costlier mode; the table
    format is 7.
    An engine that does not run the automix (`FxKinds::with_automix`,
    `Capabilities::automix` key 17 absent; the Qubit role for now) keeps
    the groups in the show and passes every member at unity, with no pad
    and no cost.
  - **Meters.** A member's strip meters carry its automix gain reduction
    (`StripMeters::automix`, key 5), the largest since the last frame, as
    an FX gain reduction is, and whether it was open
    (`StripMeters::automix_open`, key 6: its NOM gate, or in gain sharing a
    gain of −10 dB or more).
- **Cue buses** (`lambda_model::cue`). A show has Cue A (`Show` key 8)
  and Cue B (key 25, absent at its default, so an older show loads with
  what it had as Cue A and an empty Cue B). Each has its own output patch
  (`OutputSource::Cue(CueId)`, `[1]` for Cue A as before), monitor values,
  idle source, solo mode, external input and solo state per strip
  (`Channel` and `Bus` key 13 for A, key 17 for B; `ParamRef::Solo` and
  `ParamRef::SoloB`, `CueLevel` and `CueLevelB`, `Cue` and `CueB`). A
  client chooses its cue bus (`Subscribe::cue_bus`, key 14; the local UI
  starts on Cue A): its PFL and AFL buttons set the solos of that bus, and
  the engine plays its key listen, sends its cue meter, clears its solos
  (`Request::ClearSolo`) and dims for its talkback on that bus. So two
  operators solo with no conflict. A plan builds a cue bus (its state, its
  last-layer task, its slots and its cost) only while an output plays it:
  an unused Cue B costs nothing. Both cue buses share one alignment
  ("Alignment groups").
- The **cue bus monitor** (`CueBus` keys 2 to 12, `CueParam`): the PFL
  trim acts on each PFL source before its solo gate and cue delay; then
  the external input joins, and mono, the cue level, dim and the output
  delay act on the bus, in that order. Each is a ramped primitive
  (`GainStage`, `StereoImage`, `Mute`, `AlignmentDelay`) that does nothing
  while settled at its default, so a show at the defaults renders as
  before, bit for bit. The cue task keeps one block of PFL trim gains and
  every cue bus the memory of a full 680 ms output delay per side (no
  allocation). Admission prices the monitor as one `Op::StereoImage`, one
  `Op::Strip(Stereo)` and one `Op::BusInput(Stereo)` (the output delay)
  in the cue task, and an external input as two `Op::IoChannel` and one
  `Op::Source(Stereo)`; a PFL source with its trim stays within its
  `Op::Source` (the cue path has no send gain, pan or on/off ramp). The
  external input is an edit with a new plan (`Edit::SetCueExternal`); its
  level and on switch are parameters. The solo mode is the engine's rule:
  in exclusive mode a set that turns a solo on also turns every other
  solo of that cue bus off in the same commit (`Show::solo_rule`), for
  every sender. `Request::ClearSolo` turns every solo of the sender's cue
  bus off in one commit; an engine that follows in a protected group
  refuses it, as it refuses parameter sets.
- **Solo in place and input priority** (`CueParam::SoloInPlace` and
  `CueParam::InputPriority`, `spec/dsp/base.md`, "Solo in place and input
  priority") live on the control side, as the groups do: no plan slot and
  no DSP cost. While solo in place is armed on a cue bus and a channel is
  soloed on it, `Show::sip_mutes` folds into the acting mute of every other
  channel that is not solo-safe (`Channel` key 18, `Edit::SetSoloSafe`),
  and `Show::acting_solo` holds the bus solos while input priority acts.
  After a set that touches a solo, a cue value or talkback, the control
  thread sends every acting mute, acting solo and dim that changed
  (`groups::changed_gains`), so the mutes use the 5 ms mute ramp. A
  scene never stores either switch or a solo; a recall during solo in
  place sets the channels' own mutes, which act when it ends. The engine
  clears solo in place in a show that it starts with or loads. One cue bus
  at a time holds solo in place (`Show::sip_holder`): a set that arms the
  other one is refused with `ModelError::SoloInPlaceHeld`, which names the
  holder. A batch of sets is checked on its final state
  (`Show::check_sets`, which `apply_sets` and a combined change use), so
  one batch cannot arm both, and one batch can hand it over. Only the holder's solos count, so two operators cannot mute
  the whole mix between them. The client that turns a solo on holds it:
  if it goes while solo in place is armed on that cue bus, the next tick
  turns its solos off, as for talkback. A show that installs starts with
  no holders. Every reason for a mute (own, a group, solo in place on a
  named cue bus) comes from one model answer, `Show::mutes`, which the
  engine's mute target and the UI's "Why is it silent?" both read.

- The **signal generator** and **talkback** (`Show` keys 21 and 22,
  `spec/dsp/generator.md`) are sources of their destination buses, summed
  after the strip sources and before the bus trim, at unity into every
  side, with no compensation delay (they need no alignment with
  programme). So they pass the bus's inserts, delay, mute, fader and pan
  to wherever the bus goes. The generator plays a sine (a 64-bit phase
  accumulator), white noise (xorshift32 from a fixed seed) or pink noise
  (Kellet's filter), at −60 to −18 dBFS, where no kind reaches full scale.
  Talkback takes one backend input (not a show channel) through a level
  and an on ramp; an input that the backend does not have reads silence.
  - **Tasks.** While a bus of the plan reads either, the first layer has
    one signals task (`Job::Signals`), beside the channel batches. It owns
    the generator and the talkback stages and writes one mono buffer of
    each per block; the bus tasks of later layers read them. A silent
    signal (off, its ramp at zero) writes nothing and costs one check; a
    bus skips it. A show that uses neither has no signals task and renders
    as before.
  - **State.** Every plan holds the signals state and a new plan takes it
    over at install, so a recompile does not click a running tone or
    restart the noise. A plan built with no plan before it (an engine
    start) starts both off, whatever the show holds.
  - **Parameters** (`ParamRef::Generator`, `ParamRef::Talkback`) need no
    new plan; scenes and recall safes never hold them, so a recall never
    starts a tone. The destinations and the talkback input are edits with
    a new plan; dim on talkback is an edit with none.
  - **Safety.** The control thread clears both on switches in a show that
    the engine starts with or loads (as it clears the undo flag; a show
    that it follows from its main keeps them). The client whose set turned
    talkback on holds it; its disconnect makes the next tick turn talkback
    off in one commit. Dim on talkback folds into the cue dim target as a
    group folds into a fader: the dim of a cue bus acts while its Dim is on
    or talkback is on with its option and the holder uses that cue bus
    (the host's own MIDI and OSC: Cue A; `Layout::set_talker` folds it into
    a new plan).

  - **Cost.** `Op::Generator` (its costliest kind) and `Op::Talkback` in
    the signals task, and one `Op::Source(Mono)` per destination bus of
    each. The calibration measures both; the table format is 4.
- An FX instance whose kind the engine does not run is a **placeholder**.
  `EngineConfig::fx` (and `OfflineConfig::fx`) selects the kinds that run;
  the default (`FxKinds::ALL`) runs the whole catalogue, and the host uses
  the default. `FxKind::Plugin` runs only with `EngineConfig::racks` (the
  host's plug-in side, section 5.1); without it a plug-in is a
  placeholder, as on the Qubit role. The compiler (`Layout::new(show, config, fx)`) gives a
  placeholder no kernel, no latency and no cost. Audio passes through it
  bit-exactly and its gain reduction is zero. It keeps its settings and its
  parameter and bypass slots, so edits and recompiles keep them.
  Admission does not reject it. `Capabilities::fx` lists the kinds that
  run; a client derives "placeholder" from that list.
- An FX instance can be **disabled** (`FxInstance::disabled`, key 7, left
  out while false; `Edit::SetFxDisabled`). Bypass and disable are
  different states:
  - A bypassed instance stays in the plan, with its cost and latency; a
    bypass change is a parameter (click-free, in scenes).
  - A disabled instance keeps its position and every setting (values,
    plug-in state, latency reserve, key), and stays in scenes and presets.
    The compiler leaves it out of the layout, as an empty position: no
    kernel, no latency, no cost and no parameter slot, so admission, the
    load report and the declared latency do not count it. A side-chain key
    that another instance takes from a strip's tap does not change, but a
    tap after the inserts loses the disabled instance's latency. The one
    exception is a disabled plug-in in a rack that has an enabled plug-in:
    it stays in the rack as a slot that is off, with its latency reserve
    (section 5.1, "Slots that are off").
  - Disable is structure, as the key is: an edit and a new plan, so
    enabling can be refused (a DSP budget refusal names the instance).
    Scenes do not hold it, so a recall never changes the structure. A
    recall still sets the values of a disabled instance in the show; the
    plan has no slot for them, and the instance runs them when it is
    enabled. A placeholder can be disabled and enabled as any instance.
  - Clients read the state from the show: disabled first, then
    placeholder (`Capabilities::fx`), then bypass.
- An engine runs AES67 shows only if `EngineConfig::aes67` is true; then
  `Capabilities::aes67` gives its packet times and channel limit. The PC
  engine sets it on Linux. An engine without AES67, such as the Qubit role,
  keeps an AES67 show, runs silence, and reports `Limit::Aes67` (needed 1,
  available 0). The AES67 stream edits need no new plan: the host runs the
  streams. With the AES67 clock, the declared latency includes the receive
  delay D, and a new D publishes new capabilities.
- The compiler turns the model into a plan of **task layers**. Layer 0 holds
  cost-weighted channel batches (up to the cost of `BATCH_CHANNELS` plain mono
  channels per task; a heavy channel gets its own task), sorted heaviest first
  within each layer. Then there is one
  layer per bus depth: buses fed only by channels, then buses fed by those
  buses. A bus that no strip of the next layers waits for (a monitor mix)
  moves into a later layer that one heavy bus would fill almost alone (the
  main bus, after its FX returns), so that the other workers have work beside
  it. A bus with 8 or more sources that are ready one layer before its others
  (the channels of a main bus with FX returns) adds them in a task of that
  layer (`Job::Gather`); its own task adds the others, so the source order
  holds. A strip with a side-chain key moves to a later layer than its key
  strip ("Side-chain keys" below). The last layer holds parallel tasks: the cue bus task (only if an
  output plays the cue bus) and the output tasks (`OUTPUT_BATCH`, up to 8
  bus or direct output patch entries per task). After the pool run, the
  lead builds the output block in output patch order (`Plan::output`).
- **Channel batches in SIMD lanes** (22 December 2026). A recursive filter or
  an envelope cannot use SIMD along time, but the same kernel on other
  channels can run beside it. So the channels of a layer with the same width
  and the same kinds of inserts share tasks (`Job::Batch`, `admit_batched`) of
  up to 8 signals: every channel runs its insert at one position before any
  runs the next, and
  `lambda_dsp::fx::batch::process_batch` runs equal kernels side by side, one
  signal per lane: the EQs, the high-pass and low-pass filter, the gate, and
  the compressor of type Peak or RMS.
  - Each lane does the operations of the kernel in its order, so the audio
    and the meters have the same bits in a batch and alone.
  - The state stays in each instance. A batch reads it before the block and
    writes it back after. So parameters, bypass, detail meters, analyser taps,
    moves and a recompile work as for a channel alone.
  - An instance runs alone for a block while one of its parameters moves. One
    with a side-chain key, or whose key a cue bus plays, always does. A
    channel with a plug-in rack or in an automix group is in no batch.
  - Admission prices a batch as its channels alone, because the parameters of
    all of them can move in one block. So a batch never helps a show to be
    admitted: the worker count and the reported load are those of the show
    with no batch.
  - A batch makes the largest task of its layer larger. With more than one
    worker, the layer can then take longer while everything moves. So as many
    batches as there are workers, the lightest, have 4 signals and not 8: they
    run at the end of the layer and let its workers end together. After it has
    chosen the worker count, the control side admits the tasks with batches
    again, at that count. If they do not fit the budget, it splits every batch
    of 7 or 8 signals, and then tries none.
- Workers claim the tasks of a block with one atomic counter, in layer order.
  A layer starts when every task of the earlier layers has finished: a worker
  spins at that wait, then also yields its core (`SPINS_BEFORE_YIELD`), so a
  pool with more workers than free cores does not stall for a whole time
  slice. A block waits for its tasks and not for its helpers: a helper that
  wakes late leaves its tasks to the others, and cannot enter a block that has
  ended. Between blocks, helpers sleep. Each one wakes itself shortly before
  the block that it expects from the period of the last ones, and waits awake
  for a bounded time (`EARLY`); if no block comes, it sleeps until the lead
  wakes it. So a wrong guess costs a wake, never a block.
- After each layer, the thread that finishes its last task runs
  `Program::layer_done` once, but for the last layer the lead does it, before
  it builds the output block. The hook must not block.
- The pool (`lambda_engine::exec`) does not know what a task does: it runs
  any `Program` (layer sizes, worker count, `run(task)`). `Pool::install`
  swaps the program between blocks and gives the old one back to be freed
  off the real-time path.
- The host runs the lead thread at the same real-time level as the helpers
  (`exec::promote`). `WorkerHooks` runs host code on each helper thread at
  start (for example to join a macOS audio workgroup) and around each block.
- A panic in a task breaks the pool: the lead panics at once and at every
  later block. The host treats that as a DSP fault (section 8.4).
- A task writes only buffers that it owns. A bus task gathers its own sources
  from the tap buffers of earlier layers, in a fixed order. So the output is
  bit-identical for any worker count.
- **Side-chain keys** (`FxInstance::key`, `KeySource`, `Edit::SetKey`).
  An instance of a kind that takes a key (`FxKind::takes_key`: Compressor,
  Gate, Expander, DeEsser, DynamicEq, Multiband, DualExpander,
  CharacterCompressor) may read its detector
  key from a strip at one of that strip's taps, pre-insert, pre-fader or
  post-fader (`DirectTap`), in the same block. Without a key it reads its
  own input, as before (`spec/dsp/dynamics.md`, "External key").
  - **Scheduling.** The compiler gives each strip a level: a channel is at
    level 0, a bus at level 1 or more and one more than each strip that
    sends to it, and a strip with a keyed instance one more than each key
    strip. Layer L holds the channels of level L (cost-weighted batches in show
    order) and the buses of level L; an
    empty level has no layer. So a key strip's task ends in an earlier
    layer, and the keyed strip's task reads the key tap as a bus task reads
    its sources. A channel keyed from a channel runs in a second channel
    layer; a bus keyed from a strip is at least one layer after it. A show
    without keys has the layers it had before. The model refuses a key that
    makes a cycle through sends and keys (`ModelError::KeyCycle`, which
    names the instance), including a key from the instance's own strip at
    the pre-fader or post-fader tap: those taps come after the instance. A
    key from its own strip's pre-insert tap is allowed: the strip task
    keeps that tap before its inserts.
  - **Alignment.** Both sides count the real latency of the audio, with
    the latency of uncompensated FX ("Compensation off" above). Let A be
    the latency of the audio at the instance: the strip's real input
    latency (0 for a channel; for a bus, the real latency of its latest
    source after its compensation delay) plus the fixed latency of every
    insert before it (also when bypassed or uncompensated; a rack has one
    block plus its reserve). Let K be the real latency of the key
    tap: the key strip's real input latency at pre-insert, its real strip
    latency at pre-fader and post-fader. If A is at least K, the instance delays the
    key by A − K frames, sized at plan time, so key and audio are aligned.
    The audio is never delayed for a key, so the declared latency does not
    grow. If K is more than A, the key arrives K − A frames late and is
    used late by that amount; `Capabilities::key_lags` lists each such
    instance with its lag, and publishes again when it changes. For
    example, a channel keyed from another channel's pre-fader tap after a
    limiter (72 frames at 48 kHz) opens a gate 72 frames (1.5 ms) late;
    the pre-insert tap of that channel has no lag. An operator's alignment
    delay or bus delay is part of the tap, not of the compensation.
  - **Width.** The key has its strip's width. A mono key drives both sides
    of a stereo instance; a stereo key reaches a mono instance as the
    larger side, as the detector's stereo link does.
  - **Buffers and state.** A strip keeps its pre-insert tap buffer also
    when a key reads it. A keyed instance owns its key copy and
    compensation delay (one per key channel), in its strip's task. They
    carry over a recompile with the instance when the key strip, tap,
    width and delay stages are the same. A key edit makes a new plan.
  - **Cost.** A keyed instance adds one `Op::Source` at the key width (the
    copy and the compensation delay, which the calibration already
    measures) to its strip's task, and a pre-insert key tap adds the tap
    copy (`Op::IoChannel` per channel) to the key strip, as a direct output
    does. The calibration format does not change.
  - **Placeholders.** An instance whose kind the engine does not run has no
    key path and adds no level. An engine that does not run keys (the
    Qubit role, for now) keeps the key in the show and runs the instance
    on its own input.
  - **Key listen** (`Subscribe::listen`, key 8): a client asks to hear the
    key of one instance after its key filter, while its effect view is
    open. Each cue bus has its own listen: the client's cue bus
    (`Subscribe::cue_bus`) plays that key in place of its solos and its
    idle source (a mono key on both sides), with no compensation delay,
    then mono, the cue level and dim. So two clients on two cue buses
    listen at the same time and do not disturb each other. When two
    clients on the same cue bus ask, the first in client order has the
    listen; the other's request waits and takes over when the first one
    ends. A new subscription without it, or the client's disconnect, ends
    it. It never changes another output. The lead latches the requests
    before each block (as the analyser taps); the instance's strip task
    writes the filtered key into that cue bus's listen buffer (and copies
    it into the other one when both cue buses listen to the instance), and
    the cue task reads it in the last layer. Off, it costs two relaxed
    loads per keyed-kind insert and one in each cue task. It is not in
    admission: one instance per cue bus at a time listens. An
    instance that the plan does not run, or a plan with no cue task,
    leaves the cue bus as it was. A listen crossfades with the solos and
    the idle source over 5 ms when it starts and when it ends; a move to
    another instance fades the first one out before the second one starts
    ("Click-free switches", and "Recompile", "Key listen").
- Shared buffers and FX state are borrowed through `AtomicRefCell`. The
  layer schedule guarantees that a borrow never conflicts; a conflict is a
  bug and panics in tests.
- Admission: the bound of a block has three parts, each at its measured
  price (`cost/admit.rs`).
  1. One parameter record per potential plan slot, including cues, signal
     controls and automix, up to the 4096 that the ring holds, and one wake
     of the pool. Before the workers start, the lead consumes at most the
     smaller of the installed slot count and ring capacity. Repeated writes
     and stale records count toward the limit. Excess records stay in order
     for subsequent blocks.
     Then each worker fetches the state that the lead wrote from the lead's
     cache, so a record costs more with more workers, and the table has its
     price for each worker count. This part does not get shorter with the
     block, so it decides at 16 and 32 frames.
  2. For each layer, the time in which w workers claim its tasks in order,
     each worker the next task when it is free, as the pool does. A task
     that takes less than its price never makes that time longer, so it is
     an upper bound. (It is never above the list-scheduling bound
     T/w + (1 − 1/w)·M that admission used before.) The claim order of a
     layer must stay the order of `Layout::costs`.
  3. One barrier for each layer.

  The schedule of part 2 has every worker from the start. A helper that
  comes late takes capacity away until it comes. If every helper comes
  within one wake, no layer ends later than that wake after its place in the
  schedule, so one wake for each block is enough, also for a pool that does
  not wait for its helpers. The calibration measures the wake with tasks
  that wait for each other, so that every worker must come.

  The bound must be at most the configured budget of a block period (70% by
  default, `BudgetPercent::DEFAULT`). The rest is for what has no price: the
  copies of the I/O blocks, bypass crossfades, cold caches in a large show,
  page faults after a plan change and the jitter of the host. The bound is a
  sum of p99 prices, not a proof. The tails of the ops are not independent
  (clock speed, a busy sibling thread and memory slow every op at the same
  time), so they add up, and a root of the sum of their squares is too low.
  Admission uses the
  fewest workers that fit. Costs come from a calibration of this machine at
  the clock's rate, block size and pool size; the host measures a table at
  the first clock start with that format and stores it (section 8.3). A live
  clock uses the built-in estimate only with `Calibration::Never`, which is
  for tests. Clockless sessions use a zero-cost model and enforce structural
  caps only. When the clock opens, a saved show above the measured budget
  plays with the lowest eligible schedule bound. The host warns of possible
  dropouts and the console shows a warning while the bound exceeds the budget.
  Edits may keep or reduce that bound until it fits. A replacement show and
  strict starts must fit the normal budget. An incompatible calibration,
  a hard limit or a rack refusal still leaves the saved show silent with
  reasons. Batching may not raise an over-budget bound.
- The price of an op is that of its costliest block: every ramp of the op
  moves on every frame, because a scene recall can move every control of
  a show at once. So the moving paths of the base strip run in blocks, as
  the settled paths do (`lambda-dsp/src/base.rs`): a ramp gives the values
  of up to 64 frames in one loop (a frame's value depends only on its place
  in the ramp), a tap crossfade of a delay reads both taps for those frames
  and blends them as slices, and a send takes its gain and pan gains from
  such buffers. Each has the bits of its frame-by-frame rule, which stays
  in the code as the reference of the tests. The constant-power pan law of
  a block comes from a polynomial that proves, for each value, that it
  rounds to the `f32` that libm's `cos` and `sin` give (`pan_law.rs`); about
  one position in a million does not pass the proof and takes libm. A
  source into a mono bus has its own op (`Op::MonoSource`): it has no pan,
  which is most of the price of a moving mono source into a stereo bus. A
  table without that op prices it as `Op::Source`. The calibration runs
  each delay ring of a workload once before it measures: the first write
  to a page of new memory is a page fault, not the cost of the delay. The
  graphic EQ is measured with both identical gains and independent boosts
  and cuts across its bands. The latter cannot share amplitude calculations
  during a scene recall. Admission uses the higher price. The calibration
  moves every control, then times every block until the longest ramp (20 ms)
  has ended: the block in which a ramp ends can cost more than the others.
  The price is the largest median of these blocks plus the p99 of how late a
  block is against its median. The table is measured in three passes and
  keeps the median of each price, so that a stall of the host in one pass
  does not stay in the table. The wake of the pool is measured after a sleep.
  The table format is 13.

### 5.1 Plug-in racks

VST3 plug-ins run in Superposition's worker processes, outside the engine.
`lambda_engine::rack` is the engine side; it has no OS code.

- A `FxKind::Plugin` instance holds a plug-in reference (class ID, name,
  vendor, version, native or Windows), a state blob, normalized parameter
  values by VST3 parameter ID, and a latency reserve in frames. Its
  parameters are not in the static catalogue: the host gives them
  (`PluginRequest::Params`), from the running plug-in when it runs, else
  from the scan. Every label of the instance is the plug-in's name
  (`FxInstance::name`); `FxKind::name` stays the name of the kind.
- A **rack** is each contiguous run of plug-in inserts on one strip, with
  at least one enabled. Empty insert positions do not split a run; another
  FX kind does, also a placeholder. A disabled instance of another kind is
  an empty position (section 5) and does not split a run. A disabled
  plug-in that runs is a slot of its run that is off ("Slots that are off"
  below); a run whose plug-ins are all disabled is no rack. The strip
  task runs the rack at its insert position: it reads the rack output of
  the last block (`RackLane::read`), publishes this block's input
  (`RackLane::publish`) with the bypass of each plug-in, and wakes the rack's
  workers once (`RackLane::wake`) directly from that strip task. The worker
  window runs from that wake to the read in the same layer of the next block.
- The host supplies each rack's lane (bank pair and wake) through
  `RackHost::open`, and receives plug-in values (`set_value`, also each
  ramp step), states (`set_state`) and state saves (`save_state`) on the
  control thread. Values are not per-block events.
- **Live state.** The engine reads the live state of each running plug-in
  from the host (`RackHost::live`): its editor window, its own display
  texts and the parameter of its newest window edit (`PluginLive::touched`). It puts them in the detail meters of a client that subscribes to
  the instance (`FxMeters::plugin`): every text in the first frame, then
  the texts that changed. At each meter interval it takes what the
  plug-ins did on their own (`RackHost::take_news`): a value changed in a
  plug-in's window is a parameter set with no client, like a MIDI set, so
  sliders, scenes and every client see it. When the host has read every
  parameter of a started plug-in, the values of its writable, visible
  parameters that the show does not hold come the same way, once, so the
  show knows the real value of each parameter that a scene stores. A read
  that the worker refuses is asked again at the next pass, up to 3 times
  (`READ_TRIES`); the values come once every parameter was read or failed
  its tries, and the parameters that failed are listed in the live state
  (`PluginLive::unread`), so the UI says how many values it could not read
  and that a scene does not store them (a scene stores only values that
  the show holds). A new worker reads them again. The
  state saved when a window
  closed replaces the show's state, if the show holds one, as
  `SetPluginState` with no sync back to the plug-in. Editor requests
  (`PluginRequest::OpenEditor`, `CloseEditor`) go to `RackHost::editor`
  when the host shows editors (`RackConfig::editors`, the editor mode,
  which is `Capabilities::plugin_editors`) and the plan runs the plug-in.
  The pictures and the input of a streamed editor never reach the engine:
  the host answers them (section 8.9, "Streamed editors"). A rack carries over a
  recompile (same strip, format, plug-in IDs — the disabled ones
  included — and runtime kind and epoch) with its lane, counters, delays
  and the bypass and slots that its worker has; the lane gets the new
  plan's window (`RackLane::set_window`, at plan install). A change of
  runtime kind or epoch ends the rack and opens a new lane; the old lane
  retires with the old plan. A dropped lane ends the rack. An editor
  request and a state save need an enabled plug-in (`Plan::runs_plugin`).
- **Runtime.** When the compiler groups a rack, it asks the host where the
  rack runs: `RackHost::runtime` with the rack's `RackKey` (strip and
  plug-in IDs in signal order) and its plug-in references. It asks for
  every compiled show, also for a candidate that admission then refuses,
  so the query changes nothing in the host. When a plan is built, the host
  gets the runtime of every rack in it (`RackHost::planned`): that is what
  a host may remember of a rack.
  The answer, `RackRuntime { kind, epoch }`, is in `RackPlan::runtime` and
  in `RackSpec::runtime`. The kind is `Linux` (native and Wine segments),
  `Vm` (one worker in the Windows plug-in VM) or `None` with a reason
  (`NoRuntime`: not installed, dead port, VM restart needed for an update,
  not admitted). The epoch is the host's: it increments it when a rack
  needs a new lane with the same kind (a VM port move, a new VM
  generation). The defaults of `RackHost::runtime` (Linux, epoch 0) and
  `RackHost::live_vm_ports` (0) give a host without a VM the behaviour
  before runtimes. Where each rack runs, and which runtimes are sticky, is
  host policy (section 8.9).
- **Runtime none.** A rack with no runtime gets no lane and plays its
  fallback. It skips the platform, window, worker and core checks, so it
  never refuses a show; it still counts for the worker ABI limits (rack
  count, plug-ins per rack, block size), which are the same for every
  runtime. The report gives the reason.
- **Host-started recompile.** `EngineControl::recompile_racks` recompiles
  the running show, so that new runtimes apply (a catalogue change, a dead
  port, a port move, a new VM generation). It does not change the show or
  the revision. It returns the admission result; on a refusal the running
  plan stays. The engine does not know which runtimes add load: a host
  that needs a recompile that cannot be refused answers only runtimes that
  add no load (a new epoch, a change to none) and keeps promotions (none
  to Linux or VM) for a later recompile.
- **Slots that are off** (the faults and console features plan, item A2
  and decision 2). A disabled plug-in stays in its rack while another
  plug-in of the rack is enabled: `RackPlan::ids` holds it and
  `RackPlan::off` marks it. So a disable or an enable keeps the rack's key,
  workers, lane, delays and counters. The worker loads the plug-in, passes
  audio through its slot and does no processing for it. Its reserve stays
  in the rack's latency, and it counts for compensation off as an enabled
  plug-in, so no latency and no compensation moves; the worker's report
  loses the plug-in's own latency, and the wet delay grows by as much. A
  native FX still loses its latency when disabled. The **order rule**: the
  slot switch is a host control operation (`DeactivateSlot`,
  `ActivateSlot`) that is not timed with the blocks, so
  1. the edit fades the strip down (a plug-in comes or goes: section 5,
     "The strip fade") and the lead installs the new plan after the fade;
  2. at its first block the carried rack reads the request in flight, then
     asks its lane for the plan's slots (`RackLane::switch`, real-time; the
     host lane writes them to an atomic that the supervisor polls). Until
     the lane answers `Done` the rack publishes nothing (so a worker that
     stalls in `setActive` causes no miss) and plays dry, and the strip
     task holds the strip fade at zero (`StripFade::hold`);
  3. the strip waits one block plus its insert latency after the last
     block that waited, counted in frames of blocks: the first request with
     the new slots and the wet delay after it are full; then it rises.

  The hold has a limit, counted in blocks on the engine side:
  `rack::SWITCH_WAIT`, 250 ms of blocks (`rate × 250 ms / block`, at least
  one; 188 blocks at 48 kHz and 64 frames). Past it, or at once when the
  lane answers `Switch::Unavailable` (the host cannot switch now: a scan
  runs, or the rack used up its restarts), the rack stops the hold, the
  strip rises and the rack plays its fallback (the dry signal delayed to
  the declared latency), with `Fallback(Switch)` in the rack report and a
  fallback counted. It keeps asking at each block; when the lane answers
  `Done` it recovers as after a new worker (three valid blocks, then the
  16-frame fade in). Silence is never the end state.

  `Done` means that the workers run exactly that request: the lane numbers
  each new set of slots, and the supervisor answers with the number after
  its last command. While a request waits, the rack does not know which
  slots the worker runs (the host may still apply it), so a carried rack
  asks again with its plan's slots, also when they are the slots that the
  worker had before: a disable reversed before its answer asks for the old
  slots under a new number, and only `Done` for that number settles it. A
  worker that fails a switch is replaced with the new slots
  (`Switch::Fault`, the fallback rules below). A rack with no worker holds
  nothing: it plays its fallback, and a new worker starts with the slots
  asked last. Add, remove and move of a plug-in still change the plug-in
  IDs and start the rack again (section 10, "Make the new rack before the
  old one stops").
- **Window.** `RackSpec::window` is the rack's least worker window, from
  admission: one block period less the schedule bound up to the end of the
  rack's layer, at the admitted worker count (`RackPlan::window`). A
  request that the rack publishes is read no earlier than this time after
  its publication, while the schedule holds. The host's lane sends it as
  the read deadline (section 8.9).
- **Latency.** A rack declares one block plus its reserve (the sum of its
  plug-ins' reserves, the disabled ones included). The compiler compensates it like other FX latency.
  The rack delays the wet output by the reserve minus the latency that the
  plug-ins report, so a change inside the reserve is silent. A report
  above the reserve sends the rack to its fallback (`RackFault::Latency`)
  and tells the operator through the host report; a larger reserve
  (`Edit::SetLatencyReserve`, a recompile) brings it back. Live latency
  changes without a gap are later work.
- **Failure** (Superposition's live rules). A missed read (`Read::Late`)
  closes the rack at once: the abandoned slot cannot be reused. A worker
  fault (`Read::Fault`, `Publish::Fault`) closes it too. A closed rack
  plays its fallback: the dry signal delayed to the declared latency, or
  silence when that is above `DRY_DELAY_CAPACITY` (65 536 frames). It stays
  closed until the host installs a new worker and bank
  (`RackLane::fresh_worker`). Wet audio returns after three valid blocks
  (`WET_RECOVERY_BLOCKS`), with a 16-frame fade in; the cut to the fallback
  is at once. A new rack starts the same way. A fault stays in its rack.
  A rack that ends or opens with a plug-in that comes or goes (the first
  enable, the last disable, a new plug-in) is a change of structure: the
  strip fade covers it.
- **Bypass.** When every enabled plug-in of a rack is bypassed, the rack
  crossfades to its own delayed dry signal over 10 ms (the bypass rule)
  and keeps running. The worker bypasses its slots itself, so the rack
  orders the two: when the bypass turns on, it keeps sending the worker
  the bypass that it had until its crossfade has reached dry, then sends
  the new one; when it turns off, it sends it at once and stays dry for one
  block plus its wet delay (`reserve − latency`), until the worker's
  output of that request plays, then crossfades to wet. A bypass of some
  plug-ins only is the worker's own crossfade of each slot, between the
  plug-in and its input delayed by its latency, over 16 frames
  (Superposition's `SLOT_FADE_FRAMES`): no step, but shorter than 10 ms.
- **Report.** The engine counts misses, worker faults, fallbacks and
  replacements per rack, with the reported latency, the state and the
  runtime kind with its none reason (`EngineControl::racks`,
  `HostReport::racks`). The report also has the
  rack's window (`RackReport::window_ns`), the worker's time for a block
  over the last period (`RackReport::time`: the 99th percentile and the
  largest, claim to completion), and the plug-ins with no imported cost
  (`RackReport::unmeasured`). The host adds the stored costs of the
  enabled plug-ins (`RackReport::costs`) and the time that the rack needs
  with all of them, the learned ones included (`RackReport::need_ns`;
  section 8.9, "Plug-in costs"). Each valid read gives the block's time
  (`Read::Ready::time`); the rack keeps it in a 2 µs histogram on the DSP
  worker (no allocation, no atomic per bucket) and publishes the period's
  two values in one atomic at the end of each period: one second of
  blocks (`rate / block`). A period with no time (a rack in fallback, a
  worker that gives none) publishes none, so the peak falls back after
  one second. The time is one time for the whole rack: the first
  segment's claim to its completion, all plug-ins together. There is no
  split per plug-in.
- **Admission.** `RackRules` holds what the host qualified. After the DSP
  budget, admission refuses (with the plug-ins as objects): a block over
  256 frames (`RackBlock`), more than 64 racks (`Racks`), more than 8
  plug-ins in a rack (`RackPlugins`), a platform that is not qualified at
  the block size (`PluginPlatform`; a mixed rack also needs a mixed-rack
  entry, `RackRules::mixed`, whose floor replaces the platform floors; a
  VM rack needs a windows-vm entry, `RackRules::vm`), a window below
  (segments − 1) × hop margin + the measured floor (`RackWindow`; a VM
  rack has one segment), more Linux worker processes than the cap
  (`PluginWorkers`; one per segment, a run of one platform), more VM racks
  than live VM ports (`VmPorts`; `RackHost::live_vm_ports`, the configured
  ports less the dead ones), and Linux racks when the host has no place
  for the workers (`PluginCores`, `RackRules::worker_cores`: on Linux, no
  plug-in core is set; macOS has no plug-in cores and never refuses for
  this). VM racks need no plug-in core and are not Linux worker
  processes. The window is one block period less the schedule bound up to
  the end of the rack's layer, at the admitted worker count. The hop
  margin is an eighth of a block, at least 100 µs. A rack's insert costs
  two sources (its delays) in the DSP budget.
- **Plug-in cost.** Admission counts plug-in CPU only where the operator
  imported a measured cost. A slot that is off does no processing: it has
  no cost and is not in `unmeasured`. It still has its worker slot: the
  plug-in count of a rack (`RackPlugins`) and the worker count
  (`PluginWorkers`, one per segment) count it. `RackRules::costs` holds the
  imported costs, one for each plug-in class, version, platform, block
  size and rate: the 99th percentile of the worker's time for one block,
  claim to completion, of a rack that held only that plug-in. Admission
  looks a plug-in up under the version that the host runs for the show's
  reference (`RackRules::versions`: the supervisor's catalogue rule, at
  each check, since a scan can change it), else under the show's version.
  A rack needs

  `window ≥ (segments − 1) × hop margin + floor + Σ cost × 1.25`

  else it is refused with `PluginCost` (needed: the whole sum; available:
  the window; objects: the plug-ins with a cost). A rack that fails
  without its costs is `RackWindow`, as before. The statistic is the
  99th percentile, not the largest: the floor was measured with a small
  test plug-in and holds the wake latency and the system's jitter, which
  the largest time of a run holds again, so the largest would count the
  system twice; and one run's largest is one sample. The safety factor
  (`COST_MARGIN_PERCENT`, 125 %) covers the plug-in's spread above its
  99th percentile and other audio than in the measurement, since one late
  block is a miss. A plug-in with no imported cost adds nothing and is
  admitted (product plan decision 4: only a measured cost refuses a show;
  and of the measured costs, only one that the operator imported); the
  rack report lists it in `unmeasured`, and the plug-in page says "not
  measured" unless it has a learned cost. The engine has no file or OS
  code for costs: the host passes them in `RackRules`, as it passes the
  qualification table (section 8.9, "Plug-in costs"). The engine also
  measures a rack that holds one plug-in, after `MEASURE_BLOCKS` (20 000)
  timed blocks (`EngineControl::rack_measurements`): the host keeps that as
  a learned cost, which is advisory and never reaches `RackRules`. 20 000
  blocks put 200 blocks above the percentile, so a few outliers do not set
  it; that is 27 s at 48 kHz and 64 frames.
- **Not covered by the cost.** On macOS the workers are not pinned: they
  share cores with the DSP pool, so a plug-in's time is also time that
  the DSP pool does not have. The DSP budget does not count it, and no
  test here covers that (the tests run on Linux, with the fake worker).
  Linux pins the workers to the plug-in cores, apart from the pool. A
  cost measured with quiet input or other settings can be low for loud
  input or heavier settings; the 25 % margin is the only cover. Blocks
  that miss give no time, so a rack that misses often measures low. A
  rack of more plug-ins gives no cost: its one time cannot be split.
- **Platforms.** `FxKinds` also holds the plug-in platforms that run
  (`FxKinds::with_platform`). A plug-in of another platform is a
  placeholder: it makes no rack, has no latency, passes audio and keeps
  its settings. It is never refused. The host on macOS runs no Windows
  plug-ins, so they are placeholders there.
- **Tests.** `rack::fake::FakeRacks` is an in-process host whose workers
  run inside the wake, so offline renders with racks are deterministic for
  any worker count. It can crash, hang, change its latency, take a time
  for each block (`FakeRack::set_time`: a time over the window is a miss),
  and set the runtime of a rack and the live VM ports. A slot that is off
  passes audio with no gain; a switch applies at once or after a number of
  blocks (`FakeRack::set_switch_wait`; never, at `u32::MAX`), on the
  fake's own clock like the supervisor: the newest request applies after
  its wait also when the engine stops asking. The fake can answer that it
  cannot switch now (`FakeRack::set_switch_unavailable`).

### 5.2 Meters and the analyser

`spec/dsp/base.md` ("Engine meters") gives every meter point. Meter cells
are atomics in the plan; the control thread reads them about every 33 ms
(`METER_INTERVAL`) and sends each client one `MeterFrame` with what its
`Subscribe` asks for. A plan swap starts new cells.

- **Always on**: the strip meters (one peak per channel: up to 12 on a
  surround bus), the gain reduction of each insert whose kind reports one
  (`FxKind::reports_gain_reduction`; not a plug-in) and the cue meter (in
  the cue task, after the cue level).
- **FX detail meters** (`Subscribe::fx`, `FxMeters`): the sample peaks
  before and after an insert, and the kernel's meter values
  (`Kernel::METERS`, `Kernel::meters`; the Meters section of each kind's
  spec). A plug-in insert reads the input and output of its rack. A
  bypassed insert's kernel runs on, so its values describe the kernel, not
  the audio; its gain reduction reads 0. Off, an
  insert costs one relaxed load per block. On, it adds two peak scans of
  the block and a few atomic writes. Kernels track their values in every
  block (at most one comparison or copy per frame), so the calibration
  measures them and admission stays honest. The engine side of the detail
  is not in admission: a view meters one or a few effects.
- **Output meters** (`Subscribe::outputs`): the lead measures each I/O
  output channel after it builds the output block. Off: one relaxed load
  per block.
- **Analyser** (`Subscribe::spectra`, `MeterFrame::spectra`): each client
  asks for at most `CLIENT_SPECTRA` (2) taps, and the engine runs at most
  `SPECTRUM_TAPS` (4) different taps at a time: a strip at a meter tap,
  the cue bus, or the signal into or out of a built-in insert
  (`SpectrumTap::Fx`, `FxSide`; an EQ view asks for both). A racked
  plug-in's insert has no such tap and reads silence. Slots go to taps in
  client order; a tap past the limit gets `Spectrum::refused`
  (`TapLimit`: needed, available) until a slot frees. Clients that ask for
  the same tap share its slot. An insert tap is copied by the strip task
  that runs the insert, before and after `process`; with no slot on it,
  that is one relaxed load of the mask per insert side per block.
  - Real-time side. The control thread asks each plan for a source per
    slot. The lead latches the requests before each block, so a slot has
    one writer per block. The task that owns the source copies its block
    (a stereo tap as the mean of its sides; a surround tap as its fold to
    stereo) into the slot's staging
    buffer; after the block the lead pushes it into the slot's `rtrb` ring
    (`SPECTRUM_RING`, 16 384 samples). A task does not push itself: an
    `rtrb` producer is not `Sync`, and the owner task runs on any worker.
    The rings live in the lead, so a plan swap needs no allocation. No
    FFT, lock or allocation runs on a DSP thread. With no tap, the cost is
    one relaxed load per task and one on the lead per block.
  - Control side. At every tick the control thread drains the rings into
    a history of the latest 16 384 samples at 48 kHz (32 768 at 96 kHz,
    0.34 s). At the meter rate it applies a Hann window `w`, a real FFT
    (`realfft`) and sums the power of the bins in each band:
    `L = 10 log10(4 * sum(|X|^2) / (N * sum(w^2)))` dB, so a sine of peak
    amplitude A whose main lobe lies in the band reads `20 log10(A)`: a
    full-scale sine reads 0 dB. 61 bands, 1/6 octave apart (IEC 61260-1
    base 10): band k (0 to 60) has the centre `1000 * 10^((k - 34) / 20)`
    Hz, 19.95 Hz to 19 953 Hz, and holds the bins within a factor
    `10^(1/40)` of it. From about 90 Hz up a sine reads its level within
    0.05 dB. Lower, a band holds only part of the window's main lobe, so a
    sine reads up to 1.5 dB low, and up to 3 dB low below 30 Hz, where a
    band narrower than a bin reads the nearest bin. A tap that the running
    plan does not have (a removed strip, or no output plays the cue bus)
    reads silence.
- **Metered taps** (`Show::loudness`, `spec/dsp/meters.md`): loudness
  (momentary, short-term, integrated, range), the true peak of each side
  and the correlation of at most 4 strips at a meter tap (`METER_TAPS`,
  `MAX_LOUDNESS_TAPS`). The show names them, so they run while the show
  runs, with no client; a new "Front of house" or "Main only" show meters
  the main bus after its fader. Edits 72 and 73 add or remove a tap and set
  the marks (a loudness target and a true-peak limit, which a view draws;
  the engine enforces neither); they make no plan. `Request::Loudness`
  starts, stops and resets a tap; that state is the engine's, not the
  show's. `Subscribe::loudness` (key 12) sends every tap's meters in each
  frame, `Subscribe::goniometer` (key 13) the 256 thinned pairs of one tap.
  - Real-time side. The analyser pool has 4 more slots, after the spectrum
    slots, in the same mask: the owner task copies its block as
    interleaved (left, right) frames (a mono tap on both sides) into the
    slot's staging buffer, and the lead pushes it into the slot's ring
    (`METER_RING`: about 1 s of stereo frames at 96 kHz) and clears the
    buffer. Each block starts with a header (`METER_HEADER`, 3 values):
    the mark of the request that the lead latched for the block, the width
    that the task copied (0 when no task wrote it) and the frame count. The
    control thread writes the mark with each request, after the source
    (release), and the lead reads it before the sources (acquire), so a
    block never carries a newer mark than its source.
    A tap that the running plan lacks (for example a strip whose plan is
    not installed yet) gets the code of no task, so the slot pushes
    silence and keeps its time; the other slots run on. A full ring drops
    the block and counts its frames (`MeterRx::dropped`); the frame
    reports the count. The rings and the counters live in the lead, so a
    plan swap needs no allocation. The meters cost one copy of the tap per
    block on the DSP side, so they are not in admission or the cost table.
  - Control side (`control/loudness.rs`). At every tick, after the
    parameters, the control thread drains each ring into the slot's meters
    (`lambda_dsp::loudness`, `true_peak`, `correlation`): K-weighting,
    100 ms blocks, gating by histogram so the memory is fixed over a show
    of any length. A tick measures at most `TICK_FRAMES` (4096) frames and
    one block per slot: 8.5 times the audio of a 5 ms tick at 96 kHz, so
    after a stall a slot catches up a full ring in about 25 ticks, and the
    ring bounds how far it can fall behind; a full ring drops blocks and
    counts them. A worst-case tick (4 full rings at 96 kHz) measured
    0.65 ms in a release build (14 November 2026, load average 23 on 12
    cores; 2.7 ms once). The mark is the slot's generation and its running
    bit. A new tap in a slot and a reset take a new generation, so a block
    of an earlier tap is dropped, and a block from before a reset reaches
    M, S and the true-peak history but not I, LRA or the held maximum.
    Start and Stop change the running bit, so each block counts with the
    state that it was latched with: an action takes effect at the first
    block latched after the request, and queued audio is measured as
    before it. A block is measured at the width in its header, so audio
    queued before a width change keeps its width. A slot is keyed by its
    tap and lives in the control state, so its integrated value survives a
    plan swap and a client that subscribes again. Each
    engine of a protected group (section 8.8) meters its own audio: the
    values of the two are not synchronised, a request reaches only the
    engine that gets it, and after a takeover the new engine's integrated
    value is the one it measured, not the old engine's. The Qubit role has
    no such meters: its capabilities leave out key 20, and the show keeps
    its taps.
- **Determinism**: meters only read audio. The render is bit-identical
  with every meter, the analyser and the metered taps on or off, for any
  worker count (`engine_golden`).
- `Capabilities::meters` (`MeterSupport`) says which of these an engine
  sends. The Qubit role sends none of them, so the field is absent.

## 6. Identity and persistence

- Every model object has a stable 128-bit ID (UUIDv7). Names and order are
  separate from IDs, and so is the width of a strip: `Edit::SetWidth`
  changes a channel or a bus between mono and stereo, and the strip and
  its FX instances keep their IDs, values and places in scenes, safes, the
  MIDI map and the layers. To mono, a channel's stereo-only values go back
  to their defaults and every reference to them goes (scene bodies keep
  theirs, and a recall skips them). The patch does not
  move: the show must validate at the new width.
- Layers (`Layers`, key 16) are the operator's pages of strips for
  surfaces, as on a console: each layer is a row of columns that hold a
  strip, a DCA group, a mute group or nothing (`LayerItem`; its channel
  and bus codes are those of `StripRef`, so a layer of strips encodes as
  before), and the layer size (8, 12 or 16) says how many a surface shows.
  No engine runs them; every engine keeps them with the show, so every UI
  on that engine sees the same layers. A removed strip or group leaves its
  columns empty. `Layers::main` (key 2, absent for the automatic section
  of every main bus and the cue column) is the operator's main section:
  1 to 4 columns, each once, of a strip, Cue or Mix (the surface's mixed
  bus, or the first main bus without a bus mix; `MainColumn`). A removed
  strip leaves it, and an empty section is absent. Layer edits need no new
  DSP plan.
- Soft keys (`Show::soft_keys`, key 20, at most 24, absent while empty)
  are the operator's own keys for a show: a stable ID (`SoftKeyId`), a
  label, an optional colour and one `SoftKeyAction`: a MIDI map action as
  one trigger (toggle, set to, recall, scene step; not `SetParam`), clear
  solo, all channels to source A or those with a B patch to B, or the
  surface actions Mix, Spill and Lock (the surface lock of the UI), the
  virtual soundcheck, and Tap tempo. For Tap tempo (action 7) the surface
  times the presses with a `TapEstimator`: the mean of the last four gaps
  at most, to 0.1 BPM, clamped to the Delay's 30 to 300 BPM. A gap under
  0.15 s is a bounce and does not count; a gap over 2.5 s starts a new
  count. From the second tap of a count, one `Request::Set` puts
  `tempo_bpm` of every Delay of the show on the tempo
  (`Show::tempo_sets`). As for layers, no engine runs them; every engine keeps them with the
  show, and a UI turns a press into a request or a change of its own state.
  `PutSoftKey`, `RemoveSoftKey` and `MoveSoftKey` need no new DSP plan. A
  removed object removes the keys that name it, as it removes MIDI
  bindings.
- DCA groups (key 17, at most 24) and mute groups (key 18, at most 16)
  have stable IDs (`DcaId`, `MuteGroupId`; `GroupRef` names either). A
  group's members are strips, each at most once; a strip may be in several
  groups. Membership is structure: edits change it (`SetMember`), and so
  does a recall of a scene whose scope holds the Membership group (see
  "Names and membership in scenes" below). The DCA fader and mute and the mute group switch are
  parameters in the Groups scene group (`ParamGroup::Groups`). They belong
  to no strip, so only a scope rule for every strip holds them, in a
  scene's scope and in the recall safes. A removed strip leaves every
  group; a removed group takes its MIDI bindings and its layer columns
  with it (scene bodies keep its values; a recall skips them, see
  "Scenes by reference"). `Show::muted_by` lists the groups that mute a
  strip, for clients.
- Gangs (`Gang`, show key 26, at most 16, `lambda_model::gang`) link
  chosen controls of channels, as the gangs of a console: a stable ID
  (`GangId`), a name, a colour, the member channels, the links
  (`LinkSet`: Fader, Mute, Pan, Sends, Processing, Input; a new gang links fader
  and mute) and a suspend switch. A channel is in at most one gang
  (`ModelError::GangMember`). Gangs hold channels only: a bus gang would
  let a mix client's set of its own bus fan out to buses it may not
  change, and the engine cannot refuse that, because the server checks a
  client's access on its own side and the hub passes the engine no access
  (a bus gang needs the access, or a full-access flag, on each request
  that the hub carries). Gangs are structure (`PutGang`, `RemoveGang`, no plan); scenes
  never store them, since a scene recall does not link (below), and a
  gang that a scene could change under a running ramp would make the
  next move link other strips than the operator sees. A removed channel
  leaves its gang.
  - Where the link applies: on the engine, in one place. The sets of a
    `Set` or `Changes` request take the sets that they fan out
    (`Show::gang_sets`) before the solo rule, and commit with them in one
    delta (`Change::Sets`, or `Change::Combined` for `Changes`), so every client, MIDI, OSC and the Mackie surface
    get the same link, and a client replays the committed sets as they
    are. Only a request fans out: a scene recall, its undo, a recall's
    end switches, a followed change and the engine's own sets commit as
    they are, so a recalled value never fans out a second time. A set
    that fanned out does not fan out again, and a member that the request
    sets itself keeps that value, so there is no loop.
  - The rules: the fader and each send level move by the same change in
    dB (`linked_level`): each member keeps its offset, stops at +10 dB
    (where it loses its offset) and goes to Off under -80 dB
    (`LINK_FLOOR_DB`); a move to Off takes every member to Off, and a
    move from Off moves only the members at Off, to the new level. This
    is also the rule of a multi-selection move in the UI. Pan, trim and
    alignment delay move by the same change and stop at each end of their
    range; a relative move needs the known values of both channels, and a
    set that does not change its value moves no member. Mute,
    polarity and send on copy the new state. Processing copies an FX
    parameter, an FX bypass or a plug-in value to the FX at the same
    insert position of each member that has the same kind (and, for a
    plug-in, the same plug-in) there, also a plug-in value that the show
    does not hold yet on the member. Input links trim, delay and
    polarity. A send
    links to the member's send into the same bus; a member with no such
    send gets none. A value that is already current is left out, and a
    member's set takes the ramp of the moved set.
  - Access: a fanned set names the same bus as the moved set (a send) or
    a channel control (which only full access sets), so a client may make
    every set of a fan-out when it may make the moved set; the bridge's
    check of the request (`Access::allows`) holds for every member.
  - To move one member alone, the operator suspends the gang (one switch,
    shared by every client and surface) and turns it on again after.
- A scope rule (`ScopeRule`) selects every strip, listed strips, or one FX
  instance (`StripSet::Fx`, `[2, fx-id]`). An FX rule decides for its
  instance before the strip rules: with the Inserts group the scope holds
  the instance's bypass, parameters and plug-in values; with no group it
  holds none of them, whatever the strip rules say. So one rule puts one
  instance in or out of a scene's scope, and in the recall safes one rule
  makes one instance safe from every recall (or not safe in a strip whose
  inserts are safe). A scope names an instance in at most one rule, with
  no other group (`ModelError::FxRule`, 58). The rule follows the
  instance when it moves; removing the instance removes the rule. The
  edits are the usual ones: `SetSafes` and the scene's scope.
- `Edit::UpdateFxInScenes { fx, scenes }` copies the current values of one
  instance (the set that an FX rule holds) into the listed scenes, or into
  every scene that is not locked when the list is empty: a capture of that
  FX rule (below, "Capture"), on the control thread, as part of a
  transaction. The engine commits it as the `PutScene` edits of its result
  (`Show::update_fx_edits`, computed from the show before the change), so
  no client and no follower needs a body to apply the delta. A named
  locked scene refuses the whole edit (`SceneLocked`); with the empty list
  a locked scene is skipped. The edit stays for clients that send it; the
  UI's Update in scenes… sends `SceneRequest::Capture` with the FX rule,
  which runs on the storage thread.
- **What a scene stores** (B1, 25 November 2026). Store, Update and
  Capture store only the groups that their scope (or part) holds, so a
  group that a scope gains later holds no values: the scene recalls
  nothing there until a capture stores them. The head says, with no body,
  which groups of which strips the body holds (`Scene::stored`, key 13,
  `Stored`): the union of the scopes of its captures. A rule for every
  strip covers the strips of the show at the capture; `AddChannel` and
  `AddBus` add the new strip to `Stored::added` of each scene with such a
  rule, so a strip added later holds none of those groups. A strip removal
  prunes the record as it prunes scopes. A scene from before the record
  has none (the key is absent), and its scope stands in; the first scope
  change keeps the old scope as the record. So the scope editor shows, for
  each group of each strip, one of three states: in scope with stored
  values (it recalls them), in scope with nothing stored (it recalls
  nothing), and stored but not in scope (kept, not recalled). Update keeps
  its meaning: it stores every group of the scope again, and the record
  becomes the scope.
- **Capture** (`SceneRequest::Capture`, a `SceneCapture`: a part of the
  mix as a `RecallScope`, a `SceneSet` and an optional reference scene)
  stores the current values of the part into the scenes of the set and
  keeps every value that the part does not name (`lambda_model::Capture`).
  In each body the part's values, names, groups and preamps replace the
  old ones, and a body that did not hold them gets them at their place in
  capture order, so each parameter stays at most once and in order. The
  record of what the scene stores gains the part. With a reference scene
  it is *relative* (the Avantis relative update): each level of the part
  (fader, send level, DCA fader) that a body holds moves by its change
  since the reference scene's value, in dB, within its range; a level that
  is off (-inf) now or in the reference, or that the reference does not
  hold, changes nowhere, an off level stays off, a body that does not hold
  a level does not get it, and nothing else changes. A set that lists
  scenes refuses a locked one (`SceneLocked`); a range of numbers or every
  scene skips them. A capture does not change a scope. The Scenes screen
  uses it for Capture of a column or a row (one scene), Update across
  scenes (a range) and Update FX in scenes (an FX rule).
- A capture reads and writes one body per scene, which across 500 full
  scenes took 0.5 s on the control thread. So the control thread takes
  what it needs from the show (`Capture::new`: the current values of the
  part, and the bodies and tables of the scenes by reference, no copy) and
  gives it to the storage thread as a job (`control/scene_jobs.rs`, the
  pattern of Save in `show_jobs.rs`). In a later tick it keeps the new
  bodies and commits the new heads as one change; then it answers. A
  scene whose body, record or lock changed meanwhile, or that went, makes
  the whole capture `Stale`: nothing changes. Each head keeps every other
  change of its scene meanwhile (a rename, notes). A capture has no undo:
  the UI asks for a second click that names how many scenes change. With
  no storage thread, or for a request with no request ID, it runs at once.
- **Copy scope** (`SceneRequest::CopyScope { from, to }`) gives each scene
  of the set the scope of `from`, as `PutScene` edits; `from` and every
  locked scene are skipped. Bodies do not change, so each scene keeps its
  record of what it stores, and a group that it gains shows as in scope
  with nothing stored.
- **Cue lists** (show key 29, `CueList`, at most 16 lists of 1000 cues)
  are named, ordered lists of cues; a cue (`ListCue`, with a stable ID
  unique in the show) names a scene, with an optional cue number as the
  operator writes it (`12.5`) and name. A scene can be in several lists
  and more than once in one. `Edit::PutCueList` and `Edit::RemoveCueList`
  change them, with no plan; removing a scene removes its cues. One list
  can be active (`ScenePointers::list`, key 3), with the next cue (key 4)
  and the last recalled cue (key 5). `ScenePointers::next` is always the
  scene of the next cue, so every surface that shows or sends the next
  scene (the top bar, soft keys, MIDI, OSC, the Mackie surface) needs no
  list and keeps its meaning. What Go will do has one identity that every
  surface shows and sends (`lambda_protocol::guarded_go`): with a list
  active, the list, its next cue and that cue's scene
  (`SceneRequest::GoCue`); with none, the next scene (`Go` with its ID).
  With a list active the next scene is the next cue's scene, in one place
  (`Show::next_scene`): validation refuses pointers whose `next` differs
  (`CuePointers`), and a document whose pointers differ loads with them
  made true (`decode_show`). The engine refuses a guarded Go that names
  anything else (`NotNext`), also a scene ID while a list is active, so a
  stale Go cannot pass for the other cue of a scene that a list holds
  twice, nor for a cue that a list edit pointed at another scene since the
  operator saw it (a cue keeps its ID when its scene changes; the guard's
  scene catches it, and the UI changes a cue's scene only by Remove and
  Add) (`lambda_protocol::go_scene`, the one check of the
  engine and the fake). MIDI, OSC and a soft key or Mackie key with no
  display send `Go` with no guard and recall what is next. With a list
  active, Go recalls the next cue and makes the cue after it next; Next and Previous move along the list
  (as along numbers: from none to the first or the last, past the last to
  none, Previous stays on the first); `SetNext(scene)` takes the first cue
  of the scene after the last cue, else its first cue, and fails
  `NotInList` when the list does not hold it; `SetNextCue` names a cue. A
  `Recall` of a scene in the list moves there the same way; a recall of a
  scene that the list does not hold leaves the next cue, so a fix-up
  scene does not break the order. `ActivateList(Some)` starts at the
  first cue; `ActivateList(None)` makes the scene after the last scene
  next, and Go follows numbers again. An edit of the active list keeps the
  pointers true (`Show::fix_cue_pointers`): when the next cue goes, the
  cue that followed it (the first one that is still there) is next; after
  the last cue there is none; a list that becomes empty stays active with
  nothing next, so Go recalls nothing; a last cue that goes is none; a
  moved cue stays next; and when the active list goes, scene numbers lead
  again from the last scene. With a list active, `pointers.next` is always
  the scene of the next cue, or none. The undo record keeps the pointers
  with their cues. A show without key 29 and
  without pointer keys 3 to 5 loads unchanged.
- **Scene actions** (`Scene::actions`, key 14): soft key actions
  that run with a recall of the scene and commit in the recall's own
  change, at its start. Each action's target first leaves the scene's own
  start and end values (and the undo record); then the actions run in
  order (`Show::scene_action_sets`) on the show before the recall with the
  scene's start values, so one changes the commit where it differs from
  the show before, and get the gang fan-out and the solo rule that a
  client's set gets. So an action's value takes the place of the scene's
  value for its target, at the start, and a cut scene stored with a
  microphone open and the action "mute it" never sounds the microphone,
  and a recall stays one revision. They are a small
  program with one meaning. Each sets a state (`lambda_model::scene_can_run`):
  a set to a value that is not a number (a switch or a mute on or off, a
  source side, a tap, a solo; the rules of the MIDI map), clear every
  solo, or every channel to source A or B
  (`Show::all_to`, the function of every surface; no source while the
  virtual soundcheck is on, as for a recall). An action never sets a
  level: a scene stores levels itself, in its scope and with its ramp, so
  validation refuses a number action and a show of an earlier build loads
  without it. Nor does an action turn on a live switch that only a holder
  may keep on (`lambda_model::needs_holder`: talkback, which opens a
  microphone; the signal generator, which plays a tone; arming solo in
  place, which mutes the mix); a cue bus's Dim and Mono are actions. An action changes no
  recall-safe control: its set, its gang fan-out and its solo rule skip a
  safe target, as the scene's own values do. What an action sets is the
  scene's: no client holds that solo after the recall, so a disconnect
  does not release it. They run in order against
  the show as the earlier ones left it (a staged copy), so "all to A" after
  "Vox to B" puts Vox on A, and a later set of a target takes the place of
  an earlier one. A scene holds at most one action for each target
  (`lambda_model::action_target`: a parameter, every solo, every source):
  validation refuses a second, and the editor replaces the first. An
  action whose value holds already changes nothing, so a second recall of
  the scene gives the same show (a property test over every order of the
  kinds). A toggle flips on each recall, so validation refuses it. A show
  of an earlier build loads without a toggle (it names no state to set)
  and with the last action of each target, as a recall ran them
  (`decode_show`). A scene recall or step cannot be an action (no loop),
  nor a key of a surface (mix, spill, lock: the engine has no surface),
  nor soundcheck. Undo neither runs nor takes back actions: they are not
  in its record. An engine that follows applies the recall's change as it
  came, so each runs once. When the engine refuses the change, the recall
  and its actions are refused together.
- **MIDI and OSC after recall** (`Scene::sends`, key 15; with the actions
  at most 8): a MIDI program change, control change or note on, on a MIDI
  output of the host settings by name, or an OSC message (an address and
  integer, float or string arguments) to an OSC target of the show by name
  (`Show::osc_targets`, show key 30, `Edit::SetOscTargets`: a name, an IP
  address and a UDP port; at most 16). After the commit of a recall, the
  engine in control queues the scene's sends, each complete at the
  commit: a MIDI message with its output name, an OSC message with its
  target's address and port as the show had them then
  (`EngineControl::take_scene_sends`, `QueuedSend`), so an edit after the
  commit cannot redirect it. The host's control thread sends each once in
  its pass, after the redundancy role's pass and only while this engine is
  in control (`crates/lambda-host/src/scene_sends.rs`: MIDI through the
  MIDI worker that holds the output ports, OSC on one UDP socket). An Undo
  and an engine that follows queue none, so after a takeover only the new
  engine in control sends; what a hand-over or a takeover in the same pass
  left in the queue is dropped, and the recall fault says so ("2 messages
  of scene 12 were not sent: this engine gave up control"). The queue
  holds the sends of 64 recalls; a 65th drops the oldest, and the recall
  fault names it the same way ("2 messages of scene 12 were not sent: too
  many recalls waited", with the scene's number at its recall, also when
  the scene is gone since, counted by scene and number). One rule holds
  for every writer of the recall fault (the drops, each scene's failed
  sends "scene 13: MIDI to Lights: ...", a ramp end that did not apply):
  it joins the fault that the host has not reported yet, and replaces one
  that the host report already holds (`EngineControl::publish_recall_fault`,
  at the host's status check). A show load or a new show keeps the queue: each send is
  complete, and its recall committed. An engine that follows queues
  nothing, so a snapshot install loses none. A session restart starts a
  new engine without the queue and without the recall fault: what the old
  engine queued in its last pass is not sent. A port that
  the settings do not name or that is not open, or a target that was gone
  at the commit, does not stop the recall: the host gives the engine its
  words (`EngineControl::note_unsent`), and the recall fault holds them
  (key 2) until the next recall. `HostRequest::SendNow` sends one message
  at once, for the editor's "Send now", resolved against the show then;
  full access only, and only on the engine in control
  (`Failed(NotInControl)` on one that follows).
- Scenes (show key 11) store values, never structure that needs a plan
  (the names and the membership below are structure that needs none), in
  their bodies (see "Scenes by reference"). A scene has notes
  (key 6) and a lock (key 7), each left out of the document at its
  default. A locked scene keeps its scope and its body and cannot be
  removed (`ModelError::SceneLocked`); its name, number, ramp, notes and
  lock still change, and it recalls as usual.
- For a plug-in, a scene stores the bypass and each parameter value that
  the show holds (`PluginFx::values`): every value that Lambda or the
  plug-in's window set, and, once the plug-in ran, the value of each
  writable, visible parameter (section 5.1, "Live state"). It never
  stores the plug-in's state blob, the latency reserve, read-only or
  hidden parameters, or a value that the show did not know at capture (a
  plug-in that never ran in this show, or a scene stored before this
  rule): such a scene leaves that parameter alone, and
  `UpdateFxInScenes` adds the current values. A value that the show does
  not hold is unknown (`Show::known_value`), never 0.0: a recall sets a
  stored value with no ramp from it, and the undo record leaves it out.
- Recall timing. Continuous values ramp over the scene's ramp time from
  the start. A switch that closes a path (a strip or DCA mute or a mute
  group that turns on, a send that turns off) changes at the start, and
  one that opens a path changes at the end, so no path sounds during the
  ramp that neither scene has open. The one exception is a fade: when a
  ramped recall moves the acting level of the path (in dB) toward the
  switch's side, up for a path that opens and down for one that closes,
  the switch changes at the other end, so the ramp is heard: a fade-in
  unmutes at the start and a fade-out mutes at the end. The acting level
  of a strip mute is the strip's fader plus the faders of the DCAs that
  hold the strip, of a DCA mute its fader, and of a send its level plus
  the fader of its bus; a mute group has no level. The rule
  (`Show::plan_recall`) compares the level before the recall with the
  level after it, with the membership after it: so an unmute whose DCA
  fades up opens at the start, and a strip whose own fader goes up while
  its DCA goes down further fades down. Every other discrete value (send
  tap, source A/B, polarity, insert bypass) changes at the end.
- A recall is one change. The engine plans it (the values against the
  show with each running ramp at its value now), then checks, admits and
  commits its preamp, name and membership edits, its pointers and the
  sets of its start as one revision (`Change::Combined`, the path of
  `Request::Changes`); then it keeps the undo record. A tap change that
  moves the alignment needs a new plan (section 5, "Pre-fader point");
  a ramped recall whose end holds one admits the show after its end at
  the start. A recall that the engine refuses (the message guard, or a
  plan that does not fit) changes nothing: no value, pointer, ramp, glide
  or waiting switch, and no undo record.
- The end of a ramped recall applies what still holds, in a `Change::Sets`
  delta. A value whose object is gone is dropped. The values that need no
  new plan go apart from the tap changes that need one, so a refused plan
  keeps the others. A value that the show no longer accepts, or a tap
  change whose plan no longer fits (the show changed during the ramp),
  stays as it is, and the host report names the scene and those values
  (`HostReport::recall`, key 81) until a recall after the host showed it,
  its undo or a show load (a fault that the host has not shown yet stays,
  and a new one joins it); the UI shows it as a notice. Such a scene is still *recalled*: the
  pointers name it as the last scene, its undo record holds, and Go goes
  on after it. Only the values that the notice names did not change.
- Names and membership in scenes. Two scope groups are of each strip:
  Names (`ParamGroup::Names`, code 7: the strip's name and colour, body
  key 3, `NameSetting`) and Membership (`ParamGroup::Membership`, code 8:
  every DCA and mute group that holds the strip, body key 4,
  `MemberSetting`). The `group-set` mask grew from 7 to 9 bits; an old
  mask has neither bit and decodes unchanged, so every scene and every
  safes rule from before them holds neither, and recalls as before. A new
  scene's scope (`RecallScope::everything`, `GroupSet::VALUES`) holds
  neither either; the operator turns them on in the scope editor. Capture,
  Update and the lock treat them as `values`. A recall plans them as edits
  (`Show::plan_name_recall`: `RenameStrip` and `SetColour`;
  `Show::plan_member_recall`: `SetMember`, which also takes the strip out
  of each group of the show that the scene does not name; a group that is
  gone is skipped) and commits them with the preamp edits, the pointers
  and the values of the start, as one change. None of them needs a new
  plan (section 8.2, "Groups"). A recall safe of
  Names or Membership keeps that strip's name, colour or groups. The undo
  record keeps each changed strip's name and colour and its groups as
  they were, and Undo recalls them with a scope of every group
  (`RecallScope::whole`). A recalled rename reaches clients as a remote
  rename does: a name field that an operator types in keeps its draft,
  and the operator's commit after it goes as after any other remote edit.
- Membership timing. A recall commits the membership edits at the start,
  in its one change, so the show and every client have the new groups at
  once, and its values act on the new groups: a strip that leaves a mute
  group that the recall turns on stays open. On the engine
  each strip whose groups change *glides*: its fader target moves from its
  acting fader just before the recall (its own fader and its old DCA
  faders) to its new acting fader (its own fader and its new DCA faders,
  each as it ramps) over the scene's ramp time. So a strip that leaves a
  DCA at -10 dB, or joins one, does not jump. A cut (ramp 0) changes at
  once, and ends the glide and hold of each strip that it sets. The
  operator's hand wins: a client's committed set (after gang fan-out; a
  typed value, a surface, MIDI or OSC) of a strip's fader, or of the fader
  of a DCA that holds it, ends that strip's glide at once on both engines
  (`Glides::end_faders`, in the commit beside the hold rule); its mute hold
  stays, and an operator's DCA membership edit of the strip ends its glide
  the same way. A glide belongs to the recall that started it: a later
  ramped recall that sets the strip's level starts it again from where it
  is, over its own ramp, so it ends with that ramp and steps nothing. A
  new glide of the strip starts from where the old one is; a show load
  ends every glide.
- Mute holds. The membership edits apply at the start, but a group or DCA
  mute that turns off waits for the end, so the show during a ramp can
  mute a strip that is open before and after (it joins a group that turns
  off) or open one that is muted before and after. The invariant: for
  every strip, if its acting mute (`Show::mutes`) is the same before and
  after the recall, it keeps that mute at every moment of the ramp,
  whatever the order of its membership edits and its own, group and DCA
  switches, with or without a fade. `Show::mute_holds` gives the strips
  that need it, from the show before, the membership edits and the start
  and end sets, and the engine holds their mute target for the ramp
  (`groups::Glides`). A strip that opens stays muted to the end when only
  its new membership opens it, as a switch that opens a path, and opens at
  the start when a fade opens it; a strip that closes follows the timing
  rule. A new recall ends the holds of an earlier one and starts from what
  they kept. One rule ends a hold, after each commit on every engine
  (`Glides::end_changed`, in `EngineControl::commit`): the hold ends when
  the committed change, as it committed (after gang fan-out, from any
  sender: a client, the engine itself, a scene action, the engine in
  control), altered what mutes the strip (`Show::mutes`: its own mute, a
  muting DCA or mute group, solo in place), compared with what muted it
  at the commit that started the hold. So a request that does not commit
  (invalid, stale, refused) ends no hold, a ganged mate's mute, a removed
  group, a solo-safe change or a scene action's mute acts at once, and a
  Cue level or a fader does not end a hold. Both engines of a pair run the
  same rule on the same commits, so they hold the same strips.
- The acting state of a recall (the running ramps, the glides and the
  holds) has one writer (`EngineControl::write_acting`): it puts the ramps'
  values on the show that a new plan starts from and gives the plan values
  of each ramping target and of each gliding or holding strip. Every plan
  that installs starts from them (`admit`): for each structural edit during
  a ramp, and for a whole show. A whole show (a load, a new show, a
  follower's snapshot, a `Change::Show` such as Save as) installs with its
  acting state as one value (`install_show`): the ramps, glides, holds,
  recall ends, undo record and talkback holder of the show before go out
  before the plan is built, the incoming ones come in (the engine in
  control's recall state for a follower, none for a load or a new show),
  and a refusal puts the outgoing ones back. So the plan plays the incoming
  show's held and gliding values from its first block, and nothing of the
  show before reaches it.
- Scene pointers (`ScenePointers`, show key 19) name the last recalled
  scene and the next scene. With no active cue list (above), scenes are in
  the order of their numbers: `Recall` and `Go` (a recall of the next
  scene) make the scene the last scene and the scene after it the next
  scene; past the last scene there is none. Next, Previous and SetNext
  move only the next scene. The engine commits each pointer change as one
  `Edit::SetScenePointers` with no new plan, so every client sees it and
  autosave keeps it. Every recall commits its pointers, also when they
  stay, so a client sees each recall and when its ramp starts. As every
  `Change::Edits`, it makes a transaction with an older base stale. A
  removed scene leaves no pointer to it.
- Undo of a recall: the engine keeps one undo record in memory: the show's
  value of each parameter that the last recall set, as it was just before
  it (a running ramp counts as its target), the preamp values, names and
  groups that it changed, the pointers before it and the
  scene's ramp time. `SceneRequest::Undo` recalls those values over that
  ramp time (the recall safes apply, as to every recall) and puts the
  pointers back, as one change on the path of a recall, then drops the
  record. A refused Undo keeps it. Values that the operator changed
  after the recall go back too. A new recall replaces the record. A show
  load, a new show, an engine restart and an edit that removes an object
  that the record names (the object of a stored value, or a scene of its
  pointers) drop it. The pointers' `undo` flag tells clients that a record
  exists: the engine clears it in a show that it loads or starts with, and
  in the same commit as an edit that drops the record. MIDI and OSC
  recalls are scene requests to the engine, so they set the pointers and
  the record too. The record is not in the show; an engine that follows in
  a protected group gets it with the recall's delta (section 8.8,
  "Recalls"), so Undo works after a takeover.
- The show document and every protocol message are CBOR (`minicbor`, integer
  map keys, deterministic encoding). `spec/protocol.cddl` is the schema.
- **Scenes by reference** (25 November 2026). A scene is a head (`Scene`:
  ID, number, name, ramp, scope, notes, lock, and `SceneCounts`: how many
  values, preamps, names and members its body holds) and a body
  (`SceneContent`) by reference (`Scene::body`, a `StateRef`: SHA-256 and
  size). Before, a scene held its values inline, and the snapshot rule of
  the message guard (one message, 1 MiB) let a show of 128 channels and
  48 buses hold no full scene at all, and one of 48 channels and 16 buses
  four. Snapshots and deltas hold heads only; the engine keeps the bodies
  in its store by hash (`store::States`, the store of plug-in states).
  The other design, a chunked snapshot, would send every body to every
  client at each connect, and a show that does not fit one message would
  still not fit the history of deltas; a list needs only the heads.
  - A body (CBOR `scene-body`) holds one value for each target of a
    *target table* (`scene-targets`, `[* param-ref]`), a second item by
    reference, and the preamps, names and members. Scenes of the same
    scope and structure share one table, so a full body of that show is
    about 130 KiB and its table, 1.1 MiB, is stored once.
  - Who reads a body: a recall, a capture (Capture, Update across scenes,
    Update FX in scenes), the check of a body
    that a client names, Save, the autosave and the engine that follows.
    A UI list needs only the head: the Scenes screen shows the counts; the
    scope editor reads the head's record of what the body stores, and the
    scene pickers read the head. A client
    that needs a body fetches it, then its table, by hash in 64 KiB chunks
    (`GetState`, `Response::StateChunk`, the path of every state by
    reference), and reads it with `SceneReader` (docs/remote-control.md).
  - Bodies are made only by the engine (Store, Update, a capture) or come in a show document. A client's `PutScene` (rename,
    notes, lock, Duplicate) names a body that the engine has, with its
    counts; the engine checks such a body (`SceneReader::checked`: it
    decodes, the counts match, each target once and with a scene group,
    each strip's name and groups once, each preamp once with its gain in
    range), else the edit fails (`SceneData`, or `StateNotFound`).
  - Edits that remove an object (a strip, an FX instance, a group, a
    preamp, a channel's position values, a stereo value at mono) do not
    rewrite bodies: a body may name objects that the show no longer has,
    and a recall skips such a value, as it skips a value whose range
    changed (`Show::plan_recall` checks each target against the show).
    The scope of a scene is in its head and is pruned as before. So such
    an edit costs no body on the wire and no long stall: a strip removal
    on a show of 128 channels, 48 buses and 500 full scenes takes about
    30 ms on the control thread, mostly its new plan. A body validates
    when it comes, not against later edits; Store and Update capture a new
    body. IDs are never used again, so a stale value never names a new
    object.
  - The *document form* (show files, uploads, downloads, exports) holds
    every body and table once in the show's scene data (`Show::scene_data`,
    show key 27, `[* bstr]`); the *wire form* holds none. `load_show`
    checks the scene data (`Show::check_scene_data`: each scene's body and
    table, at most 128 MiB together) and drops items that no scene names.
  - Format 1 documents held each scene's body inline (scene keys 5 and 8
    to 10). They load unchanged: they decode as the current show, whose
    scene decoder skips those keys, and `decode_show` reads the inline
    bodies and writes them to the scene data. The format version is 2.
  - The engine that follows fetches each body and its table before it
    applies the change that names them, as it fetches states
    (`EngineControl::missing_states`; the table is known once the body is
    there, so it asks again): a missing body is `NotReady::States`.
  - One function counts the scene data (`lambda_model::scene_data_names`):
    each body and each table once, so scenes that share a table count it
    once. A show document, the engine in control and the engine that
    follows use it, so a show that one admits never passes the budget on
    another.
  - Limits: at most 1000 scenes (`MAX_SCENES`, `TooManyScenes`); one body
    or table at most 16 MiB (`MAX_SCENE_DATA_BYTES`); the scene data of a
    show at most 128 MiB, each item once (`MAX_SHOW_SCENE_BYTES`,
    `SceneDataSize`): about 900 full scenes of 128 channels and 48 buses,
    and 1000 of any smaller show. The snapshot of that show with 500
    scenes is 298 KB (539 KB at its wide length), so the message guard
    has room for every head. The UI says which limit a Store reached.
  - Measured (release build, a show of 128 mono channels with the
    Standard template and 48 buses, every channel sending to every bus,
    500 full-scope scenes): a store 11 ms, an update 11 ms, a recall
    25 ms, an undo of a recall 5 ms, a duplicate (client `PutScene`)
    9 ms, a strip removal 29 ms, Update FX in all 500 scenes 0.5 s (on
    the storage thread since 25 November 2026: a capture), a subscribe with
    its snapshot under 1 ms; a whole document is 68 MB and loads in
    0.26 s.
- **Plug-in states by reference.** A plug-in's state (`PluginFx::state`,
  a `PluginState`) is identified by the SHA-256 of its bytes and its size
  (`StateRef`). It has two encodings, and only states differ between them:
  - The *document form* holds the bytes (a bstr). Show files, downloaded
    and uploaded shows and preset files are in this form, so a show file
    stays complete. Every document from before this rule is in it, so old
    shows load unchanged, with no migration.
  - The *wire form* holds the reference (`state-ref`). Snapshots, deltas,
    edits and presets in messages are in this form, so a snapshot stays
    small whatever the states weigh.
  - No state is an empty bstr in both forms. A decoded bstr has its bytes
    attached; two states are equal when they name the same bytes.

  The engine's running show is always in the wire form; the engine keeps
  the bytes by hash in its state store (`store::States`). A state is
  *kept* while the show names it, and also while a change on its way names
  it: a show that loads or starts, an edit, a state that a plug-in saved,
  a state that the engine that follows fetched for a change (section 8.8).
  A kept state is never dropped, so a show whose states pass the recent
  bound loads, starts and is followed whole. Every other state is
  *recent*, up to 64 MiB (`RECENT_STATE_BYTES`: uploads that no edit named
  yet, states of presets that a client read, states that an edit
  replaced), oldest dropped first. After each commit, and after a change
  that did not commit, the store sorts them again (`States::retain`). It
  attaches the bytes for a show file (autosave, Save, Save As), for the
  plan (a rack opens with them), for a preset file and for the engine of a
  new session (`EngineControl::document`). No show file is written with a
  state whose bytes are missing: autosave counts a failure and keeps the
  last good file, and Save and Save As fail with `StateNotFound`. A
  reference names bytes by hash *and* size everywhere the engine takes
  one; a reference with the right hash and another size names nothing. A
  client sends a new state up in
  64 KiB chunks (`PluginRequest::PutState`), gets its reference
  (`Response::PluginState`) and names it in an edit; it fetches one by
  hash in chunks (`GetState`, `Response::StateChunk`). This is the one
  path for every size: a client edit or preset save that carries bytes
  fails with `Unsupported`, and one that names a state that the engine
  does not have fails with `StateNotFound`. A show upload holds its
  states' bytes or names states that the engine has; the stored file gets
  the bytes, and a state that the engine does not have fails the upload
  with `StateNotFound`. A UI never moves state bytes:
  copy and paste of an FX, Paste settings and preset recall name states
  that the engine has; a preset read puts its states in the store, a
  preset save takes them from it, and a show download and upload are
  documents. A paste or recall of a state that the store has dropped fails
  with `StateNotFound`.
- Limits: one state at most 16 MiB (`MAX_PLUGIN_STATE_BYTES`); the
  states of one show at most 120 MiB together, each counted once for each
  instance that holds it, as the document holds it (`MAX_SHOW_STATE_BYTES`,
  `ModelError::ShowStateSize`); the scene data at most 128 MiB (above); a
  show document at most 256 MiB (`MAX_SHOW_BYTES`: the states, the scene
  data and a wire form that fits one message),
  for a file, an upload and a download, so a show that validates always
  fits its file. Every free text (the show's name, strip, scene, template,
  group and stream names, scene notes, soft key labels, the local clock
  device, a plug-in's name, vendor and version) is at most 4 KiB
  (`MAX_TEXT_BYTES`, `ModelError::TextSize`). Partial uploads of all
  clients hold at most 288 MiB together by their declared totals
  (`UPLOAD_BYTES`, `Failure::UploadBusy`), one show and one state upload
  per client, and an upload with no chunk for 30 s expires
  (`UPLOAD_EXPIRY`, `Failure::UploadExpired`). Why these figures: large
  plug-ins (samplers, convolution, multi-instrument hosts) save states of a
  few MiB, and a live show holds a few of them; a theatre show holds a
  few hundred scenes. The bounds keep the engine's memory for states and
  scene data under about 1 GiB at worst (the show's 248, a show on its
  way 248, the recent 64 and the partial uploads 288), plus the copy that
  a load or an autosave encodes. The autosave encodes the document on its
  storage thread, not on the control thread; it holds one waiting document
  at most (a newer one replaces it), and writes the whole document, states
  included, at most once a second while the show changes; scene bodies
  and tables go beside it once by hash (below).
- **The message guard** (section 8.2): every change that commits passes
  one check, and the commit takes its proof (`Fits`), so no path commits
  around it: transactions, show loads, new shows, Save As, renames, scene
  recalls and their undo, plug-in saves and the changes of a followed
  engine. It measures the wire form: scene heads, no bodies. A structural
  change (`Change::Edits`, `Change::Combined`, `Change::Show`; the delta
  of a combined change counts its edits and its sets) measures the show after it at
  its *wide length* (`cbor::wide_len`): every float
  in single precision and every key that a default leaves out present.
  The engine keeps that bound. A parameter set changes only values, so it
  cannot make the show encode longer than the bound, and it needs no
  whole-show encode; a set that adds a parameter key (an FX parameter
  that the instance does not hold, or a plug-in value) adds 16 bytes for
  each key to the bound (`NEW_VALUE_BYTES`) and is refused when the bound
  would pass one message. So the snapshot always fits once a change
  commits. A show from before this rule may start above the bound; a set
  that adds no key still commits there. The recall state never counts
  against a message: it goes by reference (section 8.8, "Recalls"), and
  each message budgets the 48 bytes of its reference
  (`RECALL_REF_BYTES`). So the guard measures the whole delta and the whole
  subscription answer, and a recall of any size passes it as its change
  does. A full recall of the 128-channel, 48-bus test show (every fader,
  send level and mute changed, with a ramp) makes a change of 327 KB and a recall state of 289 KB (its undo
  record and its waiting ends), which a follower fetches in 64 KiB chunks;
  the recall needs 494 KB of one message, the show's wide length, where it
  would need 616 KB with the state inline
  (`a_full_recall_at_the_message_limit_still_syncs_a_follower`).
- The show format version is 2 (format 1 loads, see "Scenes by
  reference"). A show section that holds only defaults is
  left out of the document (the AES67 section, key 15, the layers,
  key 16, the DCA and mute groups, keys 17 and 18, the scene pointers,
  key 19, the soft keys, key 20, the generator and talkback, keys 21 and
  22, the preamps, key 43, the scene data, key 27, a body's preamp
  values, names and groups, body keys 2 to 4, Cue B, key 25, the Cue B solo of a channel and a
  bus and the solo-safe switch, strip keys 17 and 18, and the
  cue bus monitor keys 2 to 12), so a document written
  before the section existed loads unchanged. A change that an
  older document cannot express gets a new format version and a migration
  in `migrate.rs`.
- Every channel and every bus has 8 insert positions (`STRIP_INSERTS`).
  A document from before this rule can hold a list of 4. It decodes as
  those 4, then 4 empty (`cbor::inserts`), so the rest of the code sees 8
  and the format stays 1. Validation refuses any other length.
- A channel template fills a new channel's inserts. Each position holds an
  FX kind, its values, a bypass flag (`TemplateFx` key 2) and a disabled
  flag (key 4), each left out while false, so older templates load
  unchanged. A preset FX (`PresetFx`) has the disabled flag at key 4 too,
  so a strip preset keeps the structure of its inserts.
- A new show starts from a `Starter` (`Starter::edits`): Empty, Main only,
  Front of house or Monitors. Every starter holds the Standard template:
  HP/LP, gate, 4-band EQ and compressor, all at catalogue defaults, with
  only the EQ in. Front of house adds a stereo main on outputs 1 and 2, one
  mono channel per input (at most 16; 8 when the count is 0 or not known),
  each on its input with a post-fader send to main, four mono monitor
  auxes, and a reverb and a delay return into main. Monitors has the same
  channels with no main and no sends, and one mono aux per output (at most
  8; 4 when the count is 0 or not known), each on its output. Every object
  gets a new ID. A starter patches only I/O channels that exist, so it
  validates for any counts. Channel faders start at off, so a microphone
  beside the loudspeakers does not sound before the operator raises its
  fader; bus faders stay at the model default, 0 dB.
- The engine owns the running show and autosaves it atomically (temp file,
  fsync, rename, fsync of the directory) on its storage thread, 1 s
  (`AUTOSAVE_DELAY`) after the first commit that is not yet saved. Stopping
  an engine flushes the show.
- `running.show` and the autosave generations are in the *linked form*:
  the show document without its scene data. Each body and table goes to
  `scenes/<hash>-<size>.scene` once (`ShowStore::write_autosave`), before
  the file that names it, so an autosave of a show with 500 full scenes
  writes about 300 KB, in about 2 ms on the storage thread (the first of a
  run writes each item, 68 MB, in about 0.4 s). A load reads each item
  from there and checks it by hash and size. After its first write of a
  run the storage thread removes each item that no running show,
  generation or damaged file names. Library shows, uploads and downloads
  hold their scene data (the document form).
- Autosave keeps a short history: the first write of a run, and then one
  write per 10 min (`GENERATION_INTERVAL`), is also a new generation
  (`autosave/1.show`, the newest, to `autosave/3.show`, `GENERATIONS`).
  The new generation goes to a temp file first; only then do the older ones
  move one down, so a failed write loses none. `ShowRequest::Autosaves`
  lists them, each with the hash of its file, and `LoadAutosave` names
  the one to load by that hash, not by its number: a rotation between the
  list and the load cannot load another show. When no generation has the
  hash, the load fails with `AutosaveGone` and the client lists them again.
  The cleanup of `scenes/` (once a run) keeps every item that the running
  show, a generation or a damaged file names, so each generation loads on
  its own.
- A running show that does not load at the host's start (a disk fault, a
  show from a newer build, a stricter rule, a scene body that is missing
  or does not match its hash) does not stop the start.
  `ShowStore::recover_running` follows one rule:
  1. `running.show` loads whole: it runs.
  2. No `running.show`, no generation and no damaged file: a new data
     directory; the host makes a new show (section 8.6), with no recovery.
     A New show of the operator is written as `running.show`, so it never
     looks like this.
  3. Else (it does not load, or it is gone: a start that stopped during a
     recovery leaves it so) it moves aside to
     `damaged/running-<Unix seconds>.show`, never deleted, and the newest
     generation that loads whole runs; each generation that does not load
     moves aside too.
  4. When none loads whole, the newest file that decodes (the running
     show, else the newest damaged running show, else a generation) runs
     with an empty body for each scene whose body or target table is
     missing or damaged, and a head that says so (counts 0, `stored`
     empty, so the scope editor shows no stored values): those scenes
     recall nothing until the operator updates them.
  5. When none decodes, the host makes a new show.
  After a recovery the host writes the show that runs as `running.show`,
  so the next start is case 1. The host report says what happened
  (`recovery`: why, the generation that runs, where the files are, the
  scenes that lost their values) until a client dismisses it
  (`HostRequest::DismissRecovery`); `lambda-engine serve` also prints it.
- Save, Save as, a show or autosave load, the last chunk of a show upload
  and the autosave list read or write a whole show, so their file work
  runs on the storage thread (`control/show_jobs.rs`, `store::Job`): the
  control thread hands the job over at the request (Save and Save as take
  the show document, which shares its states' bytes, so the copy is
  cheap), and a later tick takes the result, commits what it changes (the
  new ID and name of Save as, the installed show of a load) and answers
  the request then (`EngineControl::handle_request`). No control step
  waits for the disk: a test holds every step under 5 ms while a
  500-scene show saves to a slow disk. A Save that comes while a Save runs
  waits; when the running one ends, one more Save stores the show as it is
  then and answers every Save that waited. Other jobs run in order, before
  a waiting autosave. A client that left loses only its answer; the job
  still ends, and a load or Save as still commits. A late completion acts
  only on the show it was asked for: the running show has an instance
  (`ShowInstance`), new at every install (a load, a new show, a followed
  snapshot) and at a change of the follow state. Save is bound to its
  content (the document taken at the request, stored under its own ID);
  the Saves that wait for a running one, Save as (its commit), a show or
  autosave load and a scene capture (`scene_jobs`) are bound to their
  instance: for an instance that no longer runs they change nothing and
  fail with `ShowChanged`, and the stored copy of such a Save as is
  removed again. An upload is bound to its own bytes: it never touches
  the running show. The autosave list changes nothing. Stopping the engine
  writes every job and the autosave that wait. A request with no request
  ID (`EngineControl::handle`: the host itself, the offline runner, tests)
  runs its job at once. Rename still reads and writes its file on the
  control thread.
- The show library (`ShowStore`) holds stored shows by ID. Show requests
  list, save, load, upload and download them, and:
  - `New` makes a show with a new ID from a starter, sized from the
    engine's I/O channels, with the running show's rate and clock. It
    replaces the running show as a load does (admission, a restart for
    another rate, `Change::Show`). It is not stored.
  - `SaveAs` gives the running show a new ID and name, stores it, and
    commits it as `Change::Show`. The plan does not change. The entry with
    the old ID stays.
  - `Delete` removes a stored show. The running show stays, also when it
    has that ID.
  - `Rename` renames a stored show. When the running show has that ID, a
    `RenameShow` edit renames it first (it can be refused), so clients get
    the delta.
  - `List` reads only the start of each file (the format version, the ID
    and the name, at most 4 KiB plus a header), never its states. A file
    whose start is a show of this format version under its own ID is
    listed; a load checks the whole document.
- Presets (`Preset`, `lambda_model::preset`) are the settings of one FX
  (kind, every value, bypass, and a plug-in's reference, values, state and
  latency reserve) or of a strip's processing (each insert position; a
  channel's trim, polarity, alignment and pan; the name and colour as an
  optional part; never the sends). They live in the engine, outside every
  show, so every show on that engine can use them. A recall copies values
  into the show: the client gets the preset and sends edits and parameter
  sets, as Paste does. A show never refers to a preset, so it stays
  complete without them. A preset file holds its states' bytes; a preset
  in a message holds them by reference (see "Plug-in states by
  reference").
  - Factory presets are a table in `lambda-model` (`preset/factory.rs`),
    not files. They are read-only. Their IDs are fixed:
    `6c616d62-6461-8000-8000-00000000xxxx`, where `xxxx` is the FX kind's
    wire code and a number. Every ID in that range is read-only.
  - The preset store (`PresetStore`) keeps one file per user preset.
    Preset requests list (by FX kind, or FX or strip, in pages of 512),
    get, save (new or in place, by ID), rename and delete them. A request
    that would change a factory preset fails with `ReadOnly`. A file that
    is not a valid preset under its own ID is left out of the list, as in
    the show library. An engine with no store lists and reads the factory
    presets only, and a save fails with `Storage`.
  - Preset requests do their file work on the storage thread
    (`Job::Preset`), in order with the other storage jobs, and answer in
    a later tick. A request with no request ID runs at once. The control
    thread only attaches a save's states and detaches a read's, and keeps
    an export for its next chunks. A list decodes only a preset file that
    is new or whose length or modified time changed since the last list.
    All clones of the store share the cached entries (ID, name, kind).
    Each write updates the entry at once. If the file system gives no
    modified time, each list reads the file. If another program changes
    a file but keeps its length and modified time, the list shows the
    previous entry until one of those changes.
  - **Preset files** (`PresetFile`, CDDL `preset-file`, format 1): the
    export of one user preset or of every one, in document form, so a
    plug-in preset moves with its state. `PresetRequest::Export` builds
    the file at offset 0 from the store's files, keeps it for the client
    until its last chunk (a change of the store during the export does
    not mix two files), and sends it in 64 KiB chunks; at most 32 MiB.
    `PresetRequest::Import` takes a file in chunks in the client's
    document upload slot (a show or a preset file at a time, inside
    `UPLOAD_BYTES`); after the last chunk `PresetFile::load` reads the
    format first (a newer one is refused, as a show), then every preset,
    and refuses a factory preset or one that is not valid, so a bad file
    stores none. Each preset then saves in place of one with the same ID.
    An import also takes one bare preset document (a store file).
    Factory presets do not export: every engine has them.
  - Validation refuses a value outside its catalogue range, as for a
    template, and a name that is blank or over 64 bytes. An encoded preset
    in the wire form (states by reference) is at most 960 KiB, so it fits
    one 1 MiB message; the file, with the states' bytes, can be larger.
- Every other file in the data directory (section 8.6) is also written
  atomically. A library delete is one file removal, then a sync of the
  directory.

## 7. Tests

Each test must have a clear and lasting purpose: a spec requirement, a
real-time rule, or a bug that it stops from returning. Prefer a few precise
tests (frequency response at named points, static curves, time constants,
latency, determinism) to many shallow ones.

Tests never touch the user's audio server, MIDI devices or network:

- JACK tests start a private `jackd` with the dummy driver and a unique
  server name, in a child test process that gets `JACK_DEFAULT_SERVER`
  (the workspace cannot set the variable without `unsafe`). jack2 has only
  8 server registry slots, so a test stops its `jackd` with SIGTERM and
  waits for it. It never uses SIGKILL.
- The ALSA test uses a virtual sequencer port. It skips with a message when
  `/dev/snd/seq` cannot be opened.
- Host unit tests that start a host without JACK run in a child process
  with a JACK server name that does not exist, so they never connect to the
  user's server. A test that starts a host first writes a running show on
  a device UID that does not exist (or a Tunnel show without interfaces):
  the first show of a new data directory is on the default device, which
  exists on macOS.
- The Tunnel test runs a simulated Tunnel system in virtual time, routing all
  128 inputs and outputs at 96 kHz.
- WebSocket tests listen on loopback with DNS-SD disabled. The ignored DNS-SD
  test alone advertises on network interfaces; run it only on a test network.
- `lambda-vectors` tests compare the committed reference files with fresh
  renders. A kernel change must regenerate them. The bytes are exact only on
  x86_64 Linux, so the byte comparison runs only there; the check of the
  traces against their declared measurements runs on every platform.
- `cargo bench -p lambda-engine --bench dsp` is the speed tool, not a test
  (`crates/lambda-engine/benches/dsp.rs`). `-- kernels` times every kernel,
  settled and with every parameter moving; `-- show` times a 52-channel
  show; `-- calibrate` prints the admission table of this machine and what
  admission makes of that show. `-- fingerprint` hashes every output bit of
  every kernel and of the show over seeded random parameters, moves, block
  sizes and signals: a change that must not alter the audio prints the same
  lines before and after it. The hashes hold for one machine and libm, so
  they are not stored. The vectors cover the specified points; the
  fingerprint covers the rest of the parameter space.
- The plug-in tests (`lambda-host` `plugins_jack`) run real workers on a
  private JACK server, with the test plug-ins that the `plugins` dev shell
  builds from source: ZamComp (zam-plugins), and Lambda Test FX
  (`tools/test-plugins`), a pass-through with a gain that crashes, hangs or
  changes its latency on command, each native and for Windows (mingw-w64).
  The child test process scans only those folders.
- The paced plug-in tests (`lambda-host` `plugins_paced`, macOS and Linux)
  need no audio device: the offline engine runs the real supervisor, lane
  and workers, and the test renders one block per block period in real
  time, on a thread with the worker's real-time policy (as a device
  callback has). They scan only the `plugins` shell's test folder
  (`SupervisorConfig::folders`) and check that the catalogue holds nothing
  else. A scan of the standard folders on macOS would load the user's own
  plug-ins: `/Library/Audio/Plug-Ins/VST3` is absolute, so a temporary
  `HOME` does not keep a scan out of it.

## 8. Host

`lambda_host::Host` runs one engine at a time with its clock, its control
loop and its inputs. Both applications use it (section 9).

### 8.1 Threads

| Thread | Priority | Work |
| --- | --- | --- |
| `lambda-control` | normal | The control loop (section 8.2). Owns `EngineControl`, the client inbox, the clock, the MIDI ports and the OSC listener. |
| `lambda-lead` | real-time, at the helpers' level | `Lead::run`: the DSP lead worker. Joins the device workgroup, if there is one. |
| `lambda-dsp-N` | real-time | The pool helpers. Joins the device workgroup through `WorkerHooks`. |
| clock I/O thread | set by the backend | The JACK process thread, the AUHAL callback, the Tunnel network thread or the AES67 block thread (`lambda-aes67`, section 8.5). Runs the engine's `IoSide`. |
| `lambda-ptp`, `lambda-aes67-sap` | `SCHED_FIFO` 81 if allowed; normal | With the AES67 clock: the Tunnel PTP driver, and SAP (section 8.5). |
| `lambda-storage` | normal | Autosave writes. |
| `lambda-calibrate` | at the helpers' level | Measures a cost table, then ends. |
| `lambda-devices` | normal | Lists the audio devices for a `HostRequest::Devices` (section 8.2), then ends. |
| `lambda-plugins` | normal | The plug-in supervisor (Linux and macOS, section 8.9): scans, starts and replaces worker processes, sends values and states. |
| `lambda-editors`, `lambda-editors-read` | normal | The relay of the streamed editor (section 8.9): reads the window streamer's socket (Linux) or each worker's session (macOS), keeps the windows' pixels, makes each client's pictures, sends input. |
| `lambda-editors-accept` | normal | macOS: takes each worker's connection to the editor socket (section 8.9). |
| `lambda-vm-screen`, `lambda-vm-screen-read` | normal | Linux, with a VM: the relay of the VM screen (section 8.9): reads QEMU's VNC socket while a client watches, keeps the screen's pixels, makes each client's pictures, sends input. |
| `lambda-midi`, `lambda-osc` | normal | The MIDI and OSC workers: input, and feedback to MIDI outputs and OSC subscribers (section 8.5). Each is a hub client. |
| `lambda-websocket` | normal | The server's single-thread Tokio runtime (section 8.7). |
| `lambda-driver-<name>-read`, `-write`, `-errors` | normal | One set for each preamp driver process (section 8.10): reads its output into its mailbox, writes its queue to its input, logs its error output. A `-start` thread makes the run copy of the package, hashes it and starts its program; an `-abandon` thread waits for a start that the host left and stops the process that it gives; a `-stop` thread waits for a stopped driver, kills it and reaps it. |
| `lambda-recorder`, `lambda-player`, `lambda-recordings` | normal | The recorder's writer of a take, the player's reader of a feed, and the listing of the recordings folder (section 8.11). |
| `lambda-file-transfer` | normal | Desktop app: writes or reads the operator's file of a recording transfer, part by part (section 8.11). |
| `lambda-driver-disk` | normal | One for the host: lists the preamp driver packages, reads their manifests and hashes the package of a `DriverOn`, so the control thread does no disk I/O for them (section 8.10). |

The pool size defaults to the performance-core count less one on macOS
(`hw.perflevel0.physicalcpu`, or `hw.physicalcpu` on Intel), and the available
CPU count less one on Linux, at least one, counting the lead. On Linux the
host first takes the plug-in cores (section 8.9) out of its own CPU mask
(`sched_setaffinity`), so the count leaves them out, and every thread that
it starts later keeps off them: the lead, the helpers and the JACK process
thread, which libjack starts. macOS has no core pinning: when the plug-in
supervisor runs, the default pool leaves one more performance core free
for the plug-in workers (one less helper). If the macOS
query fails, it falls back to the available CPU count. The persisted
`workers` setting overrides this default. Admission picks the fewest workers
that fit, within the persisted `budget_percent` setting (70% by default).
Both applications accept `--workers N` and `--budget PERCENT`.

DSP priority comes from the clock (`ClockInfo::worker_realtime`):

- Linux: one `SCHED_FIFO` level below the I/O thread, at most 98 for JACK
  and AES67 and at most 69 for Tunnel, below its precise socket readers
  (level 70 in the Tunnel backend). If the I/O
  thread is not real-time, or its level is unknown, the DSP threads run at
  normal priority. JACK reports its level. For Tunnel, the network thread
  publishes its thread ID once with a nonblocking `gettid`, and the control
  thread reads its level from procfs. The AES67 block thread asks for
  level 80 once, when it starts, and publishes the level that it got.
- macOS: level 70 (`DEFAULT_WORKER_LEVEL`) and the device's audio
  workgroup, which the DSP threads share for their whole life. Tunnel has no
  workgroup yet. Creating an AudioWorkInterval for Tunnel is deferred to the
  macOS P7 integration; its network runtime has not run on macOS yet.

Plug-in workers are other processes. Superposition gives each worker's
processing thread its own real-time policy: `SCHED_FIFO` (or rtkit) on
Linux, a Mach time constraint sized to the block on macOS, which it takes
when it processes a block and leaves after two idle blocks or to serve a
control command. A worker does not
join the device's audio workgroup: Superposition at the pinned revision
has no workgroup code, so whether a workgroup can span the worker process
is not known.

On Linux, without `RLIMIT_RTPRIO` or `CAP_SYS_NICE`, the OS refuses the
promotion and the DSP threads run at normal priority. `HostStatus::lead` and
`HostStatus::helpers` report the priority that each thread got. On macOS
they report real time without a level, and the status does not say if a
thread joined the workgroup.

### 8.2 Control loop and client hub

Every client reaches the engine through the hub (`clients::Hub`). The
desktop UI, each WebSocket session, the MIDI worker and the OSC worker each
hold one `ClientHandle`. The control loop owns the `Inbox`.

- A local handle has an unbounded queue. A WebSocket session has a bounded
  backlog of 128 messages; when it fills, the hub detaches the client and
  the control thread does not block. The hub wakes the session's bridge
  (`ClientHandle::ready`) when it queues a message or detaches the client;
  the bridge sends what waits, up to 64 messages, with one flush. No
  session polls on a timer.
- The loop answers each request, then sends the ordered `out` list. It calls
  `EngineControl::tick` every 5 ms (`host::TICK`) and checks the session
  every second (`CHECK_INTERVAL`). Each pass adds one to
  `Host::heartbeat`; the headless app's service watchdog (section 9) uses
  it. Each check also follows the show's OSC
  settings and, every 2 s (`RECONNECT_INTERVAL`), reconnects MIDI.
- One message is at most 1 MiB (`MAX_MESSAGE_BYTES`, the WebSocket
  limit). The engine refuses every change after which the snapshot (the
  show) or the delta could be larger: `Rejected` with `Limit::Message`, and
  nothing changes (section 6, "The message guard"). So no change leaves
  the engine in a state where a client, or the engine that follows, cannot
  subscribe. The server answers a response that is larger anyway with
  `Failed(TooLarge)` and keeps the client.
- `Request::Changes` holds a transaction and parameter sets that act on
  the show after its edits: a paste, a preset or template recall, a reset.
  The engine checks the edits and the sets, builds and admits one plan for
  the show after both, and then commits the edits and the sets as one
  revision and one delta (`Change::Combined`: edits, then sets; a
  structural change). A stale base, a model error or a refused admission
  refuses the whole change, and nothing reaches the audio. So a client
  never sends the sets of a change apart from its edits, every listener
  (a client, MIDI, OSC, the engine that follows) applies the whole action
  or none of it, and a takeover between two revisions never shows half an
  action. A scene recall commits its edits, sets and pointers the same way.
- A request from a client without an accepted hello gets
  `Refused(Unauthorized)`. The transport authenticates a client before it
  forwards the hello; in-process clients need no token.
- The redundancy role answers `HandOver` and the requests of the other
  engine (`Peer`). While the engine follows the other engine of its group
  (section 8.8), a request that changes the running show gets
  `Failed(NotInControl)`. Each pass also runs the redundancy role.
- The loop answers `Request::Host` itself, before the role and the engine,
  also while no engine runs and while the role follows: the host settings
  belong to one host. `Read` answers `HostSettings` with the settings, the
  MIDI inputs and outputs that exist now and the block sizes that the show's local
  device reports. `Change` checks every value with the checks of the
  command line (`options::change`), all or none, saves the settings
  atomically and applies them; `HostRefused` gives the reason of a bad
  value, and nothing is saved. The answer has one `HostEffect` per change
  (`HostChange::effect`): MIDI inputs and outputs open again at once; the block size,
  the extra devices, the Tunnel interfaces and the AES67 settings start a new session when the
  running clock uses them, and the worker count, the budget and the
  plug-in rack limits always do (a host without plug-ins refuses those);
  the engine name shows in DNS-SD and Tunnel from the next start of the
  program. A new session takes the path of `Host::restart`, after the
  answer. A new Tunnel interface stops the Tunnel device, and a new AES67
  setting stops PTP and SAP; the next clock of that kind starts them again.
  The control link stays up: the server listens on every interface
  (section 8.7).
- `Devices` lists the devices on a `lambda-devices` thread, so the loop and
  the service watchdog do not wait for the device layer; on Linux each
  listing opens a JACK client, so nothing lists on a timer. The engine
  gets the new backends (`EngineControl::set_backends`) and sends new
  capabilities when they changed; then the loop answers `Done`.
  `ScanPlugins` asks the plug-in supervisor (section 8.9) for a scan and
  answers `Done` when it ended, or `Failed(Unsupported)` without a
  supervisor. `Restart` is `Host::restart` from a client.
- While no engine runs, the loop checks hellos at once. An accepted hello
  gets the current host report, without an engine hello or capabilities;
  the next session sends those in the normal order. Requests from accepted
  clients wait in arrival order for that session. A refused hello or a
  detach clears MIDI learn and drops that client's waiting requests. The
  loop still publishes host changes (section 8.4) and sends MIDI learn
  messages to existing subscribers (section 8.5).

### 8.3 Clocks and sessions

One engine run is a **session**. The show's `ClockSource` selects the clock:
a local device by its stable name (a CoreAudio UID, or a JACK server name),
Tunnel, or AES67 in a PTP domain (section 8.5). The host opens the clock, reads its format (rate, block size, I/O
channels), loads or measures the cost model, starts the engine, starts the
lead thread and then gives the engine's `IoSide` to the clock.

- A device clock asks for the show's rate and the block size of the
  settings (64 frames by default), with all device channels up to 128 in
  each direction, connected to the physical ports. JACK owns its rate and
  buffer size; if the device runs at another supported rate, the clock
  opens at that rate.
- On Core Audio, the clock device can run with **extra devices**, a host
  setting (section 8.6): for example an interface, the built-in microphone
  and a loopback device. The show's `ClockSource::Local` device stays the
  clock. The host makes a private aggregate device of the clock device and
  the connected extras (`quanta_audio_io::Aggregate`); Core Audio corrects
  the drift of the extras against the clock device. The stream runs on the
  aggregate, and the clock owns the aggregate; the stream drops first.
  With no extra device connected, the host opens the clock device alone,
  as without extras. If Core Audio does not make the aggregate, or leaves a
  device out, the clock device runs alone, the extras are silent and the
  host report says why (`HostReport::devices`). JACK has one device: it
  ignores extras, and the host refuses them on a JACK clock.
- **The channel layout does not move.** The engine's I/O channels are the
  clock device's channels, then the channels of each extra device in the
  order of the list, with the counts that the settings stored when the
  operator added it; at most 128 in each direction. A patch is an index
  into this layout (`IoChannel`), so a shift would send audio to the wrong
  outputs. A missing extra device keeps its channels: its inputs are
  silence and its outputs go nowhere. A device with fewer channels than
  stored is silent on the rest; a device with more does not use the
  surplus. One pure function (`audio::channel_map`) maps each engine
  channel to a stream channel, before the stream starts; the callback
  reads the map and does not allocate. An extra that is the clock device
  is ignored while it is the clock. When a device comes back, Refresh
  shows it and a new session (Restart) uses it; the host does not reopen
  by itself.
- **Virtual channels.** The plan's I/O is always `ENGINE_IO`: the
  clock's channels below 128, then the player's and the recorder's
  tracks from 128 (section 8.11). Admission still refuses a patch to a
  clock channel that the device does not have, and only the clock's
  channels have I/O rings.
- The capabilities name the channels of the open device: for JACK, the
  engine's own ports; on Core Audio with extra devices, `"<device name>
  <n>"` for each channel, n from 1 for each device (`ClockInfo::ports`).
  Else there are no names. The backend of the open device has the channel
  counts of the layout (`ClockInfo::io`), so the Patch screen offers every
  channel.
- A clock at another rate than the show is refused with
  `ClockError::RateMismatch`. The host never changes a device or Tunnel
  rate. An empty show (no channel and no bus) takes the clock's rate instead.
  The first show of a new data directory has strips (section 8.6), so the
  host gives it a rate that the default device supports: 48 kHz when the
  device supports it or does not say, else the first Lambda rate that it
  supports.
- The AES67 clock has no rate of its own: it runs at the show's rate, with
  1 ms blocks (48 or 96 frames) and 128 inputs and outputs.
- If the clock does not open, the session runs **clockless** at the show's
  rate, with the last live block size (or 64 frames) and `ENGINE_IO`; an
  AES67 show uses the AES67 block. Clients can
  still edit the show. Admission checks structural caps only. `HostStatus::clock` is `Waiting` with the reason,
  and the host tries the clock again at every check. The parked lead still
  installs plans and applies parameters: control hand-offs wake it without
  an audio callback, and returned plans are freed on the control thread.
- Cost tables are stored per rate, block size and pool size. With
  `Calibration::IfMissing` (the default) the host measures one at a clock
  start that has no table and stores it before the engine starts. A write
  failure stops the start; it is not hidden.

The host stops the session and starts a new one with the current show when:

- the clock fails, or the device changes its block size;
- the show selects another clock source;
- a transaction or show load changes the show rate. The engine commits the
  show without a new plan, and `EngineControl::restart` returns
  `Restart::Rate`. The old plan runs until the restart. The new session needs
  a clock at the new rate; until one exists, it runs clockless and reports
  `RateMismatch`. The host does not restart again for the same mismatch;
- a clockless session finds that its clock opens;
- the operator calls `Host::restart`, or a client sends
  `HostRequest::Restart` or a settings change that needs a new session
  (section 8.2).

Every session has a new run ID. The host sends each client with an accepted
hello a new `EngineHello`, `Capabilities` and the current host report
(`EngineMessage::Host`), in this order. Clients must subscribe again; this
also turns MIDI learn off until a new subscription asks for it.
Stopping a session flushes the show, stops the runtime, joins the lead and
the helpers, and then drops the clock.

### 8.4 DSP faults

A panic in a DSP task stops the lead (section 5). At the next check the host
stops the session and keeps the engine down:

- The first fault waits 1 s (`FAULT_BACKOFF`). Each later fault doubles the
  wait, up to 30 s (`FAULT_BACKOFF_MAX`). A fault more than 1 minute
  (`FAULT_WINDOW`) after the last one waits 1 s again.
- After 3 faults (`FAULT_LIMIT`) within 1 minute, the engine stays down.
- `HostStatus::fault` is `HostError::DspFault { retry }` during a wait and
  `HostError::DspHalted` when the engine stays down.
- `Host::restart` clears the fault record and starts a new session.

A session that does not start (for example, a calibration write failure)
also sets `HostStatus::fault`; the host tries again at the next check.

**Host report.** Every client, local or remote, sees the host state
through the protocol: `EngineMessage::Host(HostReport)`. The report holds
the clock (`Running` or `Waiting` with the reason), the fault (none,
`Dsp { retry_ms }`, `DspHalted` or `Start` with the reason), the reasons why
the show does not run (empty: it runs), the MIDI and OSC states
(`Off`, `Running` or `Failed` with the reason; the MIDI state covers the
inputs and the outputs), and, while the show clock is
AES67, the AES67 state: PTP state, grandmaster, the streams that SAP
announces, and the state of each show stream; the plug-in racks with their
state and counters (`HostReport::racks`, read at each check, section 8.9);
on a main or a backup, the redundancy state (section 8.8); and why
connected extra devices are silent (`HostReport::devices`, section 8.3).
Values that change all the
time go in telemetry, not in the report: the Tunnel counters, the PTP
offset and the AES67 receive counters. `retry_ms` is the time
left until the retry deadline when the host sends the report. A report
resent for another change, or sent to a new client, uses the same deadline;
elapsed time alone does not trigger reports. The host sends the report to
a client after each `EngineHello` and `Capabilities` (section 8.3), or at
once after an accepted client hello while the engine is down. It sends
changes to every client with an accepted hello, also while the engine is
down. `HostStatus` stays the in-process view; it also has the priorities
and the restart count, which the report does not carry. `lambda-engine
serve` prints each DSP fault once (section 9).

### 8.5 Tunnel, AES67, MIDI and OSC

**Tunnel.** Tunnel is off until the host settings contain an explicit IPv4
interface for path A, and optionally path B
(`lambda-engine serve --tunnel-interface IPv4[/PREFIX]`). The first session
that selects the Tunnel clock starts one Tunnel device (`TunnelIo`) for the
life of the host. It has two fixed endpoints, "Lambda inputs" and "Lambda
outputs", of 128 channels each; their IDs are kept in `tunnel/endpoints`.

- The Tunnel network thread is the clock. One Tunnel cycle (12 or 24 frames)
  is one engine block. The clock opens only after adoption and when cycles
  run (`ClockError::TunnelWaiting`).
- A change of the system rate or cycle size fails the clock, and the host
  starts a new session. The control loop reads the size of the last cycle
  at each pass (`Clock::failed`, one atomic), so a new cycle size starts the
  new session at once and not at the next check: receivers arm a protected
  group again 1 s after the commit (Tunnel AB-30). If the network thread
  has not taken the earlier engine's `IoSide` (`TunnelBusy`), the host
  retries at a later check.
- `Host::tunnel_control` gives the desktop Network screen a route control
  that acts as this device.
- Protected flows (section 8.8). The device of a main or backup engine is a
  protected sender (`DeviceConfig::protected_sender`: capabilities key 13,
  and not master-capable, Tunnel PROF-59). Its app calls `Block::withhold`
  for each cycle that did not carry a rendered engine block, or that the
  role does not let it send. The control thread reads the `ProtectSwitch`
  commands of `Device::take_protect_switches` and sends `ProtectSelect`
  through a control client that acts as the device, made at the first need
  after adoption. A standalone engine never withholds.
- Dependency: Lambda pins Tunnel `4ee4078` on its `main`: the
  protected-flow API, and the host cycle size changed at T of its commit
  (before, a cycle change switched every receiver).

**AES67 (Linux).** AES67 is off until the host settings contain the AES67
interface (`--aes67-interface IPv4[/PREFIX]`). The first session with the
AES67 clock starts the AES67 I/O (`aes67::Aes67Io`); a session with another
clock stops it. On other platforms the AES67 clock fails with
`ClockError::Aes67Unsupported`, and the engine does not declare AES67.

- **PTP.** The Tunnel PTP driver with the open profile (IEEE 1588 default
  profile, plain Announce) runs on its own thread (`lambda-ptp`), with
  software timestamps, on the show's domain. By default the host is
  master-capable with priority1 250 and clockClass 248, so any real
  grandmaster wins; `--aes67-master off` makes it follow only. The clock
  identity comes from the engine ID. The driver's clock mapping (host
  monotonic time to PTP time) is the media timeline. Media time is PTP time
  × rate, and a send's RTP time is media time mod 2^32
  (`mediaclk:direct=0`).
- **Block thread.** `lambda-aes67` is the clock of the engine. It runs the
  1 ms block of media time n when it has passed, at n + B: it reads every
  receive socket (`recvmmsg`) into the stream's receiver, reads the frames
  for n to n + B − 1 from the receivers, D behind (the source frames
  n − D to n − D + B − 1), runs the engine's `IoSide`, gives the outputs to
  each send's packetiser with media time n and sends the packets. The
  `IoSide` plays the outputs of the block before, so a sample with media
  time t leaves with RTP media time t + D + B, plus the DSP latency of the
  alignment group of the send's outputs. The capabilities give each
  group's latency (with D with the AES67 clock), and the declared latency
  (`EngineControl::latency`) is the largest. A send whose outputs are in
  two groups would carry two latencies under one time stamp: the host
  does not run it, and its report says why (`streams::plan`). A received frame has a margin of D − P after the end
  of its packet (packet time P). A send's packets leave when their last
  frame has passed. After setup the thread does not allocate, lock or
  block, apart from socket calls and its sleep.
- **Lock.** Without a valid mapping (no lock) the thread runs the engine
  on silence every 1 ms of the monotonic clock and sends nothing. At lock,
  after a step of the timeline, or after a stall of 20 blocks, it starts at
  the next block: it clears the receivers and the partial packets, and
  ramps the outputs up over 10 ms. A shorter stall runs the late blocks at
  once. Holdover keeps the mapping valid, so audio runs on.
- **Streams.** At each check (1 s) the control thread compares the show's
  streams with the network (`streams::plan`). It builds each new stream
  (socket, receiver or packetiser) and hands it to the block thread through
  a ring; the thread gives a replaced or removed stream back through a
  second ring, and the control thread drops it. So a change to one stream
  does not stop the others. A receive socket is bound to the stream's group
  and port, joined on the AES67 interface only, with `IP_MULTICAST_ALL` off.
- **Receives** are subscribed by SDP session name. The host runs a found
  stream only if it is L16 or L24 at the show rate (no rate conversion),
  with a PTP reference on the show's domain, and with all its channels within
  the 128 inputs and before the first input of any other receive. Else the
  report gives the reason (`StreamState::Failed`). A reference to another
  grandmaster on the same domain is accepted: after a grandmaster change,
  senders announce the new one late, and a stream that is really on
  another timeline shows as late or early packets in the counters.
- **Sends** are L24 at the show rate, payload type 98, port 5004, TTL 32,
  DSCP 34, with a random SSRC. A send without a group gets one in
  239.69.0.0/16 from a hash of the engine and stream IDs, not used by a
  found stream or another send. The SAP thread (`lambda-aes67-sap`)
  announces each running send every 30 s, with the current grandmaster in
  `ts-refclk`; a new grandmaster gives a new announcement. It deletes each
  announcement when the send stops or the host stops. Without lock nothing
  is announced.
- **SAP listen.** The SAP thread keeps the sessions that other hosts
  announce (one per origin and session name), drops them on a delete or
  after 10 announce intervals, and ignores its own announcements.
- **Report.** While the show clock is AES67, the host report carries the
  PTP state, the grandmaster, the found streams and the state of each show
  stream; telemetry carries the PTP offset (while following) and the
  counters of each running receive.

**MIDI.** The settings name the MIDI inputs and the MIDI outputs by exact
port name. The host starts one MIDI worker for them (`MidiPorts`), and
every 2 s `MidiPorts::reconnect` opens ports that appeared and closes ports
that are gone or not unique. It lists the ports by name and connects only
to the ports that the settings name. A re-plugged device (new port ID) is
opened again. A missing port shows as `InputStatus::Failed(MissingPort)`
while the host retries; the one MIDI state of the host report covers the
inputs and the outputs. The show's MIDI map turns messages into requests:
`SetParam` sets a number across a range (data 0 to 127, or 0 to 16383 for
a 14-bit pitch bend, the fader of a motor fader controller; linear; on an FX
toggle or choice it rounds to the nearest whole number, so a knob steps
through the choices), `ToggleMute` and `Toggle` flip a switch, `SetTo`
sets one value (a switch state, a source side, a tap, a solo state or a
whole number), `RecallScene` recalls a scene, `Scene` steps through
the scenes (`SceneStep`: Go, Next, Previous or Undo, sent as the
`SceneRequest` of the same name), and `ClearSolo` sends
`Request::ClearSolo`. The targets include the DCA fader and mute, the mute
group switch and the cue monitor values. A note on, a control change at 64
or above, a pitch bend at 8192 or above and any program change trigger a
toggle, a fixed value, a recall,
a scene step and a clear solo (`MidiMessage::triggers`); a release does
nothing. The first
binding of a pattern wins. Go with no next scene and Undo with no recall to
take back answer `Failed(NothingToRecall)`: the MIDI and OSC workers take
that as a press that does nothing, not as a rejected request, and log
nothing.

**MIDI feedback.** The MIDI worker sends the value of each binding to every
open output (`midi::feedback`). It takes the values from the show deltas
that it follows, so a change from any cause shows: a client, a scene
recall, OSC or another controller. There is no second path from the
engine. Sending happens on the worker's thread, never on the control
thread.

- What a binding shows: `SetParam` on a control change or note sends the
  value scaled back to 0 to 127, and on a pitch bend to 0 to 16383
  (`MidiAction::data`, the inverse of the input scaling); a toggle or a fixed value sends 127 (a note on with
  velocity 127) when the parameter has the bound state and 0 (a note off)
  when not. A recall, a scene step, a clear solo, a program change
  pattern and a binding that an earlier binding of the same pattern hides
  send nothing.
- When an output opens, the show is replaced or the MIDI map changes, the
  worker sends every binding once.
- An input and an output with the same port name are one controller. After
  that input moves a `SetParam` binding, the worker sends nothing for the
  binding to that output for 250 ms (`feedback::HOLD`), and renews the time
  at each move. When the time ends, it sends the engine's value only if it
  differs from the data that the input sent. So a motor fader is not
  pushed against the hand, and lands on the true value (for example the
  nearest choice of an FX choice). A toggle or a fixed value shows its new
  state at once. Other outputs get the change at once.
- The worker sends at most one message per binding each 20 ms
  (`feedback::INTERVAL`), always the latest value.
- A scene recall with a ramp commits the target value of each number (and
  each switch that the recall timing puts at the start, section 6
  "Recall timing") in one delta at the start, with its ramp, and the
  other switches in a delta when the ramp ends; the steps of the ramp
  go to the DSP only. So feedback sends the target value at once, and a
  motor fader moves to it at its own speed while the audio ramps.

**Mackie Control surface.** The settings may name one Mackie Control (MCU)
surface (`SurfaceSettings`, the `surface` file of the data directory): a
motor fader surface such as a Mackie MCU, a Behringer X-Touch or an iCON in
Mackie Control mode. It has one main unit and up to 3 extenders (Mackie
Control XT: 8 strips each, no master section), in their order from left to
right, so up to 32 faders; each unit has its own MIDI port pair. HUI is not
supported. Each port belongs to one unit and is not a MIDI map port (the
settings change refuses that), gets no MIDI learn, and reconnects as the
other ports do. The MIDI worker runs the
surface: the input callback copies each message into a fixed packet and
queues it without waiting (a full queue drops it), and the worker feeds a
pure state machine (`midi::mackie::Surface`: bytes, the show and the time
in; requests and bytes out). Its meters come from a second hub client of
the worker that subscribes to the meters of the strips on the surface, so a
bank change changes only that subscription.

- Faders: 8 channel faders on each unit and the master (the first main
  bus, main unit only) on 14-bit
  pitch bend, on the console taper of the UI (`fader_position`). A move
  sets the level; the requests of every waiting fader and V-Pot go in one
  `Request::Set` when the show link is ready. The motor follows the
  show's deltas (any client, a scene recall, OSC, MIDI), at most once per
  20 ms per fader. A touched fader gets nothing; after its release, or
  250 ms after the last move of a fader without touch, it gets the
  engine's level only if that differs from where the hand left it.
- Bank: the surface has its own layer and the column on its leftmost
  strip, apart from every UI; one bank runs across the units, left to
  right. Its layers are the show's layers at the layer size; a show
  without layers has three: the channels, the buses that are not main
  buses and the groups (when it has any). Bank and Channel left and right
  move 8 and 1 columns, never past the last full bank of all the strips;
  the eight view buttons pick layers A to H and cursor up and down step
  through every layer; the two-digit display shows the layer letter. Only
  the main unit has these buttons, the transport, the soft keys and the
  displays.
- Strips: the LCD shows the name, and under it the V-Pot value, the fader
  level while the fader moves or Flip is on, or (Name/Value) the V-Pot
  parameter. Mute switches the strip's own mute; its lamp is lit for its
  own mute and blinks while only a group or solo in place mutes it. Solo
  switches PFL on Cue A (the cue bus of MIDI and surfaces); Rude Solo is
  lit while a strip is soloed on Cue A and blinks while solo in place acts
  on it. Rec does nothing and stays dark by default, because operators
  expect record arm; the surface setting "Source A/B" (`RecButton`) makes
  it switch a channel that has a source B patch between A and B (lit on
  B), and a channel without one does nothing. Select picks the strip as the
  selected mix. A DCA column has its fader and mute, a mute group column
  its switch on Mute.
  Meters: the post-fader peak, as channel pressure (0 dBFS at the top
  level).
- V-Pots: pan (Pan/Surround), trim (Track), or the level of each strip's
  send to the selected mix (Send); a push centres the pan, sets 0 dB trim
  or switches the send. Flip puts the sends of the selected mix on the
  faders, as the UI's mix mode: a bus's sends from each strip, or a
  channel's sends to each bus column; a column without the send reads
  `no snd`.
- Scenes and soft keys: Rewind and Fast forward are Previous and Next, Play
  is Go naming the next scene (whose number the timecode display shows),
  Undo is Undo. A second Play while a Go waits does nothing, and a Go that
  the engine answers `NotNext` (another Go moved the next scene) is a press
  that does nothing, so a double press never recalls two scenes. F1 to F8 press soft keys 1 to 8 (9 to 16 with Shift) as
  the soft key bar does; a Mix key selects its strip and turns Flip on,
  and a Tap tempo key times the presses on the host's clock.
- Link: the host sends the device query to each unit every 2 s (the XT
  device IDs for an extender) and answers a Logic Control unit's
  challenge. The host report's `surface` has the state of each unit, left
  to right: `Connected` while the unit answers within 6 s (or, if it never
  answered, once it sent anything), `NoAnswer`, or `PortLost` with the
  port name. When a
  port opens again, or the unit answers after a silence, the host sends
  every fader, lamp, ring and display again.

**MIDI learn.** The inputs also feed a learn queue of at most 64 messages
(`LEARN_CAPACITY`); newer messages are dropped while the queue is full.
The control loop drains it at every pass, also while the engine is down.
It sends the MIDI map pattern of each message (`MidiEvent::pattern`) as
`EngineMessage::Midi` only to the clients whose current subscription has
`Subscribe::midi` set. A new subscription replaces the setting; a new
hello, a refused hello and a detach clear it. The loop sends each pattern at
most once per 250 ms (`MIDI_LEARN_INTERVAL`) and drops repeats in that
time. With no learn subscriber, it drops the messages. MIDI learn works the
same on every link, local or remote. The desktop UI always subscribes with
`midi` set.

**OSC.** The show's `OscSettings` turn the UDP listener on or off and set
its port. The host restarts the listener when the settings change. Every
base parameter of a channel and a bus, the DCA fader and mute, the mute
group switch, the cue level and monitor values (dim, dim level, mono, PFL
trim), the scene steps (`/lambda/scene/go`, `next`, `previous`, `undo`) and
clear solo (`/lambda/solo/clear`) have an address. Strips and groups have a
numbered form (their position, which changes when the list changes) and a
UUID form. See [osc.md](osc.md).

**OSC feedback.** A sender asks for feedback with `/lambda/subscribe`. The
listener then sends every change of an addressable value, as the OSC
message that sets it, to the sender's IP address and the port that the
message names (default: its source port), for 60 s; a new subscribe
renews the time and sends every current value again, and
`/lambda/unsubscribe` ends it. At most 8 subscribers; another subscribe is
ignored. The listener never sends to an address that did not subscribe.
The values come from the show deltas that the worker follows; they include
the numbers of the next and the last scene (`/lambda/scene/pointer/next`
and `last`). To each subscriber it sends at most one message per address
each 20 ms (the latest value) and at most 4 datagrams at once, then one
each 2 ms (500 a second), so a burst does not flood a small device. Sending happens on the
worker's thread.

**Object renderers.** Lambda renders no objects: a channel's audio leaves
on a direct output, and the host sends the channel's position to an
outside renderer, a second kind of OSC destination that the show sets
(not a subscriber). The show lists at most 16 renderers (show key 64: ID,
name, protocol, IP address, UDP port); a channel names at most one object
of one renderer (channel key 37), and no two channels name one object.
While a channel names an object it has the position parameters with no
surround send, and the distance. The object sender (`renderers::Renderers`)
is one more hub client on its own thread for the life of the host, as the
OSC listener is: it follows the show deltas and sends, per object, one
ADM-OSC v1.0 bundle (`/adm/obj/<n>/aed`, azimuth negated because ADM is
positive to the left, and `/name` after a rename) on one connected,
non-blocking UDP socket per renderer. It sends every present position once
when a renderer is added or moved, a channel gets an object, or an engine
starts, then each change; a set with a ramp moves linearly as the engine
moves the audio, with the target last. The pace is the feedback's: one
bundle per object each 20 ms, at most 4 datagrams at once per renderer,
then one each 2 ms. No send runs on the control thread or the audio path,
and none blocks. A failed send is counted; the host report (key 51) gives
per renderer the datagrams sent, the errors and the last error, read at
the 1 s check. The host does no name lookup. The engine declares the
protocols in capabilities key 62. Object edits need no plan: object
positions drive no audio here. See [osc.md](osc.md), "Object renderers".

The MIDI and OSC workers are ordinary hub clients: each sends a hello,
subscribes to a show snapshot and follows deltas. They stop before the
engine stops.

### 8.6 Data directory

On the first start of a data directory there is no running show. The host
makes the Front of house starter (section 6) on the default output device,
sized from that device's input and output counts (0 when no device is
found), with the rate of section 8.3.

`DataDir::Default` is `LAMBDA_DATA_DIR` if it is set, else the platform data
directory for Quanta Systems / Lambda (from the `directories` crate:
`~/.local/share/lambda` on Linux,
`~/Library/Application Support/uk.co.Quanta-Systems.Lambda` on macOS).
`Paths::open` creates every directory.

| Path | Contents | Writer |
| --- | --- | --- |
| `settings` | Host settings, CBOR, version 9 | `Settings`, `HostRequest::Change` |
| `shows/running.show` | The running show | autosave |
| `shows/autosave/<n>.show` | The last 3 autosave generations, 1 the newest (section 6) | autosave |
| `shows/damaged/<name>-<seconds>.show` | Running show files and generations that did not load at a start; never deleted | host |
| `shows/shows/<show-id>.show` | The show library | `ShowStore` |
| `shows/presets/<preset-id>.preset` | User presets, one preset document each (section 6). Factory presets are not files. | `PresetStore` |
| `calibration/<rate>-<block>-<workers>.cbor` | Measured cost tables. A table from another machine is ignored. | host |
| `tls/identity.der` | The server certificate and private key | server |
| `clients/<sha256-token-hex>.token` | Hashed client tokens | server |
| `local.sock` | The local socket, mode `0600`, while `lambda-engine serve` runs (section 8.7) | server |
| `remote-clients/<sha256-address-hex>/` | The desktop's remote engines: saved address, token and certificate pin | desktop |
| `peer-client/` | The token and certificate pin for the other engine of a protected group (section 8.8) | `lambda-engine pair-peer` |
| `control-side` | The side of the protected group in control, `main` or `backup` (section 8.8) | host |
| `tunnel/` | Tunnel device state and the `endpoints` ID file | Tunnel |
| `preamps` | The preamp targets that this engine owns, CBOR, version 1 (section 8.10) | `Settings`, `HostRequest::Change` |
| `drivers` | The preamp drivers that are on (with the package hash) or have setting values, CBOR `[1, [* driver-setting]]` (section 8.10) | `Settings`, `HostRequest::Change` |
| `surface` | The Mackie Control surface: its units and what Rec does, CBOR `[2, ? surface-settings]`; version 1 (one port pair) loads as a main unit with Rec off (section 8.5) | `Settings`, `HostRequest::Change` |
| `recordings/` | The recorder's takes (`take-NNN.wav`) and the files that the player plays; `.<name>.<id>.part` while an upload runs (section 8.11) | recorder, uploads, the operator |
| `preamp-drivers/<name>/` | One preamp driver package: `driver.json` and its program (section 8.10) | the operator |
| `preamp-driver-state/<name>/` | A preamp driver's own files, outside its package | the driver |
| `preamp-driver-run/<name>/` | A preamp driver's run copy of its package, made and hashed at each start; the driver runs from it | the host |
| `plugins/settings` | Plug-in settings, CBOR, version 2: cores, worker cap, qualification table, measured plug-in costs (section 8.9) | `PluginSettings`, `lambda-engine serve`, the host |
| `plugins/catalog.json`, `plugins/quarantine.json` | Superposition's scan catalogue and quarantine | plug-in supervisor |
| `plugins/wine/` | The Wine prefix: Windows plug-ins and their licences (unless `SUPERPOSITION_WINE_PREFIX` names another) | Wine, installers |
| `plugins/vm-catalog.json` | The VM catalogue: the guest's scans, from the VM agent (section 8.9) | plug-in supervisor |
| `vm/` | The Windows plug-in VM: `base.qcow2`, the C: overlay `user.qcow2`, the firmware variables (`nix/vm-module.nix`) | `lambda-vm.service` |

The settings hold the stable engine ID (made at first start), the engine
name, the control port (default 5190), the MIDI input and output names and the Tunnel
interfaces, the optional worker pool size and admission budget, the AES67
interface, the AES67 master priority1 (default 250; none: follow only), the
redundancy role (section 8.8), the block size to ask a local device for
(default 64) and the extra Core Audio devices (UID, name, and input and
output counts when the operator added it, in channel order; section 8.3).
Version 1 to 8 settings migrate without a change of engine ID. Versions 1
to 8 get no extra devices. Versions 1 to 7 get no MIDI outputs. Versions 1 to 6 get the default block size. Versions 1 to 4 get the
standalone role. A version 5
main keeps its side with no peer address: it cannot follow until `serve
--peer` gives one. A version 5 backup's main address becomes its peer
address. A `main-client/` directory becomes `peer-client/`, and a
`retired` marker of a main becomes a `control-side` record of `backup`.

Two engines on one machine need separate data directories and separate
ports. A second engine on a data directory in use does not start: the local
socket is taken.

The data directory can be on its own partition. The NixOS module (section
9) starts the service only after that partition is mounted.

### 8.7 Server and pairing

`server::Server` listens on all IPv4 interfaces on the settings port. It
uses TLS with a self-signed certificate and binary WebSocket messages, each
one CBOR item. A new client pairs once with a six-digit code that the
engine operator reads; after that it uses a stored bearer token and pins
the certificate. The server advertises `_lambda._tcp.local.` over DNS-SD.
Each authenticated session is one hub client. The server does not touch
audio. [remote-control.md](remote-control.md) is the full contract.

Each paired client has an access, stored with its token: full, the mix of
some buses, or view only. The server checks every request of a session
against it (`Access::allows`, one exhaustive classification of every
request, edit and parameter) before the request reaches the hub, and
answers a refused one itself. The local UI, MIDI and OSC have full access.
The control loop answers requests about the paired clients
(`HostRequest::Clients`) through the server's client list, which the hub
holds while the server runs.

`ServerConfig::pairing` lets remote requests make a code. A service has no
operator who reads a prompt, so `Server::listen_local` also listens on the
local socket, `<data>/local.sock` (`server::local`), on the same Tokio
runtime. It accepts a peer only if the peer's user (`SO_PEERCRED`, from
`tokio::net::UnixStream::peer_cred`) is the engine's user or root. A `pair`
request returns the live code, or makes one, also when
`ServerConfig::pairing` is false; remote requests can then use that code
until it expires or a client pairs. The lock after five wrong codes still
applies, and the socket cannot clear it. At start, the server removes a
stale socket that no engine listens on; it refuses one that an engine
listens on. It removes the socket when it stops.

### 8.8 Redundancy

Tunnel's protected flows carry the audio (Tunnel spec
`03-redundancy.md` section 9 and `05-authority-and-routing.md` section 8.8,
accepted 5 November 2026): a receiver plays the main side's flows and, at the
first main slot that is missing, cuts to the backup side's and stays there
(AB-27, AB-29). It returns to the main side only on a `ProtectSwitch` with
side main, which the master sends on an operator's `ProtectSelect`
(ROUTE-92). The Tunnel master decides every switch and tells both engines;
an engine cannot refuse one at the Tunnel level. `lambda_host::redundancy`
is the engine's role. Redundancy needs the Tunnel clock.

**Settings.** The role settings are symmetric (`serve --role`, `--group`,
`--peer`; NixOS `services.lambda-engine.redundancy`): standalone (the
default), or a side (`main` or `backup`) of a protected group with the
other engine's control address. The group is the Tunnel protected group
ID, 1 to 65535; both engines have the same group. The side is fixed: it
says which source endpoint of the group the engine's flows are. Which
engine is in control changes.

| State | Edits | Protected flows |
| --- | --- | --- |
| standalone | yes | not protected; nothing is withheld |
| in control | yes | each rendered cycle of an admitted show |
| following | refused | each rendered cycle while ready (two exceptions below) |

At start, the record `control-side` in the data directory gives the side in
control; with none, the main side. The host writes it at each change of
control. So a restart keeps the state of an engine that saw the last
switch.

**Follow.** The engine that follows is a paired remote client of the engine
in control: a `lambda-client` `Connection` with the credentials in
`peer-client/`. On each new link it says hello. Two engines of different
pre-release builds refuse each other at the hello (`docs/remote-control.md`,
"Versions"): the follower reports `Link` with "the two engines are different
versions; update both to the same version" until a hello passes. It subscribes with a
snapshot (no meters, no telemetry) only while the other engine's host
report says that it is in control, and it stops applying changes when a
report says otherwise. So two engines never follow each other. It applies
the snapshot and each delta to its own engine with `EngineControl::follow`,
with admission as for a client's edit, as it came: no gang fan-out, no solo
rule and no undo-record edit of its own (the engine in control put them in
the delta), and each delta as one revision of its own, so a
`Change::Combined` is one admission and one commit here too. The snapshot and the deltas name
plug-in states by reference (section 6). Before it applies a change, the
follower fetches each state that the change names and its engine does not
have (`EngineControl::missing_states`: plug-in states, scene bodies,
and the target table of each body once the body is there), by hash in
64 KiB chunks
(`GetState`, one request at a time), checks the hash and size and puts it
in its engine's store (`put_state`), which keeps it until the change
commits (section 6): a snapshot may name more states than the recent
store holds. A change whose states pass 120 MiB together is not fetched;
it diverges. The change, and every later change, waits until then, in
order; a state that does not come or has another hash makes a new
snapshot follow, as a change that does not apply. The waiting changes
have a bound and a deadline: 16 MiB encoded (`PENDING_BYTES`), and 10 s
(`SYNC_TIMEOUT`) with no progress (no chunk came and no change applied).
Past either, the follower drops them, reports `Diverged` with the reason
and takes a new snapshot after 2 s. The revisions of the two engines
are separate. It takes a new snapshot after a delta whose revision is not
the next one, after each engine hello (a new link or a new run of the
other engine), 2 s (`RETRY`) after a change that did not apply, and when no
hello or snapshot comes within 10 s (`SYNC_TIMEOUT`). A connection that
closes (for example, before the engines are paired) starts again every 2 s.
After each change of its state, it sends `PeerRequest::Status` on the same
link: the run and revision that its show is at, and why it is not ready.
The host sends its report at once when the role's report changes.

**What a follower changes.** Nothing in its show: only the deltas and
snapshots of the engine in control change it. The role tells the engine at
each pass (`EngineControl::set_following`), before its next tick. At the
start of a follow the engine drops the work of its own changes (the recall
ends that wait, the undo record, the holders of talkback and solos; the
snapshot's recall state replaces them, see "Recalls"), and a
show load or Save as that ends after it changes nothing
(`Failed(NotInControl)`; the copy that the Save as stored goes, as for a
Save as whose show no longer runs). While it follows, a tick commits no set of its
own, and a plug-in's own news does not become a change: a value that the
plug-in instance here reports (its window, or a read after a start) and
that differs from the show's goes back to the plug-in as the show has it;
one that the show does not hold yet is dropped, as the delta of the engine
in control brings that engine's value; a state saved when a window closes
here goes back to the show's state, and `PluginRequest::State` answers the
show's state. So the two shows stay equal and the audio here plays the
show of the engine in control.

**Recalls.** A ramped recall keeps state outside the show: the end of its
ramp (the sets that change when it ends, its scene, when it is due), the
strips that glide to a new membership or hold their mute, and the undo
record. The engine in control is the one source of truth for it. One
place makes its wire form (`EngineControl::recall_state`, in `commit`),
from the queue as it is after the change: the recall updates its ends,
glides, holds and undo record before its commit and puts them back if
the commit is refused, and two ends due in one tick commit one at a time,
each naming the ends still to come. The whole recall state
(`RecallState`, CDDL `recall-state`) goes by reference: its bytes go into
the engine's state store, and a delta (key 2) or a subscription's answer
(key 2) names them, as a scene body is named; the follower fetches them
before the change applies (`missing_states`), so a follower that is
synced has them and "the follower has the recall state" is part of being
synced (`NotReady::States` while it waits). A delta names it after each
change that starts or ends a recall, also an end that set nothing (a
`Change::Sets` with no set), and after each whole show (a Save as keeps a
running recall: the follower takes the show, then the state); a whole
show's state and a subscription's answer also hold the values that ramp
now, as the show holds only their targets. The engine that follows takes
it in place of its own, with the change: a whole show installs with it
(section 6, "acting state"); another change meets it before it applies,
so the change's gains meet its holds, and a refused change puts the
follower's own state back. After a commit, each strip that held or glided
before and no longer holds as it did gets its acting fader and mute, as the
engine in control sent them when it ended those holds. It does not rebuild the state from the change: the
end sets come from the scene body and the ramps at the time of the recall,
which the delta does not hold. The clock: each time in the state counts
from when the engine in control made the message (its commit, or the
answer), and the follower counts it from when the message came, on its own
monotonic clock. So the follower runs at most the link delay behind: an end
6 s into a 10 s ramp is due 4 s after the follower got the state. While it
follows, the engine runs the glides and holds on its own audio but applies
no due end: the delta of the end from the engine in control ends it (its
sets end the waiting ones, and its state replaces the rest). When it takes
over, at a takeover or a hand-over, a due end applies at its next tick and
the others at their time, and Undo takes back the last recall of the other
engine. The hold rule and the acting-state writer (section 6, "Mute
holds") run the same way on both engines. A client other than a follower
may ignore the state; a delta that replays from the history names the
state as it was at its commit, if the store still has it.

**Ready.** An engine that follows is ready when all of these are true. The
host report gives each one that is false (`not-ready`):

1. The link is open and the show is that of the engine in control: a
   snapshot, every plug-in state and scene body (and its table) that it
   names (checked by hash), then
   contiguous deltas, each applied after the states that it names. A
   change that waits for a state does not count (`NotReady::States`): the
   follower's status names only the revision up to which it applied every
   change, so the engine in control releases control only after the
   follower has the states of every edit.
2. The same inventory: the capabilities of the engine in control give the
   same FX kinds that run (not placeholders; `not-ready` 3). Each plug-in
   of the show loads here as there: every 2 s (`PLUGIN_CHECK`) the
   follower reads its own catalogue and, over its link, that of the engine
   in control (`PluginRequest::Catalog`, so no new message carries it). By
   the catalogue rule (the same reference, else the same class and
   platform), for each plug-in in an insert of the show: one that neither
   engine has is no reason (both pass dry audio); one that only the
   engine in control has is `PluginMissing`; one that only this engine
   has is `PluginOnlyHere` (a takeover would make that insert wet); one
   at another version is `PluginVersion`; and one on both whose rack here
   is not `Running` (it starts or recovers, or plays its fallback:
   quarantine, a failed worker, no runtime) is `PluginFallback`, each by
   the plug-in's name, as the Setup screen shows it. Until the other
   catalogue came, a show with plug-ins is `Syncing`. The rack state of
   the engine in control is no reason: when it passes dry audio and this
   engine would not, a takeover is the repair, and that engine's own host
   report shows its rack in fallback to its operator. Its declared
   latency is the show's reserve, the same on both. The plug-in states are
   in the follower's store (1), so a takeover loses none.
3. The same latency for every alignment group: the declared latency
   (`not-ready` 4), then each group's latency in the capabilities
   (`not-ready` 16, the first group that differs).
4. Valid inputs: a session runs on its clock, and its show is admitted.

The other engine's capabilities (2 and 3) are those of its last link. While
the link is down they can be stale (the other engine may be dead), so the
role compares them only on an open link.

**Withhold.** `IoSide::process` returns true only for a block that the lead
rendered. The Tunnel app calls `CycleWithhold::withhold` for each cycle
without one: no engine (a start failure, a DSP fault backoff, `DspHalted`),
a cycle of another size, a missed block (a late lead or a failed DSP task),
and a stopped engine. It also withholds each cycle while the role's send
flag is false. The role sets the flag at each control pass: in control,
while its show is admitted; following, while it is ready. Attaching a new
engine clears the flag, so a new session sends from the next pass. The flag
is one atomic; the app reads it at each cycle. So a dead or unready engine
gives missing slots, never valid silence.

A follower sends each rendered cycle in two more cases, because receivers
can cut only to a side that sends:

- The master selected the backup side, and this is it: receivers never
  leave the backup by themselves (AB-29). The main side stops being in
  control at the switch, so the backup is not synced until it takes
  control; a withhold then was silence at every receiver.
- The follower was ready when its link went down, and the link is the only
  reason now: it keeps the show of the last link, and the engine in control
  may be dead. A kill of the main also cuts the link, and during a cycle
  change receivers are disarmed until T + 1 s; a withhold then left them no
  valid side. Any other reason withholds until it is ready on a link
  again.

**Switches.** Only an accepted `ProtectSwitch` of the engine's group
(`SwitchEvents`, Tunnel AB-32) changes the state. The control loop reads
them at each pass, and before it answers a claim. Loss of the link between
the two engines changes no state. Commands for another group have no
effect.

**Side repair.** The master does not repeat a switch to a sender that it
could not reach, and repairs only receivers from their Status (ROUTE-91).
So once a second (the host's check) the role asks the master for the side
that it holds for each group (`Query protection`); a side that differs from
the last one seen comes as a `ProtectSwitch`. A reply is dropped if a switch
came while it was on its way. In the simulated system, after a 1 s loss of
the main's links, the old main followed the backup 140 to 150 ms after its
link came back; before this repair both engines stayed in control. The first
reply also tells an engine that starts which side receivers play.

- Side backup. The main side, if it is in control, gives up control at
  once: it refuses edits and follows the backup side, with no operator
  command. The backup side claims control (below) and takes it when the
  main side releases, at once if its link is down, or after 1 s
  (`CLAIM_TIMEOUT`) with no release. It must take control: receivers never
  leave the backup by themselves (AB-29).
- Side main (a return). The backup side, in control, keeps control. The
  main side claims control only while it is ready, and takes it when the
  backup side releases. A main side that is not ready stays out of control
  and withholds its flows, because it is not ready. Receivers then see
  missing main slots and valid backup slots, cut back to the backup by
  themselves (AB-27) and report it, and the master switches the group to
  the backup again (ROUTE-90). The backup side keeps control throughout.

**Claim.** The engine that the master selected sends `PeerRequest::Claim`
on its follow link every 100 ms (`CLAIM_RETRY`) until it is released. The
engine in control releases (`Response::Released(revision)`) only after it
has accepted the same switch (else `Failed(NotSwitched)`) and only when the
claimant's last status is ready at its current run and revision (else
`PeerNotReady`). It then refuses edits and follows. The release comes after
every delta up to that revision. After it, the claimant reads only the
answers to its state requests and the deltas up to that revision: it
applies the changes that still wait for plug-in states, and takes control
when none waits, so it takes control with every edit. An engine that
already gave up control at a switch to the backup answers a claim with its
last revision, and still answers the state requests of the backup. The
backup takes control without them only when the link goes or 10 s
(`SYNC_TIMEOUT`) after the release; then, as when it takes control with
the link down or after `CLAIM_TIMEOUT`, its host report counts the
changes that it knew of and did not apply (`lost`, redundancy-report key
5; a snapshot that it never applied counts as one). This is control
state only: the backup that the master selected sends each rendered cycle
throughout, so receivers miss no sample. After a return, the roles are as at the start, with the same
rules, so control can go back and forth with no lost edit while both
engines run and their link is open.

**Hand-over.** An operator asks for a switch with `Request::HandOver`
(`lambda-engine hand-over` on the engine in control, or the UI's "Return to
main" on a backup in control). The engine in control refuses it with
`PeerNotReady` and the reasons while the other engine is not ready, also
with `PeerNotReady([Syncing])` while the other engine's last status is not
at the current revision (an edit committed here that its status does not
show yet, with every state), and with `Failed(NotInControl)` on the engine
that follows. Else it asks the master
to select the other side (`ProtectSelect`, Tunnel ROUTE-92) and answers
`Done`. The switch then comes back as a
`ProtectSwitch`, as above. A `ProtectSelect` from elsewhere (for example,
another master client) is a forced switch and follows the same rules.

**Promotion.** At a takeover or a hand-over, every client of the engine
that was in control is gone for the engine that takes control: it never
saw their links, and cannot tell whose talkback or solo a switch was. So
what only a client could release goes to a safe state, as for a client
that detached (`EngineControl::set_following(false)`): at its next tick the
engine commits talkback off and every solo off on a cue bus whose solo in
place is armed (such a solo mutes the mix); solo in place stays armed. The
engine that gave up control does the same for its own clients when it
starts to follow (it drops their holds; its next delta from the new engine
in control turns them off). A client that connects to the new engine sees
that state: its Talk button shows off. The rest, decided one by one:

| Held in memory | At promotion |
| --- | --- |
| Talkback that a client or a surface turned on | off (above) |
| Solos on a cue bus with solo in place armed | off (above) |
| Solos on any other cue bus | stay: they only feed that cue output; a client sees and clears them |
| The generator | stays as the show has it: it is show state that any client may turn off, and the audience heard it on the engine before; the top bar shows it |
| Solo in place armed, the cue dim, the cue idle source, the virtual soundcheck | show state: they stay, replicated; the top bar shows the armed ones |
| Dim on talkback | follows talkback: off |
| Key listen | each client's subscription: off until a client of the new engine asks for it |
| A surface lock, the personal mix view, the cue bus choice | each client's own state, on the client: no change |
| A recall that runs | the replicated recall state ends it here ("Recalls") |
| The recall fault notice | only on the engine where the recall ran: it does not move |
| Uploads in progress | on the engine they went to: a client starts again at offset 0 on the new engine |
| Storage jobs | bound to their show instance: promotion starts a new one, so a late job changes nothing and fails (`ShowChanged`, or `NotInControl` on the engine that follows; a stored Save as copy goes) |
| The Mackie surface, MIDI learn, OSC feedback | each host's own: the surface of the new host shows its show from its own state; a learn that ran on the old host ends |
| The player and a running recording | each host's own: see "Protection limits" |

**Protection limits.** The player and the recorder are each host's own: a
follower does not play the file of the leader's player and does not record
its take. So while the running show reads player tracks now (a channel whose
active source is patched to a Play track: a source B patch of a channel
on source A does not count until virtual soundcheck or the operator
switches it to B; a cue bus's external input that is on; talkback with a
bus to open into; a tie line) and
the player of the engine in control holds a file, its redundancy report
carries `ProtectionLimit::Playback` with the first use by name ("Playback
is not protected: Play 1-2 feeds Walk-in"), and while a recording runs
there, `ProtectionLimit::Recording` ("Recording is not protected:
take-007.wav stops at a takeover"; redundancy-report key 6). The engine
that follows repeats the limits of the engine in control in its own
report. The UI shows each limit in the redundancy notice next to the
readiness, so the hand-over action names it before the operator uses it,
and in the top bar's safety states while it holds. A limit is a warning
beside "ready", never a not-ready reason: a follower that is not ready
withholds its flows and refuses a deliberate claim, and a takeover on a
fault must still happen, also for a show that plays a file. A shared or
synchronised player is out of scope.

**Edits.** While the engine follows, the control loop answers each
transaction, parameter set, combined change, scene request, show load, new
show, save as and library rename (a rename renames the running show when it has the ID) with
`Failure::NotInControl`. Subscriptions, the other show requests (list,
save, upload, download, delete) and preset requests work, so a client can
watch it. Preset requests never change the running show. The MIDI and OSC inputs are hub clients, so they get
the same refusal.

**Tunnel adapter.** `tunnel::protect` implements the three hooks of the
role with the Tunnel API (section 8.5):

```rust,ignore
pub trait CycleWithhold: Send {
    /// Network thread, at most once per cycle. Real-time.
    fn withhold(&mut self, block: &mut tunnel_host::audio::Block<'_>);
}
pub trait SwitchEvents: Send {
    /// Control thread, at each pass.
    fn next_switch(&mut self) -> Option<ProtectSwitch>; // group, side
    /// Control thread, once a second. Must not wait.
    fn check(&mut self) {}
}
pub trait ProtectSelect: Send {
    /// Control thread. Sends ProtectSelect(group, side); must not wait.
    fn select(&mut self, group: NonZeroU16, side: Side) -> Result<(), SelectError>;
}
```

- `Withhold` calls `Block::withhold` (a flag in the block). A standalone
  engine gets `NoWithhold`.
- `TunnelSwitches` reads `Device::take_protect_switches` and maps Tunnel's
  `GroupId` and `Side` to `NonZeroU16` and the protocol's `ProtectSide`.
  Its `check` is the side repair above.
- `ClientSelect` calls `Client::protect_select` and drops the reply handle:
  the client sends and retries the request on its own thread, and the
  switch comes back as a `ProtectSwitch`. A master that refuses it (for
  example, a group that is not set) gives no switch, so the role does not
  change. Before adoption the hand-over fails with `NoMaster`.

**Protected group.** The group is system state on the master
(`SetProtection`, ROUTE-86), which replaces every group. Neither the Tunnel
CLI nor the desktop Network screen sends it yet. `lambda-engine protect`
does, from either engine, as that engine's user: with no options it prints
the engine's "Lambda outputs" ID; on the other engine, `protect
--peer-endpoint ID [--master IPv4:PORT]` reads the master's groups, keeps
the others (it drops an old group with the same ID or one of the two
endpoints) and sends them with this group (`redundancy::set_group`).

**Simulated checks (plan P5).** `tests/protected_sim.rs` runs two engines
with the same show, a Tunnel master that is neither engine, and two
receivers that check every presented sample, in virtual time at 48 kHz. It
uses the production app, withhold, role and Tunnel adapter; it models the
host's control loop. Measured:

| Case | Result |
| --- | --- |
| DSP halt with the process alive | 0 missing samples; both cut 84 samples after the halt; the backup in control 10 ms after it |
| Takeover, then return | the backup takes edits, the old main follows; each return loses no edit and no sample (cut 24 samples after the hand-over) |
| Main's links lost (1 s) | 0 missing; cut after 72 samples; the old main follows 140 to 150 ms after its link returns |
| Loss at one receiver | 0 missing; every receiver on the backup 24 samples (0.5 ms) after the first cut |
| Blocked report | split mix after 48 156 samples (1.003 s); no engine switches |
| Main killed | 0 missing; cut after 72 samples; the backup takes edits 5 ms (one control pass) after the kill |
| Cycle change of both engines | no switch; plays 348 samples (7.2 ms) after T |
| Kill at T of a cycle change | every receiver switches 48 000 samples (1.000 s) after T (AB-30); silent before, by design |

Click size: the two engines' outputs match sample for sample, so at every
cut the step from the main's last sample to the backup's first is the
signal's own step (here −21 to −26 dBFS, the step of the −6 dBFS test
sines at 1 and 1.5 kHz), and the cut adds none. With D11 (no media time for parameter changes), a
change that reaches the two engines at different times can make them
differ; that click is not measured here.

**Clients.** Each engine has its own server, pairing and saved-engine entry
on the desktop. Pair the desktop with both. After a takeover, connect to
the backup from the saved engines (a manual reconnect, plan P5). Pair the
two engines with each other once, each way: `lambda-engine pair` on one,
then `lambda-engine pair-peer --code CODE` on the other, as that engine's
user.

**Known limits.**

- An engine that is down during a switch (kill -9 or power loss of the
  main) starts from its `control-side` record, so a main that died in
  control starts in control. The side repair corrects it at its first
  check after adoption, about 1 s after the start; until then both engines
  accept edits. An engine whose Tunnel device misses a command is corrected
  the same way once it reaches the master again. When neither engine can
  reach the master, each keeps its role (Tunnel section 9.8).
- A return does not check the slot that it cuts at (Tunnel AB-31). If a
  receiver has no valid main slot yet (the main has just started its
  session, or the receiver's link has just come back), it presents one
  slot of zeros and cuts back to the backup, and the master switches the
  group back. The operator returns once the main plays again.
- A cycle change of one engine only (a flow of another packet time to the
  main alone) changes its block and its latency: the other engine is not
  ready (`Latency`) and withholds until both run the same cycle, so the
  group is not protected then. Route each input to both engines.
- After a cycle change the new session must play within 1 s of T, or
  receivers switch to the backup when they arm again. The host starts it at
  the next pass; the engine start time counts, and a block size with no
  calibration table measures one first. Calibrate each cycle size in
  advance.
- A takeover while the main is down loses the edits that did not reach the
  backup. A takeover with the main alive and the link open loses none,
  unless the release takes more than `CLAIM_TIMEOUT`.
- Parameter changes at a media time (D11): the two engines' outputs do not
  match, and the cut is hard.

### 8.9 Plug-in supervisor

The product plan's section 04 and phase P2. `lambda_host::plugins` (Linux
and macOS) implements the engine's `RackHost` with Superposition's code.
It does not copy it: the lane is `sp-rack-lane`, the banks and the clock
are `sp-shared-memory-os`, the processes, the scanner, the quarantine and
the worker control pipes are `sp-supervisor`, and Wine is `sp-wine`
(Linux only). `HostConfig::plugins` names the helper directory; without
it, plug-ins are placeholders. `lambda-engine serve` and the desktop app
use `plugins::helper_dir`: `LAMBDA_PLUGIN_HELPERS`, else
`../libexec/lambda` beside the binary (the Nix package), else the
binary's directory. The directory holds `sp-plugin-worker` and
`sp-plugin-scanner`, and on Linux also `windows/sp-plugin-worker.exe`,
`windows/sp-plugin-scanner.exe` and `wine-bridge/`
(`nix/plugin-helpers.nix` builds them from the Superposition source,
against the pinned Wine; on macOS it builds only the native helpers).

**macOS.** The supervisor runs native workers only: Wine, the Windows
scanner, Xvfb and core pinning are Linux only, and the engine keeps
Windows plug-ins as placeholders (section 5.1). The banks are POSIX shared
memory (`/sp-<pid>-<nonce>-<id>`); the host creates them and unlinks each
name when it drops the bank, so a host that is killed leaves its names
until the next restart of macOS. The lane wakes a worker with
`os_sync_wake_by_address_any` (macOS 14.4 or later). The helpers and the
test plug-ins need no signature other than the ad-hoc one that the linker
adds.

**Threads.** `RackHost` runs on the control thread. `open` makes the first
segment's bank pair and the lane (both mappings), touches every page of
both banks that the real-time path uses, and hands the rack to the
supervisor thread (`lambda-plugins`); it does not wait for a worker. Every
other call is a command on a channel, except `catalog`, `params`, `live`
and `take_news`, which read the supervisor's shared state under its lock.
Only `save_state` waits for an answer (5 s at most). The supervisor thread scans first, then serves
commands and checks its racks every 2 ms. While racks start, a thread of
each rack of the batch waits for that rack's workers ("Workers"). Bank creation and bank reset run
only on the control and the supervisor threads, never on a DSP thread.

**Scanning.** At start the supervisor scans the native VST3 folders and,
on Linux, the Wine prefix's VST3 folder (and
`SUPERPOSITION_WINDOWS_VST3_PATH`), one isolated scanner process per
bundle, with the persistent quarantine (3 failures). The native folders
are `HostConfig::vst3_folders` (`SupervisorConfig::folders`: only their
direct `.vst3` children), or by default the system's standard folders:
`VST3_PATH`, `~/.vst3`, `/usr/lib/vst3` and `/usr/local/lib/vst3` on
Linux; `/Library/Audio/Plug-Ins/VST3` and `~/Library/Audio/Plug-Ins/VST3`
on macOS (`VST3_PATH` has no effect there). Tests and measurement runs
give their own folders.
On Linux `PluginHost::start` starts a private Xvfb display
(`SUPERPOSITION_XVFB` or `Xvfb` on `PATH`) before the supervisor thread,
and the window streamer on it ("Streamed editors"). Windows scans, Windows
workers and native workers (`ProcessSupervisor::set_display`) use it; no
child gets the user's display. The catalogue holds the classes with a main audio input and output
of one or two channels. A bundle that does not load is a note
(`Plugins::notes`, which `serve` prints). Plug-ins are installed on the
appliance from the console or over SSH; then a client asks for a new scan
(`HostRequest::ScanPlugins`, "Scan again" on Setup), with no engine
restart. The scan runs on the supervisor thread. Running workers keep
playing; a rack that needs a new worker, a value or a state waits until
the scan ends. A slot switch does not wait: during the scan every lane
answers `Unavailable` (`LaneShared::unserved`), so the engine plays the
rack's fallback at once, and the first pass after the scan applies the
switch. The scan keeps the private display, which running Windows
workers use. After it, `PluginRequest::Catalog` answers the new
catalogue. Plug-ins in the Windows VM install through
`Plugins::install_in_vm` (below); there is no other remote installer in v1.

**Workers.** A rack's plug-ins split into segments, runs of one platform.
Each segment has one worker process (native, or the Windows worker under
the pinned Wine) and a bank pair. Workers start last to first; each is
pointed at the next segment's bank (`Rechain`), so the host publishes to the
first segment only. On Linux a worker is pinned to the plug-in cores; on
macOS the system places it. Its plug-ins
are loaded with `RebuildRack`, then each state and value is restored. A
rack whose plug-ins are not in the catalogue (yet) waits and is tried again
every 2 s; the engine plays its fallback.

Racks that wait for their workers start together, at most half of the CPUs
(1 to 8, `start_batch`) in one pass; the others start in the next passes,
so the workers that load take no more CPU time than that from the racks
that play. The supervisor first starts the worker processes of the batch.
Then a thread of each rack waits for its workers, last to first, and
configures and links them, so the workers of different racks load their
plug-ins at the same time. A batch starts in about the time of its slowest
rack, not in the sum: 8 native racks play 18 to 25 ms after the show, 12
Windows racks 0.22 s (Ryzen 5 9600X, the test plug-ins). A VM rack starts
through the agent, alone.

A worker that its rack no longer needs (a closed rack) loses its control
pipes, and a worker ends itself when they close. The supervisor does not
wait for it, also not when it hangs: it reaps it at a later
pass, or kills it after 2 s (`STOP_GRACE`). A worker that nobody asked to
stop (a replaced one, one that failed its start, a switch or a window
request) is killed at once: the 100 ms that Superposition's `stop` gives a
child to exit would only delay the replacement. The worker takes every
rack index of the control protocol (0 to 63), so the worker ABI limit of
64 racks is the real one. A worker refuses a request that needs its main
thread, while an editor holds that thread, only when audio blocks run: a
worker that starts on a loaded machine waits for the thread.

Every Wine process, and every worker on the private display, renders in
software and loads no hardware Vulkan driver
(`sp_wine::SOFTWARE_RENDERING`: `LIBGL_ALWAYS_SOFTWARE`,
`VK_LOADER_DRIVERS_SELECT`). The private display has no GPU, but Mesa and
the Vulkan loader probe the host's GPU first; with a GPU in runtime
suspend each probe takes seconds, and the first Windows worker of an
engine start came 5.3 to 5.8 s late on such a machine (now 65 ms). A
plug-in that asks for Vulkan gets Mesa's software driver, where that is
installed. The X server keeps off the GPU with an empty EGL vendor list
(`__EGL_VENDOR_LIBRARY_FILENAMES`): its GLX then opens no device and
lists Mesa's fixed software configurations, so the display is there after
20 ms (1.6 to 3.4 s before, on such a machine, at every engine start).

The host asks rtkit for a Wine worker's real-time priority only when
`RLIMIT_RTPRIO` does not let the worker set `SCHED_FIFO` itself. With
both, rtkit replaced the worker's `SCHED_FIFO` by its own lower
`SCHED_RR` with reset-on-fork, and the worker's next change of its
scheduling failed (`EPERM`) and ended the worker: Windows racks lost
their workers at the first control request.

**Lane mapping** (`plugins::lane`, the engine's `RackLane` over
`sp_rack_lane::RackLane`; the lane's fader is not used, the engine keeps
its own gate, dry delay and fades):

| Engine call | Lane |
| --- | --- |
| `fresh_worker` | `begin_block` (advances the bank handoff), then true once for each worker that the supervisor installed, when the gate is open |
| `publish(input, bypass)` | `publish(block, deadline, fill)`: the strip into the request slot, a bypass event (`BLOCK_EVENT_SLOT_BYPASS`) for each plug-in whose bypass changed (all of them for a new worker), the read deadline |
| `read(output)` | `consume`: a completion is `Ready` with `worker_latency_samples`; a deadline miss is `Late`; a malformed completion, or a miss after the supervisor saw the worker exit, is `Fault` |
| `wake` | the lane's futex wake |
| `set_window` | the window for the deadline |
| `switch(off)` | writes `sequence << 8 \| off` to `LaneShared::wanted` (a new sequence for each new set); `Done` when `LaneShared::running` holds that value; `Unavailable` while `LaneShared::unserved` (a scan, or a rack that gave up); `Fault` (and the lane's gate closes) when the first worker exited |

The engine's trait needs `Sync` because `wake` runs on the thread that ends
the strip's layer, and Superposition's lane is only `Send`. The lane sits in
a `Mutex`: the `&mut self` calls use `Mutex::get_mut`, which does not lock,
and `wake` uses `try_lock`, which never waits and always succeeds, because
the engine never calls two methods of one lane at the same time. On macOS
std's `Mutex` allocates its pthread mutex at the first lock, so the lane
locks it once when it is made, on the control thread. The allocation
checker covers these calls (`plugins::lane` tests, on Linux and macOS).

**Deadline.** The read deadline is the publication tick plus the rack's
window (`RackSpec::window`). The read in the same layer of block N + 1
comes at the start of block N + 1 at the earliest, and the publication of
block N comes at most at the admitted end of the rack's layer; so the
window is a lower bound of the time to the read while the schedule holds
(a late block start shortens it by its lateness). Segments of a mixed rack
derive their own deadlines from it (`Hop`). A one-segment worker does not
use the deadline; only the read decides. So a measurement that needs a
shorter window than its show has caps it (`HostConfig::rack_window_cap`,
`best_path --rack-window`): the lane then counts a completion that the
worker published later than the publication plus the capped window as a
miss (`Read::Late`, the gate closes, the worker is replaced), as if the
read came at the deadline. Products leave it `None`.

**Block times.** At each `Ready` read the lane records the worker's time
for the block, from its claim of the request to its completion (the bank's
`BlockTiming`), in a histogram of relaxed atomics: 2 µs buckets to
8.19 ms, the last bucket also holding every longer time, and the largest
time exactly. No allocation, no lock. The lane also keeps its window
there. `Plugins::take_block_times(strip)` reads and clears it on the
control thread (the block count, the largest time, the 99th percentile
to 2 µs, the window). The lane gives one time for the whole first
segment, not one for each plug-in. Only the compatibility check reads
this histogram. The lane also gives each time to the engine
(`Read::Ready::time`), which keeps its own per-period histogram for the
rack report and the measured cost (section 5.1, "Report" and "Plug-in
cost").

**Replacement.** A miss or a fault closes the lane's gate, and the lane asks
for a quiet bank. When it is quiet, the supervisor kills the first
segment's worker, resets the other bank, starts a new worker there with the
plug-ins' last states and values, links it to the next segment, counts it
for `fresh_worker`, and hands the bank to the lane. When the lane has
switched, the supervisor resets the old bank. A later segment whose link
failed (`chain_link_failures`) is replaced the same way, and the segment
before it is pointed at the new bank. A rack gets at most 5 replacements in
60 s; after that it stays in its fallback until it is opened again, and no
pass serves it: its lane answers each slot switch `Unavailable`. A
failure of a one-plug-in segment counts against that plug-in in the
quarantine (a crash if the process exited, else a hang), except while the
plug-in's window is open, opens or closes: an editor fault is not the
plug-in's. The window closes with the worker, its state is `Failed` with
the reason, and the next failure counts.

**Latency changes.** VST3 reads a plug-in's latency at activation. When a
plug-in asks for a restart with `kLatencyChanged`, the supervisor
re-activates that slot (`DeactivateSlot`, `ActivateSlot`), and the worker
reports the new latency; a slot that is off is left off. The engine compares it with the reserve (section
5.1): inside the reserve the rack keeps playing at the declared latency;
the re-activation can click. Above it the rack plays its fallback.

**Values and states.** `set_value` writes the value with `WriteParameter`.
`set_state` decodes the show's state blob and restores it
(`DeactivateSlot`, the state transfer, `ActivateSlot`). The engine gives
the host each state's bytes from its store: `RackSpec::plugins` has them
attached, and `set_state` gets the bytes. A worker's control frame holds
about 1 MB, so the transfer moves each VST3 stream in 256 KiB chunks
(`sp-protocol` `MAX_STATE_TRANSFER_CHUNK_BYTES`, at most 32 MiB for one
stream); a 16 MiB state fits. `save_state`
captures both VST3 streams. The blob is CBOR `[1, component, controller]`.
The supervisor keeps each plug-in's last state and values for a new worker.
A new worker loads the plug-ins (they start active), restores each state,
then writes the values to the active slot. The values wait in the
plug-in's parameter queue, and the first real block delivers them at its
frame 0. The supervisor does not turn the slot off and on around the
values: Superposition's activation sends queued values in a process call
with 0 frames, and a plug-in can ignore that call (the DPF test plug-in
does). The engine plays wet audio only after three valid blocks, so no
audible block has the plug-in's defaults. The supervisor restores every
value as the show holds it. A value that makes a plug-in fail makes each
new worker fail too, until the replacement limit (5 in 60 s) stops the
rack. The test plug-in acts on Crash and Hang only after its first block,
so a new worker survives them; the replacement test reads the new
worker's own Crash and Hang values (its live metadata, newer than the
fault), so it proves that the replacement restores them and not only
Gain. Limits: the queue holds 4096 changes per
block (vst3-host); a plug-in whose latency depends on a value reports the
new latency after its first block, and the supervisor then re-activates
it (latency changes, above).

**Slots that are off** (section 5.1). `RackSpec::plugins` holds the
disabled plug-ins of a rack too. A new worker loads them, restores their
states and then deactivates them (`DeactivateSlot`); their values wait.
Every pass the supervisor compares `LaneShared::wanted` with the request
that it applied: for each slot that changes it sends `DeactivateSlot`, or
`ActivateSlot` and then the state that came while the slot was off (if
one did: the restore above) and the values that changed while it was off
(every value after a state or a new worker), so the values reach an
active slot (the rule of the values above). Then it writes
`LaneShared::running`. A request whose mask equals what the slots run (a
switch reversed before its answer) changes no slot and is answered at
once. The engine publishes no block meanwhile, so a stalled
`setActive` is no miss; a switch that takes longer than the engine's
switch wait (250 ms) plays the rack's fallback until it is done. A worker whose pipe runs an editor request waits
for the next pass. A slot that goes off asks its open window to close. A
command that fails stops the worker: its replacement starts with the
asked slots. While a plug-in is off, `set_value` and `set_state` keep the
value and the state for the activation and send nothing.

**Live state** (`plugins::live`). After a worker starts, the supervisor
reads each parameter's live metadata from the running instance
(`ParameterMetadata`): the flags that the scan does not have (hidden, list,
bypass, read-only), the value and the plug-in's display text of it (without
the unit). A control request takes tens of microseconds: each thread of
the worker that a request passes is woken for it, and none polls. One
value write takes about 10 µs, and the 39 parameters of ZaMultiCompX2 are
read 6 ms after its rack opens (Ryzen 5 9600X, 64 frames at 48 kHz). The
supervisor spends at most 1 ms per pass on these reads (`METADATA_BUDGET`), so it
never holds the thread, and 25 ms (`OPEN_METADATA_BUDGET`) while an editor
waits to open for them. When every parameter was
read, `RackHost::params` gives the live list instead of the scan's. After a
value changes (a write, a state, or a change that the plug-in reports), the
supervisor reads that parameter again: a written value in the same pass
(the text is there about 0.1 ms after the write), a
change that the plug-in reports within 50 ms. With the meter frame (33 ms),
a display text lags its value by up to about 100 ms. Some plug-ins show a
written value, in the value and the text that they report, only after they
played it (a DPF plug-in with no window does). So the supervisor reads a
written parameter once more, 50 to 100 ms after the last write and after
the plug-in played two more blocks. The values that a new worker gets
before its first block are read again in the same way.

**Window edits.** The worker publishes the latest value of each parameter
that the plug-in changes itself (an edit in its window, its output
parameters, a controller refresh after a restart) in the bank's parameter
feedback table (`ParameterFeedbackBank`), as Superposition's own app reads
it. The parameter of the newest window edit is the touched one
(`PluginLive::touched`). Every 50 ms (`FEEDBACK_POLL`) the supervisor reads the table of each
slot. A new value of a writable, visible parameter that differs from the
value that Lambda knows (the show's, else the live read's) is a window edit:
the supervisor keeps it as the plug-in's value and gives it to the engine
(`take_news`), which commits it as a parameter set. The engine then sends
the set back (`set_value`), before it does anything else; that write is
the echo, and the plug-in has the value already. The echo filter is in the
control thread's handle (`Plugins`), where a take and its echoes are in
order: `set_value` drops a write that repeats a value of the last take,
once. A new take forgets the last one, and a different write to the
parameter ends its echo time, so a value that the engine did not send back
(the show held it already, or refused it) never drops a later write of the
operator. A newer window edit that waits for the next take stays when an
echo is dropped, so the control does not jump back while the operator
drags it. A committed value (`set_value`) that is no echo removes the
news of its parameter that the engine did not take yet (a window edit, an
adopted value): that news is older, and the engine would commit it after
the value and write the old value back. The handle removes it when it
sends the value, and the supervisor again when it writes the value. One
case stays open: the operator sets a parameter to a value that a take just
gave and the engine did not send back, and a window edit of that parameter
came in the same meter interval. Then the window edit stays. A value that Lambda
does not know yet is not an edit, so a worker start does not fill the show
with defaults. Hidden and read-only parameters never become show values;
the state that the window close saves holds them.

**Editors.** An editor request runs on the worker's control pipe with the
non-blocking pair (`begin_request`, `poll_request`): `OpenNativeEditor`,
or `FocusNativeEditor` when the window is open, and `CloseNativeEditor`.
Open and close have Superposition's 30 s timeout. While a request runs,
the pipe is busy: values and states for that worker wait and go when it
ends; a state save answers nothing. An open waits until every parameter
was read once, so a window edit always has a known value. Every 250 ms
(`EDITOR_POLL`) the supervisor asks the worker whether an open window is
still open (the preview poll, with no picture moved), so a window that the
operator closes reads closed. When a window closes and the plug-in has a
state in the show, the supervisor saves the state for the engine. The
engine keeps its bytes from the moment they come (section 6) and commits
it as its own edit; when it refuses one (a model rule or
`Limit::Message`), the show keeps the earlier state and the plug-in's live
state gives the reason (`PluginLive::refused`), which the plug-in page
shows, until the engine keeps a state of that instance. A refused open is
the reason in the editor state (`EditorState::Failed`). A
request that the worker does not answer leaves its pipe closed: the
supervisor stops that worker, without blame in the quarantine, and the
rack gets a new worker as after a fault. A window dies with its worker: a
new worker, a replacement or a new rack (an insert removed or added) reads
closed. A bypass does not touch the window.

On Linux the window opens on the private Xvfb display, and the host
streams it to the clients (`EditorMode::Stream`). On macOS the worker
keeps the window off the desktop and streams it itself
(`EditorMode::Stream`); without the stream (the socket does not listen),
the window is the worker's own window on the engine's screen
(`EditorMode::Screen`).

**Streamed editors** (Linux and macOS, `plugins::stream` and
`plugins::picture`). One relay serves both systems; only the source of the
pictures differs.

- *macOS source.* `PluginHost::start` listens on `editors.sock` in the
  plug-in directory (in `/tmp` when that path is longer than a socket
  allows) and gives it to the workers through Superposition's supervisor,
  with editor windows hidden (`set_editor_stream`, `set_editors_hidden`:
  the environment variables `SUPERPOSITION_EDITOR_STREAM` and
  `SUPERPOSITION_EDITOR_HIDDEN=1`). Each worker connects and serves the
  window-stream session of its own editor windows: it opens an editor in a
  window that it never orders onto the desktop and never focuses (the
  worker is an accessory process: no Dock icon, no window list). The
  window ignores the plug-in's own calls that order it in (DPF's pugl
  makes its window visible and raises it) and tells the plug-in that it is
  visible (pugl draws only then). The worker pictures it from the window
  server, through ScreenCaptureKit: the process's own shareable content
  (`getCurrentProcessShareableContent`, macOS 14.4; its header: "windows,
  displays and applications that are available to capture by current
  process without user consent via TCC", so no Screen Recording
  permission is asked), a filter of the one window
  (`initWithDesktopIndependentWindow`), and `SCScreenshotManager`
  screenshots as BGRA sample buffers. That pictures views that draw with
  Core Graphics, OpenGL or Metal (VSTGUI, DPF's OpenGL and JUCE were
  checked). One screenshot of 1200 × 750 points takes about 20 ms (M4
  Pro), so up to two are on their way: one starts at most each 20 ms
  while the pictures change or input comes, each 100 ms after 1 s
  without either. Each new picture goes out as soon as the worker's
  stream thread wrote the one before: a window that changes all the time
  gives about 35 pictures a second, each about 15 ms after the plug-in
  drew it. A capture stream (`SCStream`) gives none of a window that is
  not ordered in (its frames say "suspended"). When the window server gives no
  picture, the worker copies the views with `cacheDisplayInRect`, which
  has Core Graphics content only. Input goes to the views as `AppKit`
  routes it, because `-[NSWindow sendEvent:]` drops the mouse events of a
  window that is not ordered in: a press goes to the view under it, which
  takes the drags and the release; moves and the wheel go to the view
  under the pointer; keys to the first responder. A native control with a
  tracking loop (`NSTextView`, `NSSlider`) gets a release in the event
  queue with each press, so a click works there but a drag does not.
  Plug-in views draw their own controls and follow drags. The relay says
  hello on a worker's session only while a client holds an open editor
  (from its `OpenEditor` to a `CloseEditor`) or watches a picture, and
  hangs up when none does, so an idle worker pictures nothing. The hello
  comes with the open, so the worker pictures the window as soon as it is
  there, before the client sees `Open` and asks for a picture. After a
  hang-up the worker connects again at once (after a failed connection, or
  one without a hello, in 1 s), so the next open is not held up. A window ID is the macOS window number,
  unique across workers. An editor whose picture stays one flat colour for
  2 s from its first picture is one that the stream cannot picture. The
  relay then asks
  the supervisor to show it on the engine's screen (`FocusNativeEditor`,
  the one request that shows a hidden window), its state is
  `EditorState::OnScreen`, and no more pictures of it come. A worker whose
  socket did not listen shows editors on the screen, as before.
- *Processes (Linux).* `PluginHost::start` starts `sp-window-streamer` (beside the
  worker in the helper directory) on the private display: `--listen` a
  socket in the temporary directory, `--max-fps 60`, the display's
  `XAUTHORITY`. It is ready when it prints `listening`; closing its stdin
  stops it (a kill after 1 s covers a hung one). The relay connects as its
  one controller. With no streamer binary, or a streamer or display that
  does not start, there is no stream: the capability is absent, a note
  says why, and audio is not affected. A streamer that goes later makes
  every picture request answer `Failed(Unsupported)` and a note; the
  capability stays until the next start (it is not restarted).
- *Threads.* The relay thread (`lambda-editors`) owns each session's write
  side, the windows' pixels (Superposition's `WindowStreamClient` decodes
  the zstd tiles) and each client's picture state; a reader thread
  (`lambda-editors-read`) per session reads it. The control loop gives the
  relay the clients' `Picture`, `StopPicture` and `Input` requests and the
  `OpenEditor` requests (for the holder), and sends the answers that the
  relay made at each pass; it never waits for the relay. The relay wakes
  the control loop when an answer waits (`StreamHandle::wake_with`, a
  `clients::Waker` on the loop's inbox), so the answer goes out at once,
  not at the next 5 ms tick. No real-time thread touches any of it.
- *Windows.* A normal window belongs to the instance whose worker
  (`_NET_WM_PID`) and zero-based slot (`_SUPERPOSITION_SLOT`) it carries
  (`Shared::owners`, which the supervisor updates when a worker starts or
  stops); with no matching worker, the rack index and slot decide when only
  one instance matches. A pop-up belongs to the window that it is
  transient for, else to the instance that got the latest input. A
  picture holds the editor window first, then its pop-ups with their place
  relative to it. Input goes to the editor window at its own pixel
  positions; the streamer injects it with XTEST at screen positions, so a
  position over a pop-up reaches the pop-up. Untitled thin windows and
  plug-in dialogs without a slot are not shown.
- *Pictures.* Each window is a grid of 64 × 64 tiles, each with the
  sequence of its last change. A client's picture has the tiles that
  changed after the sequence that it saw, and the tiles that it is owed;
  a window that is new to it, a new size, or `full` give every tile. A run
  of changed tiles in one tile row (at most 16) is one rectangle of RGB
  rows, raw DEFLATE at level 1 (`miniz_oxide`: pure Rust, so every UI
  target, the web client included, decodes it). Bounds: one picture of an
  editor per client every 10 ms at most (100 a second: less than the
  streamer's 1/60 s between captures of one window, so a window that
  changes all the time is never held back, and a change soon after a
  picture waits at most 10 ms; the VM screen keeps 25 ms); at most 768 KiB
  of pixel data per picture
  (the rest is owed to the next one); one picture request per client in
  flight, so a slow client gets the latest pixels once, never a queue, and
  the hub's backlog of 128 messages never fills with pictures. A window
  shows once its first pixels came. ZamComp (800 × 107): about 40 KB for
  the whole window, 5.4 to 7.4 KB for one turned knob (two tile rectangles).
  A drag step on its knob shows at the client about 10 ms after the input
  (95th percentile 17 ms), nearly all of it before the streamer gets the
  window's damage: the worker's editor draws the step at its own pace.
- *Control.* The client that sent `OpenEditor` last holds the editor; only
  its input reaches the window (`Failed(NotInControl)` for another), and
  `Picture::control` tells each client. A client that goes holds nothing.
  `CloseEditor` from any client closes the window for every client.

**Qualification table.** `plugins/settings` holds the plug-in cores
(Linux), the worker cap (16 by default) and the table that `RackRules`
comes from: rows of platform (native, Windows, mixed or windows-vm) × block size with
a window floor. The windows-vm rows are `RackRules::vm`; there are none by
default, so VM racks are refused until the soaks of the VM plan give them.
`lambda-engine serve` prints it. Refusals are admission
reasons, so the host report gives them (`unadmitted`). On Linux the
default table holds the P1 smoke values (Ryzen 5 9600X, 96 kHz, 2-minute
runs under load). They are smoke values: the 8-hour soaks replace them.

| Platform | Qualified blocks (floor) | Not qualified |
| --- | --- | --- |
| native | 32 (100 µs), 64 (200 µs), 128 (267 µs) | 12; 24 (clean only at a whole block) |
| Windows | 64 (200 µs), 128 (133 µs) | 12, 24; 32 (clean only at a whole block) |
| mixed | 128 (367 µs: the clean 533 µs less one hop margin of 167 µs) | every other size |

On macOS the default table holds smoke values from 10 November 2026: 60 s
step-down runs on one MacBook Pro (M4 Pro, macOS 27.2, mostly on battery)
with one plug-in, Lambda Test FX, in a native rack, 48 kHz on BlackHole
64ch, while the user's own Lambda app ran (`best_path --rack-window`, see "Deadline").
At 32, 64, 128 and 256 frames every window from 150 µs to a whole block ran
with no rack miss, fault or replacement; 100 µs missed at 32, 128 and 256
frames, and at 64 frames once at a worker's start; 75 and 50 µs missed at
every size. Each floor is twice the shortest clean window. One more 60 s
run at 300 µs was clean at 32, 64 and 128 frames and had one miss at 256
frames, so 256 is not qualified. With the default
budget (70 %) admission never gives a window below 30 % of a block, so at 64
frames and more the floor refuses no show that the DSP budget admits; at 32
frames (30 % is 200 µs) a show whose schedule up to the rack's layer ends
after 55 % of the block is refused (`RackWindow`).

| Platform (macOS) | Qualified blocks (floor) | Not qualified |
| --- | --- | --- |
| native | 32, 64 and 128 (300 µs: twice the clean 150 µs) | 12, 24 (not measured); 256 (a miss at 300 µs) |
| Windows, mixed | none: macOS runs no Windows plug-ins | every size |

**Rack limits are host settings.** A paired client reads the table in
use and the worker cap (`HostSettings::plugins`, only on a host that runs
plug-ins) and changes them (`HostChange::RackFloor`, `ResetRackFloors`,
`PluginWorkers`; section 8.2). The host checks the values (floor 1 to
100 000 µs, block 1 to 256 frames, cap 1 to 64), saves `plugins/settings`
and starts a new session: the next engine admits racks with the new
rules. A changed row stores the whole table in use with that row; a row
for a new block size qualifies that size at the operator's risk. Reset
stores no table, and so does a table that equals the default: a machine
keeps the defaults of a newer Lambda until its operator changes a row.
`--qualify` and `--plugin-workers` write the same file. A lower floor
admits more plug-ins and can cause drop-outs.

**Plug-in costs.** `plugins/settings` (version 3; versions 1, without
costs, and 2, with one kind of cost, still load) also holds the measured
plug-in costs, keyed by class ID, version, platform, block size and rate
(`CostKey`), in two kinds that stay apart:

- **Imported** (`ImportedCost`): `lambda-engine serve --plugin-costs
  REPORT` imports a `plugins check` report before the host starts
  (`PluginSettings::import_report`): the 99th percentile of each timing
  step that passed, at the report's rate. It replaces the imported cost
  of the same key (a keyed merge) and leaves the learned ones. Only these
  reach `RackRules::costs`, so only they can refuse a show (`PluginCost`).
  The import refuses a report of another format, of another system (its
  `platform`), larger than 8 MiB, with more than 4096 plug-ins or more
  than 64 timing steps of one plug-in, and of another machine: the report
  carries `machine`, the CPU model name and the logical CPU count
  (`plugin_settings::machine_identity`), and a report without it (an
  older Lambda) counts as another machine. `--plugin-costs-force REPORT`
  imports such a report anyway and marks its costs foreign
  (`CostKind::Foreign`): they count as imported costs, and the host
  report and the plug-in page say where they came from.
- **Learned** (`LearnedCost`): at each check of the session, the host
  takes the engine's measurement of each rack that holds one plug-in
  (`EngineControl::rack_measurements`, after 20 000 timed blocks) and
  learns it under the version that the supervisor runs for the show's
  reference (`Plugins::versions`), then saves the file. A learned cost
  is advisory: it never refuses a show. It follows later measurements:
  each session keeps its newest measurement, and the cost is the lowest
  of the last 5 sessions (`LEARNED_SESSIONS`), so one loaded run does not
  stick. Version 2 costs load as learned: a version 2 file cannot tell
  an import from a measurement, and a learned cost keeps the show
  playing.

The host fills each rack report with the stored costs of its enabled
plug-ins (`RackReport::costs`: imported, foreign, learned) and the time
that the rack needs with all of them, the larger of the two of a plug-in
(`RackReport::need_ns`: (segments − 1) × hop margin + floor + Σ cost ×
1.25). The plug-in page warns when that is above the window ("measured
450 µs of a 600 µs window") and when this machine learned more than the
imported cost. Clients read every stored cost in the host settings
(`PluginLimits::costs`); `HostRequest::ClearPluginCosts` clears the costs
of one class ID, or of all, and starts a new session when an imported cost
went. A refusal by an imported cost says where to clear it (Setup,
Engine, Plug-ins).

`lambda-engine serve` prints the count of each kind. The host report
names the plug-ins with no imported cost in each rack
(`RackReport::unmeasured`).

**Compatibility check** (`plugins::check`, `lambda-engine plugins check
DIR`). It needs no audio device and opens no window on the desktop. It
starts a `PluginHost` on a temporary data directory (a new catalogue and
quarantine) that scans only `DIR` (`SupervisorConfig::folders`), with no
plug-in cores. Its helper directory links the native helpers and the
window streamer, and the Windows helpers only when `DIR` has a Windows
bundle (`Contents/x86_64-win` and no code for this system) that runs here:
otherwise no Wine prefix is prepared. The Wine scanner scans the prefix
and `SUPERPOSITION_WINDOWS_VST3_PATH` only, and the workspace forbids the
`unsafe` call that sets a variable, so the command runs itself again in a
child process with `DIR` in that variable. On macOS a Windows bundle is
reported as not run. Each insert-capable class gets its own rack in the
offline engine (`check::rack_show`: one mono channel, the plug-in in
insert 1), paced in real time by `check::Paced`, as `plugins_paced` does:
one block per block period, the pacing thread with the device callback's
real-time policy, native and Windows racks qualified at the block size
with no floor. The input is a 1.5 kHz sine at 48 kHz (a 32-frame period)
at −12 dBFS. The steps: the scan outcome and the quarantine record; the
load (the rack runs); one block (the rack still runs, every sample
finite) and the reported latency; the state save and its size against
`MAX_PLUGIN_STATE_BYTES`; the round trip; the editor (Linux: open and
close through `RackHost::editor` on the private display, skipped with
the supervisor's note when the stream or Xvfb is missing; macOS: not
checked, the window would open on the desktop); and the block times at
each block size, over N blocks, with the rack's misses, faults and
replacements. The round trip compares output blocks at the same sine
phase after one second of audio: before the save, and after the restore.
Between them it moves the first continuous writable parameter and saves
again, because a save also stores the state in the show and a restore of
the stored state changes nothing. It passes when the largest sample
difference is at most twice the plug-in's own difference between two
blocks one period apart, and at least 1e-4. A failed step skips the steps
that need it; a crash, a hang or a load failure is recorded and the run
goes on; each plug-in has a time limit. The report (`check::Report`,
format 1) is JSON, with the Lambda version, the platform, the machine
(the CPU model name and the logical CPU count), the Superposition revision (the `rev` of `sp-supervisor` in the workspace
manifest) and one entry per class, or per bundle without a class to run.
The command exits with 0 when the check ran, also when plug-ins failed.

**Real-time risk.** In P1, a worker replacement after a miss stalled the
driver thread for up to 32 ms. Superposition's soak already ran its
supervision on another thread, so supervision on the driver thread was not
the cause there. In Lambda no bank is made or reset on a DSP thread, and
the lane's mappings are touched before a DSP thread uses them, so a DSP
thread does not page-fault on a bank. A DSP thread can still wait on the
process's memory-map lock if it faults on other memory while the
supervisor maps memory or starts a process; that is not measured. The
rack test replaces a worker twice while an output without a rack stays
bit-identical (no lost engine block at 128 frames); the 8-hour P2 gate
(`best_path --rack`) counts replacements and underruns at 32 frames.

**Windows plug-in VM** (`plugins::vm`).
With `LAMBDA_VM_RUN` (the NixOS module sets it, with `LAMBDA_VM_PORTS`,
`LAMBDA_VM_WINDOWS_VCPUS` and `LAMBDA_VM_IMAGE_ID`), the supervisor has a
`VmHost`. `lambda-vm.service` runs QEMU and one `sp-ivshmem-server` per VM
port; an engine restart does not restart it. `VmHost` connects to the guest
agent (`agent.sock`, JSON lines over virtio-serial) and sends a hello once a
second until the agent answers; it does not wait for the answer, so a VM
that boots or hangs does not hold the supervisor. Then it checks the
agent's D: image ID against `LAMBDA_VM_IMAGE_ID`, scans the guest's VST3
folder through the agent (on the supervisor thread, like the scan of the
host's folders) and saves the VM catalogue in `plugins/vm-catalog.json`, so
a rack's runtime is known before the VM boots. A heartbeat older than 2 s
means the agent is gone. A VM start and a VM stop each begin a new VM
generation.

- *Runtime* (`plugins::runtime`). The answer of `RackHost::runtime` is a
  pure function of three things: the table (the runtime of each rack of the
  last built plan, from `RackHost::planned`), the VM view (report,
  catalogue, generation and the open VM lanes, from the supervisor) and the
  pass (who compiles). A rack keeps the kind that the table has. A new rack
  runs in the VM when every plug-in is a Windows plug-in in the VM
  catalogue, else on Linux. A VM rack whose lane is open on a live port
  keeps its epoch. A VM rack without such a lane gets the epoch of now (the
  VM generation and a count of port events), so it opens a lane again after
  a VM start, a dead port or a port that came free, and not before. A dead
  port moves its rack to a free port, else the rack has runtime none until
  the next VM generation. With more VM racks than live ports, the racks
  without a lane get runtime none. A D: image of another release gives
  runtime none. `live_vm_ports` is the configured ports less the dead ones.
- *Host-started recompile* (`Plugins::follow`). The supervisor sets a flag
  when the VM catalogue, the VM generation or the dead ports change, and
  when a VM rack that found no free port can try again. An operator's edit
  that leaves a rack "not admitted" sets it too. The control loop takes the
  flag after each tick and runs `EngineControl::recompile_racks` in the
  pass *promote*: racks with runtime none go to the VM again if the reason
  has gone. If admission refuses that, it runs again in the pass *hold*:
  the required changes only, which add no load, so it is admitted; those
  racks stay "not admitted". In an operator's edit a rack with runtime none
  stays so: a promotion cannot refuse an edit that has nothing to do with
  it.
- *Open.* For a rack with runtime VM, `open` asks the supervisor thread and
  waits (10 s at most): it claims a free live port, has the agent end any
  worker there and confirm its exit (500 ms; else the port is dead), and
  writes the port's two banks (`RackLane::over_vm_port`). The lane is the
  same `plugins::lane::Lane`; its wake is one eventfd write to the guest's
  doorbell. The supervisor keeps its own mapping of both banks
  (`attach_port_bank`) for the resets of a replacement. A rack that gets no
  port (the VM is not ready, or the lane that it replaces still holds the
  port) gets a lane that never has a worker: it plays its fallback until
  the next VM generation or until a rack frees a port. If the supervisor
  does not answer in time, the control thread closes the rack, and it tries
  again in the same way.
- *Workers.* A VM rack has one segment. The agent starts the worker in the
  guest user's session with the worker arguments of a local worker (the
  bank is `vmport-N-bank-B`), its real-time vCPU and the Windows vCPU mask.
  The control session runs over the port's virtio-serial channel
  (`WorkerControlSession::attach_remote`). A VM worker's process ID is the
  guest's: only the agent stops it. Exits come from the agent's events.
  Replacement is the local one, with the agent's stop first; a worker that
  does not exit makes the port dead. While the VM is not ready, a VM rack
  tries no replacement; the lanes of a VM that stopped are never used again.
  A VM plug-in has no editor window in the clients yet: its window would
  open on the VM screen.
- *Installs* (`HostRequest::VmInstall`, `plugins::vm::install`). The
  control thread keeps the file that a client sends in chunks in
  `plugins/vm-install/` (`Spool`), and gives the whole file to the
  supervisor. `VmHost` copies it to the guest through the agent, one part
  (48 KiB) for each answer of the agent, without a wait in a service pass,
  then has the agent run it in the guest user's session and deletes the
  host's copy. One file goes at a time. The report's `installing` is true
  from the start of the copy to the end of the program. While the program
  runs, the VM racks play their fallback (their workers end when it
  starts); then the supervisor scans the guest again.
- *Restart and reset* (`plugins::vm::control`, `HostRequest::Vm`). The control
  thread answers them, not the supervisor, which can wait on the agent. A
  restart sends QMP `quit` on `qmp.sock`; systemd starts the unit again. If
  QEMU does not answer, the host writes the request file `recover`, and the
  root-owned `lambda-vm-recover.path` clears the start limit and starts the
  VM. A reset first writes `reset`, so the unit's start script makes a new
  C: overlay. The engine never runs as root and never calls systemctl.
- *Report.* `HostReport::vm` gives the VM's state, its ports and dead
  ports, a needed update and a running installer. The host cannot ask
  systemd: a VM whose QEMU refuses the agent's socket for 15 s is
  `Failed`, before that `Off`.
- *Screen* (`plugins::vm::screen`, `plugins::vm::rfb`, `HostRequest::VmScreen`).
  QEMU serves the guest's screen as VNC on the Unix socket `vnc.sock`,
  without a password: only the engine's user can open the socket. The relay
  thread `lambda-vm-screen` connects while a client asks for pictures (a
  small RFB 3.8 client: raw pixels and the `DesktopSize` pseudo-encoding)
  and closes the connection when the last client stops. The screen is one
  window of a picture, so the clients get it as they get a streamed editor
  (`plugins::picture`: changed tiles, at most 40 pictures a second for each
  client). The relay asks QEMU for the next update only while a client
  waits. The client that opened the screen last holds it; only its input
  reaches the guest, as RFB pointer and key events (the X keysyms of
  `EditorInput` are RFB's). The control thread never waits for the relay.
- *Clocks.* The guest's ticks are its own (QPC). A VM worker writes its
  claim and completion ticks anchored at the host's publication tick
  (`MonotonicClock::slot_tick`); the host's deadline decides late or fault.

### 8.10 Remote preamps

The faults and console features plan, package F1, and decisions 10 and 11.
A preamp is the analogue gain, pad, phantom power and high-pass filter of
one physical input, such as an input of a Phonon stage box (Phonon 16·8
spec, section 07) or of a local interface. No engine runs it; the host
sets the device.

**Model.** `Show::preamps` (show key 43, absent while empty) holds
`Preamp { id, target, values }`. The target (`PreampTarget`) names the
socket, not a channel or an I/O channel: a Tunnel endpoint ID and input,
or a local device UID and input. One input can feed many channels, and
the values follow the socket when a route changes. At most one preamp
names a target (`ModelError::PreampTarget`, 79). The values are the gain
in dB (−30 to 90 in the model), the pad, phantom power and the high-pass
frequency (10 to 1000 Hz, or off); a value outside that refuses the show
(`PreampRange`, 80). A device offers less: it clamps a value, the host
report gives the true value, and the show keeps its own. A preamp whose
device is away, or whose target no backend knows, stays with its values.
`AddPreamp`, `SetPreamp` (one value) and `RemovePreamp` (edits 90 to 92)
need no plan; a removal also takes the preamp out of every scene.

*Driver targets* (plan `2026-11-16-lambda-preamp-driver-packages`, phase
P1). `PreampTarget::Driver { driver, device, input }` names an input of a
box behind a preamp driver package: the package name (lower-case letters,
digits and hyphens, at most 32 bytes), the device ID that the driver gives
the box (1 to 128 bytes, from its hardware) and the input
(`ModelError::PreampDriver`, 146, else). A driver does not know where the
audio arrives, so a driver preamp has a link (`Preamp::link`, preamp key
3, absent while empty): the engine inputs that it feeds, at most 16, set
by `Edit::SetPreampLink` (147). Only a driver preamp has a link
(`PreampLink`, 144), and an engine input is in one link at most
(`LinkTaken`, 145). `Edit::MovePreamp` (148) gives a preamp another
target and keeps its ID, values, link and scene values; the one-target
rule refuses a used target. Neither edit needs a plan. The driver
protocol is `spec/preamp-driver.cddl` and `crates/lambda-preamp-driver`;
the host's driver backend is below ("Preamp drivers").
Every offer has the settle time of a pad change (`pad_settle_ms`, key 4,
absent: 0), and `PreampOffer::check` refuses an offer with a number that
is not finite, limits out of order, a bad step, more than 8 spans or more
than 512 gain values (`OfferFault`); `gain_steps` gives at most 512
values for any offer.

**Scenes.** A scene stores the gain and pad of every preamp
(`Scene::preamps`, key 8, absent while empty) when its scope holds the
parameter group `Preamps` (code 6). As the DCA and mute groups, preamps
belong to no strip: only a rule for every strip holds the group, in a
scope and in the safes. A recall of gain and pad is a list of `SetPreamp`
edits (`Show::plan_preamp_recall`), which the engine commits with the
scene pointers, at the start of the recall; the undo record keeps the
values before it. A new show's safes hold `Preamps`
(`RecallScope::new_show_safes`, in every starter), so no recall moves a
preamp until the operator changes the safes (decision 10). A show from
before preamps keeps its own safes. Phantom power and the high-pass
filter are never in a scene: a scene has no place for them.

**Phantom power is an operator's action.** A client sends a phantom edit
as a transaction of its own: a transaction that holds a phantom
`SetPreamp` and another edit is refused (`ModelError::PhantomNotAlone`,
111; `lambda_model::check_phantom_alone`, checked on
`Request::Transaction`). So the host can tell an operator's phantom
action from every other change of the show (below).

**Host.** `lambda_host::preamp` has one backend trait,
`PreampBackend`, and `Preamps` holds several backends at once, each under
a `BackendKey` (the fake, the Phonon draft, each preamp driver) with its
own device states: `add_backend` and `remove_backend` change one and
leave the others, their states and their offsets as they are. The
backend trait: `targets` lists the targets that the backend knows now
(also those whose device is away), each with a display name, what it
offers (`PreampOffer`: gain spans, pad, phantom, a high-pass range) and
the engine inputs that it feeds now; `set` asks for one value and
returns the request's number when the backend numbers its requests (a
driver does; the fake and the Phonon draft do not); `poll`
gives the state reports since the last call (`PreampState`: the true
values or none while the device does not answer, who holds the target
(`Holder`: nobody, this controller's identity, or another), the device's
boot number, or none for a device without one, a gain step (`GainStep`),
whether the report is a restore, `voided`: the backend dropped every
value that waited, as a driver that stopped does, and `done`: every
numbered request for the target up to this number is over, as of the
read of the values); `set_owned` tells a
backend which targets this engine's pair owns now and whether this
engine is in control, before the values of a pass; `set_named` gives it
the targets that the show names, so that a driver forgets the boxes that
no preamp names; `rejected` counts device messages that the backend
dropped. A device reports a value once
it is in effect (a gain: at or after its scheduled media time), and a
lost request gets no report. `Preamps` runs on the control thread, in
one pass of the control loop (`ControlLoop::follow_preamps`): it polls
every backend first, then reads the targets (checking each offer, and
joining the show's link into a driver target's engine inputs) and
routes, checks every report, pushes the values of each target that this
engine pushes, and builds the host report part.

- *Checked offers.* Each offer is checked before use
  (`PreampOffer::check`). A target whose offer is refused is left out of
  the report and takes no value; a driver's is listed in its driver
  report (`bad_offers`) with the fault.

- *Checked reports.* A report is dropped and counted (host report key 30,
  `rejected`, or a driver's `dropped`) when it names a target that the
  backend does not list, or holds a value that is not finite or is
  outside the target's offer (with 0.05 dB and 0.5 Hz of slack for a wire
  format). Every number must be finite whatever the offer offers, also
  the gain of a target that offers no gain control. No device value reaches an offset or the report unchecked. A
  driver's gain that is in range but not an offered value is kept and
  shown as the box reports it, and counted as a fault of the driver
  (`off_offer`), so the view does not freeze.
- *Confirmation.* From a backend that does not number its requests, a
  report that shows a value confirms it. From one that numbers them (a
  driver), a value is confirmed only by a report that shows it and whose
  `done` is at least the number of this host's newest request of that
  kind for the target: the driver has finished every request up to it,
  so no older request can still land. A box can still show its old
  record during a mute, so a report that happens to show the wanted
  value is no proof. A report whose `done` reaches the number but that
  shows another value says that the request is over without effect
  (dropped: expired, voided or replaced; or the box did something else):
  the host sends it again at once, at most every 100 ms
  (`RESEND_FLOOR`). A report without a `done` confirms no numbered
  request: the value stays not confirmed and is sent again with the
  back-off, and a phantom action lapses after its window.
- *Gain, pad and high-pass* follow the show. The host sends the device's
  nearest offered value. A value counts as pushed only when it is
  confirmed; until then the host sends it again after 1 s, 2 s, 4 s,
  then every 8 s (`CONFIRM_WAIT`, `MAX_BACKOFF`), and after 1 s the report
  lists it as not confirmed. When several values of one preamp differ, the
  changes that lower the level (`PreampValue::level_change`: less gain, or
  the pad in) go first, and the changes that raise it (more gain, the pad
  out) wait until the device has confirmed them and, after a pad change
  that the device confirmed, for the offer's `pad_settle_ms`: pad in
  before gain up, gain down before pad out. A device that does not
  confirm keeps the raising change unsent. The high-pass filter does
  neither and goes at once. When the wanted value changes while an
  earlier request is open, the host sends the new value, also when the
  device already shows it, so that it replaces the request that waits in
  a driver. A replacement is ordered as any change, but its level change
  counts against both the device's value and the open request, which may
  still land: it raises if it raises against either, and then waits as
  any raising change. A lowering request that is still open holds every
  raising change of the target. A raising request that waits in a driver
  while a lowering change must go first is cancelled with the device's
  own value, which lowers or keeps the level.
- *Phantom power* changes a device only (a) for an operator's own phantom
  edit, committed as a transaction of its own while this engine pushes the
  target (the host's client path hands it to `Preamps::phantom_action`),
  and (b) for the re-push to a device that rebooted (a new boot number) of
  phantom on, when this engine had confirmed phantom on on that device in
  this run while the show agreed and the show still says on. A device
  without a boot number is never re-pushed: a driver that starts again,
  or a box with no boot number that comes back, gets gain, pad and
  high-pass as any device and no phantom. An action
  stays in force for 10 s (`PHANTOM_WINDOW`) while the device does not
  confirm it, with the same back-off; then it lapses, as a switch long
  after the press would surprise. A `voided` report (a driver that
  stopped) ends it at once. The action is bound to the target that the
  preamp has when the operator's edit commits (`Clients::phantom` keeps
  it); a pass drops an action whose preamp is on another target by then,
  and a move or a link change of the preamp ends the actions of its old
  and new target. The report then gives the difference. When the
  operator's action changes while an
  earlier one is not confirmed, the new value goes, also when the device
  shows it already (48 V on that waits in a driver, then off). Phantom on waits until gain, pad and
  high-pass are confirmed; phantom off goes at once. Every other way the
  show's phantom power comes to differ from the device's (a show load, a
  new show, an upload, a recall or its undo, a paste, a template or
  preset, a follower that applies the main's show, an ownership change, a
  takeover, a new, retargeted or moved preamp, a new driver or a driver
  that starts again, a route change, an engine start)
  switches nothing in either direction: the report gives
  `phantom_differs`, and the UI offers the held press to apply the show's
  value. A preamp that leaves the show, or a target that this engine stops
  pushing, forgets its confirmed state.
- *What a show load does to a device*: the owner in control pushes the new
  show's gain, pad and high-pass in the safe order above, and leaves
  phantom power as the device has it. A scene recall and its undo change
  gain and pad the same way. A takeover pushes the new engine's show (the
  same values, normally, so nothing changes) and no phantom. A device that
  reboots gets gain, pad and high-pass again, then the confirmed phantom
  power. A link outage pushes nothing; the values that wait are sent again
  when the device answers.

**Ownership** (decision 11). A protected pair is one owner. The pair owns
a target when the device names this controller's identity as its holder,
or names no holder and the host setting `preamp_owner` names it
(`HostChange::PreampOwner`, 13, the whole list; host settings key 14; the
`preamps` file of the data directory). Only the engine of the pair that is
in control pushes, and only to a target that its own setting names; the
engine that follows pushes nothing, and neither compensates a step of a
target that the pair owns. Give both engines of a pair the same owner
list. With no owner set the host changes no device. Who may set a Phonon
input is the device's rule too; that schema is Phonon's. A preamp that
moves to another target (`Edit::MovePreamp`, by this engine's client, the
other engine's or an undo) takes this host's owner entry with it
(`Preamps::take_moves`; plan decision 5): the moves of one pass apply at
once, as one mapping from old targets to new ones (`preamp::move_owners`),
and the host saves the settings. A target that a moved preamp reached is
owned if and only if that preamp's old target was, so the spare is owned
where the broken box was, and two preamps that swap targets each keep
their own ownership. The next pass sends the new target gain, pad and
high-pass, and never phantom power.

**Driver routes.** A driver may give an input a route: the local audio
device and channel that carry its audio (`spec/preamp-driver.cddl`
`route`). While the engine is in control and that device is the show's
clock device, the host makes its own edits (`Origin::Local`, one
transaction per input; `preamp::plan_routes`): it adds the preamp with the
device's true values, or moves its link, to that channel's engine input,
and adds the target to `preamp_owner` and saves the settings. A route acts
when it is new or changes (`routed` in the control loop, not saved), so an
operator may undo it. An input whose values are not known waits; an engine
input that another preamp links is left, with a log line.

**Report.** Host report key 9 lists each target that the backend knows:
the target, its name, the engine inputs that it feeds, the offer, the true
values (absent: the device does not answer), `owner` (this engine pushes
it), `unconfirmed` (key 6: values that the device has not confirmed after
1 s, or that wait behind one) and `phantom_differs` (key 7: the show's
phantom power while this engine is the owner and the device's differs). A
UI finds a channel's preamp from the input of its active source.

**Preamp drivers** (plan `2026-11-16-lambda-preamp-driver-packages`).
A driver is a program for one family of boxes, in a package folder
`preamp-drivers/<name>/` of the data directory: `driver.json` and the
program. The folder name is the package name and must equal the
manifest's `name`. The contract of a driver is `docs/preamp-drivers.md`
(the author's guide) and `spec/preamp-driver.cddl` (the messages and the
manifest); `crates/lambda-preamp-driver` implements both sides of it and
depends on no other Lambda crate. `preamp::Drivers` runs on the control
thread at each preamp pass, with no disk I/O of its own: a worker thread
lists at most 64 packages every 2 s (the first 64 folders by name of at
most 1024 entries; a `driver.json` must be a regular file of at most
64 KiB) and hashes the package of a `DriverOn`, and its answers arrive at
a later pass. `Drivers` starts a supervisor for each driver that the host settings have on
(`HostSettings::drivers`, the `drivers` file) and whose package is usable
(a manifest that reads, this platform, protocol 1) and not changed, adds
its `DriverBackend` under `BackendKey::Driver(name)`, and stops and
removes one that is turned off, removed or changed; a new setting value,
or a new hash when the operator turns it on again, starts it again. It builds host report key 61: each installed package with its
state, the messages and values dropped (by the supervisor and by
`Preamps`), the gains off the offer, the starts, the refused offers and
the manifest's settings (key and title, key 8). A driver target's name is
"<box name> · <input name>": a client adds the driver's title.

- *Trust.* `HostChange::DriverOn` asks the worker for the SHA-256 of the
  package as it is then: every entry of the folder in the order of the
  relative paths, a file as its path and contents, a link as its path and
  the path that it names; a link that leaves the folder, an entry that is
  neither a file, a link nor a folder, more than 10 000 entries, or more
  than 128 MiB of files refuse the package. The driver reads `Starting`
  meanwhile, and the answer to the change does not hold the hash. When
  the hash arrives, the host puts it into the settings and saves them;
  when it fails, the driver stays off and reads `Stopped` ("it was not
  turned on: …"). `DriverSetting` sets one text value of a key that the
  manifest lists (at most 128 bytes; empty removes it).
- *The run copy.* Each start, also one after a fault, runs on the
  supervisor's start thread: it removes the older run copy, copies the
  package to a new folder under `preamp-driver-run/<name>/`, hashes the
  copy and compares it with the approved hash (a different hash turns the
  driver off with the state `Changed` until the operator turns it on
  again), checks that `run` names a file inside the copy, and makes the
  state directory (`package::copy_for_run`). So what runs is exactly what
  was hashed, also when an update replaces the program after the hash.
  The copy guards against a package that changes under a running system,
  not against another program with the engine's rights, which can change
  the copy too.
- *The process.* The program of the run copy starts with the copy as its
  working directory and its three pipes. A started process is always
  stopped and reaped: also one whose start the host abandons (the driver
  is turned off or gets a new setting while its start thread runs), and
  one that drops without a stop. The host sends its hello (protocol 1,
  the setting values in the manifest's order, the state directory
  `preamp-driver-state/<name>/`) and `InControl` with the role, and again
  `InControl` with the role as it is when the role changes or the owned
  targets of that driver change, which voids every set that waits in the
  driver. The driver's error output goes to the engine's log, a line at
  most 512 bytes, with the driver's name.
- *Threads and queues.* A reader thread merges the driver's messages into
  a mailbox: the newest state of each input that the driver announced,
  each new or changed box, the hello, the time of the last message and
  the dropped count; the control thread takes it under a lock that the
  reader holds for a merge only. So a flood of states keeps the newest of
  each input, and its memory is bounded by the announced inputs. A writer
  thread writes a queue of 1024 messages; a full queue means a driver
  that does not read its input, and it stops. The control loop never
  waits for a driver: a stop drops the queue (the writer closes the
  driver's input) and hands the child to a thread that waits 1 s, then
  kills it and reaps it. Dropping the host stops every driver and waits
  for those threads.
- *Limits.* A message over 64 KiB, or one that is not CBOR, stops the
  driver with the reason. A message of a known kind that does not match
  the schema is dropped and counted. At most 64 boxes for a driver in
  total, across its processes, and 128 inputs a box; more, and a state of
  an input that the driver did not announce, are left out and counted. A
  start forgets the boxes that the show does not name. Names are cut to
  128 bytes.
- *Numbers.* Each set carries the supervisor's next number, which keeps
  rising across the driver's processes; each state of an input carries
  the driver's `done` to `Preamps` (the confirmation rule above).
- *Silence and stops.* An input with no state for 10 s reads Offline. A
  driver that sends nothing for 10 s is stopped as one that stopped, so a
  set that waited in its pipe dies with it. A driver that stops reads
  Offline (a `voided` report for each input) and stays in the show; its
  boxes stay known, and its next start forgets those that the show does
  not name. It starts again after 1 s, doubling to 30 s; after 5
  starts in a minute it stays stopped, with the reason, until
  `HostRequest::StartDriver`, which starts it with a fresh count.
- *Rules for a driver target* in `Preamps`, beside the rules for every
  target above: a driver target's engine inputs are the show's link; a
  driver whose box has no boot number gives none, and the host then never
  re-pushes phantom power to it; a raising change waits the offer's
  `pad_settle_ms` after a pad change; `InControl` follows the redundancy
  role and each change of this driver's owned targets; an input with no
  state for 10 s reads Offline; a gain in range that is not offered is
  shown and counted (`off_offer`). A driver reports no gain step, so a
  gain change by another controller shows as the box's true gain, and the
  engine applies no offset.
- *The driver side.* `lambda_preamp_driver::run` serves the host for a
  driver author's `Driver` (`devices`, `read`, `write`, optional
  `read_all`, `boot`): it ends before it makes the driver, with its hello
  and a failure, when the host's hello does not list its protocol; it
  reads its input on a thread of its own, which applies each message (the
  role, the void of an `InControl`, a new set with its arrival time, the
  replacement of an older one) under one lock; it writes nothing before
  the first `InControl` that is true, voids what waits on each
  `InControl`, replaces a waiting set by a newer one of the same kind,
  drops a set 2 s after its arrival if it is not written, writes one input
  at a time (the next write waits for a read that shows the last one, or
  for the box's longest mute plus 250 ms), writes nothing for that mute
  time after a start, reads before each write, and makes the check before
  the write and the write itself under that lock, so every message that
  it has read is in the check (a message still in the pipe is not). It
  sends a state of each input about once a second (with `read_all` when
  the driver has it), at once after a write, and the empty state while it
  knows no box; each input of a state carries `done`, taken at the read.
  A failed `make` ends it with "the driver could not start: …". The guide
  lists what the author must still do (a state only from a read of the
  box, the whole record from that read, a hardware device ID, a boot
  number only from the box, the longest mute, fast reads, no writes into
  the package or its run copy).
- *Tests.* `tools/preamp-driver-example/tests/host.rs` and `host_remote.rs`
  install the example driver as packages of a test's data directory and
  run every rule above with the process, at 10 times real time
  (`HostConfig::driver_time_scale` and the driver's `time-scale`). They
  live in the tool's crate because only its own tests get the program's
  path from Cargo.

**Fake device.** `FakePreamps` has N preamps on the first N engine inputs
(`Local { device: "lambda-fake-preamps", input }`) with Phonon's ranges
(gain 5.6 dB, then 13.6 to 68.6 dB in 1 dB steps; pad; phantom with a
0.5 s ramp; high-pass 20 to 400 Hz) and test switches: a link outage
(`set_online`: it keeps its values), a reboot (boot state, new boot
number), held by another controller, refusing values, losing every set,
a gain that applies some time after its set while the pad applies at once
(`set_gain_lead`, so a test sees a wrong order), and a gain step by
another controller of X dB at media time T (`step_gain`). Its media time
is the engine input frame count. `HostConfig::fake_preamps` adds it as a
backend; `lambda-engine serve --fake-preamps N` and the desktop app's
`--fake-preamps N` are development options for it.

**Gain compensation** (package F2). When another controller (the gain
owner) steps the analogue gain of a target, the backend reports the old
gain, the new gain and the engine input frame N of the first sample at the
new gain (`GainStep`). An engine that does not own the target applies the
opposite digital gain to each engine input that the target feeds, from
frame N exactly, as a step with no ramp. The owner does not compensate: it
hears its own change; nor does the other engine of its protected pair.

- *Where the offset lives.* Not in the channel trim: a scene or an edit
  would write over it, and ±24 dB cannot follow the device's range. The
  host's `Preamps` keeps one offset per engine input (dB, rounded to
  0.01 dB; steps that cancel leave none; at most the device's gain span
  either way, 63 dB for Phonon), outside the show. The lead
  applies it to the input block before any task reads it, so every channel
  that reads the input (an input split: all of them) gets the same gain.
- *How it crosses.* `Preamps::take_gains` turns each change into an
  `InputGain { input, gain, at, ramp }` (linear gain; `at` is
  `GainAt::Frame(N)` or `GainAt::Next`). `EngineControl::set_input_gain`
  refuses a gain that is not finite or is outside ±72 dB
  (`InputGain::is_sane`, `MAX_INPUT_GAIN_DB`), so no caller can put Inf or
  NaN into the audio; the lead drops such a record too. It queues the rest
  and sends them on their own control-to-lead ring (`INPUT_GAIN_RING`, 256
  records, `Copy`, so a pop frees nothing). A frame more than 2 s ahead of
  the frames that the lead took becomes `Next`: such a time is wrong. The
  lead has one slot per engine input for that input's next record of a
  later block, so records of different inputs do not hold each other; the
  control side sends an input's next record only after the frame of its
  last one has run, so the slot is free (records of one input stay in
  order, and an input's clear waits only behind its own step). Due records
  of one input that wait (the ring was full) fold into the last one, which
  holds the input's whole offset; more than 8 waiting records of one input
  fold into one from the next block; folded records count as late. In
  `Lead::take_input`, after the input copy, the lead first applies the
  slot records that are due, then takes at most 64 records from the ring
  (`INPUT_GAINS_PER_BLOCK`), so a burst cannot make it miss its deadline:
  a due record applies, the gain before it running to its frame in the
  block and the new gain from there; a later one goes to its input's slot.
  The gain state and the slots are preallocated per engine input in the
  lead, not in a plan, so they survive plan swaps. At unity with no ramp
  the lead does no multiplication, so an engine with no offset renders
  today's samples bit for bit (the golden render keeps its hash). The
  offline engine has the same API (`Offline::control_mut().set_input_gain`).
- *Late reports.* A record for a frame that the lead has taken applies
  from the first frame of the next block. The lead counts it
  (`RuntimeCounters::late_gains`) and keeps the largest lateness in frames
  (`late_frames`).
- *Media time to frame.* The backend maps the device's media time to an
  engine input frame. The fake device's media time is the frame. On
  Tunnel, a source sample of media time m reaches "Lambda inputs" at
  presentation time m + L, L the declared latency of its flow; the Tunnel
  app records, at each cycle that the engine takes, the presentation time
  of the engine's input frame 0 (`tunnel::FrameMap`; `IoSide::next_frame`),
  so a dropped cycle (an overrun) has no frames.
- *Reference.* An offset is 0 when the engine starts. It clears when the
  device reports a new boot number or a restore step (the owner's first
  gain after a boot), and when the engine input gets another source (a
  route change), in the pass that sees the change: the gain at that time
  is the reference, and a step of the old source in that pass does not
  reach the input. A link outage keeps every offset: the device did not
  change its gain. A report for an input that no channel reads still
  changes its offset.
  `HostRequest::ClearCompensation(input)` sets an offset back to 0 over
  10 ms (`CLEAR_RAMP`, a linear ramp): the gain now becomes the reference.
  An engine restart loses every offset; the new engine's inputs start at
  unity. Without its backend (`Preamps::remove_backend`) the part clears
  every offset.
- *Report.* Host report key 30 (`CompensationReport`): each engine input
  whose offset is not 0, the late count and largest lateness of the
  running engine, and the device reports that the host dropped
  (`rejected`). Absent while there is none of them.

**Phonon over Tunnel, a draft** (package F3, decision 12).
`preamp::PhononDraft` speaks Lambda's draft schema
(`preamp::phonon_draft::messages`, `docs/preamp-phonon-draft.md`) on the
Tunnel product channel, namespace 6, which the Tunnel and Phonon change
proposal asks for and which neither has accepted. It finds Phonons in the
registry (a source endpoint of a device whose model starts with
"Phonon", at most 64 inputs), the engine inputs that each Phonon input
feeds from the routes into "Lambda inputs" (read every 250 ms), and the
flow latencies from the flows (every second). It subscribes to each
active Phonon every second under this engine's controller identity
(`owner_identity`: the "Lambda inputs" endpoint ID of a standalone engine;
one identity from the protected group for both engines of a pair), with
the inputs that the pair owns as claims, so the engine in control pushes
after a takeover with no new claim. Each state report carries the boot
number of the last `hello`. A subscribe that cannot be delivered, or an
inactive endpoint, makes every input of that Phonon read offline; its
boot number and values stay. A `gain-step` becomes a `GainStep`; a restore
(the owner's first gain set after a boot) is a report whose gain is the
new reference. Every message is checked: one that does not decode, names
an input that the Phonon does not have, or holds a gain or high-pass
outside the offer is dropped and counted. The host starts it only with
`HostConfig::phonon_draft` (`lambda-engine serve --phonon-draft on`, a
development option, off by default; it runs beside the fake device and
the drivers), on the Tunnel clock, once the Tunnel device is adopted; a
new Tunnel device gets a new backend. Each control pass removes it, and
clears every offset that it made, while the show is not on the Tunnel
clock; the other backends stay as they are. The tests run it
against a simulated Phonon on `tunnel-device`'s simulated product channel
(`tests/phonon_draft_sim.rs`).

### 8.11 Recorder and player

The host has a recorder and a player (`lambda_host::recorder`), so walk-in
music, a board mix and a virtual soundcheck need no other machine. They
are **virtual devices in the patch**, not a new kind of patch entry:

- **Channel numbers.** Every session's plan has `ENGINE_IO`: the
  clock's channels below `VIRTUAL_BASE` (128, the model constant; a clock
  has at most 128 each way), then 64 player tracks as inputs 128 to 191
  and 64 recorder tracks as outputs 128 to 191. The numbers are fixed, so
  a patch to "Rec 1" (output 128) never moves to a device output when the
  device changes.
- **Admission and copies.** The engine takes the clock's own channels
  from the backend of the show's clock (`cost::clock_io`; without it, the
  plan's channels below 128). Admission refuses a patch below 128 outside
  them with `Limit::IoChannels`, the clock's count as `available`, as
  without virtual devices; a patch from 128 counts against 191. The
  runtime has I/O rings for the clock's channels only, so the I/O side
  and the lead copy no channel that the device does not have. The virtual
  channels have no ring: the lead copies them in and out of the plan
  itself (`Lead::set_virtual`), and only those in use: the player tracks
  that the loaded file has and the patch reads (the control thread gives
  the highest one to the real-time side at each pass), and the recorder
  tracks of the take that runs. A player track that stops being in use
  goes silent in the plan once. A new show's starter (`NewShow`) is sized
  from the clock's channels.
- **Patch.** The operator patches a bus, the cue bus, a direct output
  at any tap or a tie line (an input straight, section 5) to recorder
  tracks with `PatchOutput`, and recorder tracks
  to channel sources A or B with `PatchInput`. A multitrack virtual
  soundcheck is: tie lines from the channels' A inputs to Rec 1 to N for
  the take, the take in the player, source B of each channel on its Play
  track, then Start of the virtual soundcheck (below). A tie line, a cue bus's external input and
  the talkback input can take Play tracks too; the player feeds the
  highest Play track that any of them reads.
- **The DSP lead.** `Lead::set_virtual` gives the lead a `VirtualIo`
  (lambda-engine `runtime`). In each block the lead takes the virtual
  inputs that are in use into the plan after the ring inputs, and gives
  the virtual outputs that are in use to it after the block, also a block
  that full output rings drop. It is real-time code (section 4). The
  host's `Virtual` copies the player's block from a ring of interleaved
  frames into its planar inputs, and its planar outputs into the
  recorder's ring. A full recorder ring drops the block and counts its
  frames (`Recording::dropped`); an empty player ring plays silence and
  counts an underrun. Neither waits. A take (a recording) and a feed (a
  file from a frame) come to the real-time side through a hand-off ring
  and go back through another when they end, so it frees nothing. The
  player fades over 5 ms at a play, a pause, a locate and an unload.
- **Disk threads.** `lambda-recorder` (one per take) empties the ring
  every 20 ms and writes the file; `lambda-player` (one per feed) fills
  its ring (1 s) from the file; `lambda-recordings` lists the folder and
  the free space at the host's start, after each take, every 2 s while a
  take runs, and at a `Refresh` request; so an idle recorder sends no
  state; `lambda-recordings-io` does the file jobs in order: the parts of
  downloads and uploads, the check and the move of a finished upload,
  deletes and renames, and answers each through the control loop. A
  recording's ring holds 2 s of its tracks. The control thread does no
  file I/O for the recorder.
- **Names.** The control thread hands out every new name of the folder,
  from one list of the names in use (`Recorder::names`): the files of the
  folder, the take that runs and the bases of the running and the waiting
  recording, the uploads, both names of each queued delete or rename, and
  the names just written (a take that closed, an upload that joined the
  folder, both names of a delete or rename that answered), each until a
  listing read after it was written comes: the listing requests are
  numbered, and a listing that was already running does not free a name.
  A recording takes `take-NNN`, one past the highest take number of that
  list; a new file, an upload or a rename may not take a name of the
  list, nor the take number of the running or waiting recording, except
  that recording's own next part. A file joins the folder
  only by a move that never replaces a file (`renameat2` with
  `RENAME_NOREPLACE` on Linux, `renamex_np` on macOS), and a take file
  opens with `create_new`, so neither path replaces the other.
- **Files.** `recordings/take-NNN.wav` in the data directory, the next
  free number. 24-bit integer or 32-bit float, at the engine rate,
  `WAVE_FORMAT_EXTENSIBLE` for more than two tracks. The header has a
  fixed length with a 28-byte `JUNK` chunk; the writer writes it again
  with the sizes and syncs the data every second, so a file that loses
  power reads to its last second. Past 4 GiB the header becomes RF64
  (`ds64`, EBU Tech 3306) in place; the file is not split. At its end a
  take that lost frames gets a `lost` chunk with their count, which the
  listing reads, so a finished file keeps its loss. The player reads 16,
  24 and 32-bit integer and 32-bit float WAV and RF64, and FLAC
  (`claxon`). The WAV reader takes any bytes: it reads fixed fields only,
  checks each chunk against the file length, skips other chunks by a
  seek and the pad byte of an odd size, and cuts a data size to what the
  file holds; so a hostile file costs no memory and the scan ends. A
  float sample that is not finite plays as 0. FLAC has no seek here: a
  locate decodes from the start. A file may change between the listing
  and its use: the reader takes the facts of the file that it opens
  (another format is refused; a shorter file starts at most at its new
  end and ends early), and every length and position from a file is
  computed with checked or saturating arithmetic.
- **Disk space.** A take does not start with less than 1 GiB free
  (`RECORDER_RESERVE_BYTES`), and the writer stops it there; the state
  gives the free bytes, and clients show the time left for the chosen
  track count and format.
- **Rates.** A file at another rate than the engine (8 to 384 kHz) plays
  resampled on its reader thread, never in the real-time path: `rubato`'s
  asynchronous sinc resampler with its default filter (256 taps, a
  Blackman-Harris window, an automatic cutoff, cubic interpolation of 128
  phases). The reader drops the resampler's delay at the start and
  flushes it at the end, so a file starts at its start. A feed is one
  pass of the file: its reader stops at the end, and only the loop's
  hand-over makes a file repeat, so Loop off lets the pass that plays
  finish, nothing after it plays, and the position follows the audio.
  When the reader of a feed read the whole file with Loop on, the control
  thread hands over a next pass by one rule over named states
  (`LoopState`: reading, read done, ended, staged, ready, handed over,
  took over; `loop_action`). It stages a next pass from the start, gives
  it to the real-time side only when its reader filled it, and the
  real-time side takes it over in the block where the feed plays its last
  frame, at the next frame, with no silent frame. Loop off withdraws a
  staged or handed-over pass; a locate, an unload or a session restart
  withdraws it in any state. The start and the withdraw of a handed-over
  pass are one atomic decision (`FeedStats::pass`: waiting, then started
  or withdrawn, whichever comes first). Every request first adopts a pass
  that the real-time side started, so it acts on the pass that plays;
  a withdraw that comes after the start fails and adopts the pass, which
  plays to its own end. When Loop comes on after the feed's last
  block, the file plays again from its start with the 5 ms fade. The player counts
  its length and position at the engine rate; a new session at another
  rate rescales them. A take is always at the engine rate.
- **Sessions.** The recorder lives as long as the host. A session with a
  clock attaches a new real-time side; the end of a session ends the take
  that runs (its writer closes the file) and pauses the player at its
  position. A recording that the operator did not stop goes on: the next
  session with a clock at the same rate starts its next part at once,
  `take-NNN-2.wav` and on, and the state names the gap
  (`RecorderState::gaps`: the file that stopped, the file that goes on,
  and the time between their last and first frames, about). At another
  rate the recording stops, and the notice says both rates. Clients show
  each gap in a banner on every screen until the next Record. Without a
  clock nothing records or plays, and Record is refused; a recording
  that waits goes on when the clock comes back.
- **Protocol.** `HostRequest::Recorder` (record, stop, load, play, pause,
  locate, loop, refresh) answers `Done` or `HostRefused`; the host sends
  `EngineMessage::Recorder` with the `RecorderState` (the take with its
  time, levels and lost frames, the player with its position, the files,
  the free bytes and the last failure) to every client after its host
  report, at each change, and five times a second while something runs.
  So every client sees the same state (`docs/remote-control.md`,
  "Recorder and player").
- **File transfer.** `Download` gives a file of the folder in parts of
  at most 64 KiB, one per request (refused while it records). `Upload`
  takes a WAV or FLAC file in parts in order into `.<name>.<id>.part` beside
  the files; after its last part the file worker checks that the player
  plays it and moves it into the folder, never over a file. Each upload
  belongs to its client and has its own ID and part file
  (`.<name>.<id>.part`): another client's upload of the same name is
  refused, one client may start its own again at offset 0 (the answers of
  the earlier upload's queued parts do not touch the new one), the offset
  arithmetic is checked, and an upload with no part for 60 s ends and its
  part file goes. Every check of a restart's first part (its length
  against its declared size, the name and its kind, the free space) comes
  before anything changes: a refused restart leaves the earlier upload
  and every record as they were, and no record stays for a refused part;
  an accepted one removes the earlier part file through the ordered file
  worker, after its queued parts; while its
  last part is with the worker, a restart is refused until it answers. A
  part file goes once, with the upload's record: at a restart, an expiry
  (also of a client that went or gave up), a failed part or final check
  (the worker leaves the file, the control thread removes it), and at the
  next start after a stop of the host. A name that a queued delete or rename changes takes no
  other request (load, download, delete, rename, upload, take) until the
  worker answers. A plain `.wav` or `.flac` name only, and not with less
  than 1 GiB free after it. Part files that a stop of the host cut short
  go at the next start. `Delete` and
  `Rename` refuse the file in the player and the file that records. On
  the client, `FileLink` moves a file in parts (`create`, `append`,
  `choose`, `read`): the desktop app writes each part to the chosen file
  and reads each part from it on a thread, so no file sits in memory. A
  browser reads an upload in parts (`Blob.slice`), but has no common way
  to stream a download to a file: it holds the download in memory and
  saves it at the end, so it takes files up to 512 MiB and says so. A
  view-only client may download.

- **Virtual soundcheck.** A mode of the show (`Show::soundcheck`, show
  key 28), so every client sees it in the snapshot and the deltas, also
  after a reconnect. `Request::Soundcheck(true, patches)` starts it with
  the B patch of each channel that the panel showed and the number of
  inputs that the channel takes (`Show::soundcheck_preview`); when the
  engine's own list differs (another client patched a B source, to another
  input too, made the channel stereo or mono, or changed Stay live since), it answers `Failed(PatchChanged)` and changes
  nothing. Else the engine makes one `Change::Combined` from the running show
  (`Show::soundcheck_start`) with `Edit::SetSoundcheck` holding every
  channel's source from just before, and the sets that put each channel
  with a B patch that does not stay live (`Edit::SetStaysLive`, kept in
  the show) on source B. `Request::Soundcheck(false, [])` returns to live in
  the same way (`Show::soundcheck_return`): each kept source back, also
  over a change by hand, so a channel that was on B stays on B; a channel
  added during the mode keeps its source. The source switches crossfade
  as every source switch does. Both answer `Committed`, and need full
  access. While the mode is on, a scene recall leaves every channel's
  source as it is (`Show::plan_recall`), so no recall brings a live
  microphone back to playback or playback over a microphone; a scene
  stored in the mode stores the kept source (`Show::capture`). The hold
  covers every path but the operator's own switch of a channel (also a
  Mackie Rec button in Source mode, which is that switch) and Return to
  live: the start and end sets of a recall and its Undo
  (`Show::plan_recall`), a cue list Go (a recall), the scene actions
  (`Show::scene_action_sets`), and the end of a ramped recall that started
  before the mode: Start drops its waiting source switches, the end holds
  them again (`Show::soundcheck_holds`), and the host report's recall
  fault names them, so the notice says what did not switch. A gang links
  no source. An engine that follows applies the leader's changes as they
  came, so it holds what the leader held. "All channels to A or B" is one
  request, `Request::AllSources(side)`, that the UI soft key and the
  Mackie soft key send and that a scene action runs: the engine resolves
  it when it commits with `Show::all_to`, so a client's older copy of the
  show cannot decide it. It skips a channel with no patch on that side and
  a channel that stays live, and answers `Failed(Soundcheck)` during the
  mode. An engine
  start (also a new session of the host) and a show load end the mode
  with no commit (`Show::end_soundcheck`): a restart may come with nobody
  at the console, and live inputs are the safe state. A show that the
  engine in control sends to a follower keeps the mode, so the follower
  stays equal. A Mackie surface key for it only returns to live: a
  surface has no panel to start from.

## 9. Applications

**Desktop (`apps/lambda`).** One process runs the `Host`, the `Server` and
the UI. With no `--remote`, the UI uses an in-process link to the local
host. Every remote engine goes through `lambda-client`: the Connect screen
opens a `Connection` (a `RemoteLink` on a background thread, with a
`FileStore` in the engine's `remote-clients/` directory), lists saved
engines and the engines that its `Browser` discovers, and keeps "Use this
machine" for the local engine. `RemoteUiLink` adapts the `Connection` to
`EngineLink`. A link that was open and drops because of the network or the
engine opens again without operator action, with a backoff of 0.5 s that
doubles to at most 5 s; the UI then says hello and subscribes again: with
`Since` if the engine run is the same, else with a snapshot
(remote-control.md). Pairing, pin, address and storage errors end
the link and show on the Connect screen. The desktop shows pairing prompts from its own server
in a modal, with the code and a Reset pairing action. The UI shows the host
report of the engine that it is linked to as notices ("Engine", "Audio",
"Show", "MIDI input", "OSC input"), only while the link is connected. On
the in-process link (`EngineLink::is_local`), an engine fault has a
"Restart engine" action; the fault notice of a remote link has none, but
the Setup screen has "Restart the engine" (`HostRequest::Restart`) on
every link. The desktop
always shows a stopped server. While the UI is linked to a remote engine,
or its local link has no host report yet (`LambdaApp::shows_local_report`),
it also shows the state of its own host as "Local engine", "Local audio",
"Local show", "Local MIDI" and "Local OSC input" notices, with
"Restart engine" on a fault. When Tunnel
interfaces are set, it attaches the Network screen once
`Host::tunnel_control` succeeds.

**Headless (`apps/lambda-engine`, binary `lambda-engine`).**

- `serve` runs the `Host` and the `Server` until Ctrl-C or SIGTERM, and
  listens on the local socket (section 8.7). It prints each new pairing
  code once, only when stdout is a terminal. Without a terminal, remote
  requests make no code; `pair` opens one. Saved tokens still work. It
  prints each DSP fault once and keeps running; it exits on `DspHalted`, on
  a start failure, or when the server stops.
- Under systemd (`NOTIFY_SOCKET` set), `serve` sends `READY=1` with a
  status text when the server and the local socket listen, and `STOPPING=1`
  at shutdown. If systemd asks for a watchdog (`WATCHDOG_USEC`), its main
  loop checks `Host::heartbeat` four times per timeout and sends
  `WATCHDOG=1` only if the count moved. A stuck control loop therefore
  stops the keep-alives, and systemd restarts the engine. A session start
  that measures a cost table holds the loop for seconds, so the timeout
  needs a margin (20 s in the NixOS module). Without `NOTIFY_SOCKET` it
  sends nothing.
- `pair` connects to the local socket of the `serve` that uses the same
  data directory, and prints the code and its time left.
- `serve --role`, `--group` and `--peer` set the redundancy role (section
  8.8); `serve` prints each change of the redundancy state. `pair-peer
  --code` pairs the engine with the other engine of its group and stores
  the credentials in `peer-client/`; it refuses a caller that does not own
  that directory. `hand-over` sends `HandOver` through the local socket of
  the `serve` that uses the same data directory, and prints the reason of
  a refusal.
- `serve --web DIR` gives the `Server` the web client's files
  (`ServerConfig::web`); it serves them on the control port.
- `calibrate` starts the host with `Calibration::Always` and stores a new
  table for the show's clock format.
- `devices` lists audio devices; `midi` lists MIDI input and output names.
- The engine name, the MIDI inputs and outputs, the Tunnel and AES67 interfaces, AES67
  master mode, the worker count, the budget, the block size of a local
  device, the extra Core Audio devices and the plug-in rack times and
  worker cap can also change from a paired client (`HostRequest::Change`,
  section 8.2), so a headless engine needs SSH only for the control port,
  the data directory, the redundancy role and the plug-in cores. Those
  stay command-line options: a wrong value can cut the operator off, or
  needs a qualified setup. `serve` saves its options as before; a later
  client change overwrites the same settings.
- `render` runs a show file through the offline engine (`lambda_engine::offline`)
  from an input WAV to a 32-bit float WAV, with 64-frame blocks.
- `plugins check DIR` runs the compatibility check of section 8.9
  (`lambda_host::plugins::check::run`), prints the table and writes the
  JSON report to `--report`.

**Appliance (`nix/`).** The flake gives `packages.<linux>.lambda-engine`,
`packages.<linux>.lambda-engine-tarball` and `nixosModules.default`
(`services.lambda-engine`). The module imports and enables Superposition's
module (rtprio 95, `preempt=full threadirqs`, `ntsync`, the pinned Wine and
Xvfb); it does not copy it. It adds the `lambda` system user (groups
`audio` and `jackaudio`), the data directory (mode 0700), a system JACK
server with the quantum as a system setting (32 frames by default), and the
`lambda-engine` unit: `Type=notify`, `WatchdogSec`, `Restart=on-failure`
with no start limit, `LimitRTPRIO` from Superposition's limit,
`LimitMEMLOCK=infinity` and `CAP_NET_BIND_SERVICE` for PTP. The unit sets
`LD_LIBRARY_PATH` to the library of the JACK server, because the engine
opens `libjack.so.0` at run time. The installed binary defaults to the
service data directory, so `sudo lambda-engine pair` works. The module
drives the hardware watchdog (`sp5100_tco`, `RuntimeWatchdogSec`), enables
SSH, opens the control port and DNS-SD, serves the web client
(`services.lambda-engine.web`, `--web`), passes the redundancy options
(`services.lambda-engine.redundancy`: role, group, main) to `serve`, and has
options for the kernel part
of the BIOS and kernel profile (`isolcpus`, `nohz_full`, `amd_pstate`,
`processor.max_cstate`), which are off until plan phase P0 fixes them. The
tarball holds the binaries with the system loader and no Nix library paths,
a unit file and a README; it needs the glibc version that the README names.
`checks.x86_64-linux.appliance` is a NixOS VM test of the service.

## 10. Recorded plan choices and deferred work

- Speed of the DSP path (9 December 2026). No output bit changed: every
  kernel, the preamp model and a 52-channel show give the hashes of the
  code before (`cargo bench -p lambda-engine --bench dsp -- fingerprint`,
  section 7), and the reference vectors are the same files. What changed
  is the order of independent work, not the arithmetic of a sample:
  - **Chains side by side.** A kernel was bound by the length of one
    recurrence, not by the work. Series filter sections now run with a
    skew of frames between them (`fx/eq.rs`, `run_series`), stereo sides
    and parallel bands and voices run as lanes of one loop, and FIR sums
    run several frames at a time, each in its own order of additions.
  - **Rare checks off the chain.** A subnormal flush on a recurrence is a
    branch that the predictor learns, with the flush out of line, where a
    select put its compare on the chain.
  - **Settled work once.** While no parameter moves, a chunk of 64 frames
    takes one set of controls, and coefficient designs and libm calls run
    only when an input of theirs changes its bits. `floor`, `round` and
    `fract` are libm calls on the x86-64 baseline; the hot paths use casts
    where the value range makes them equal.
  - **Stages over a chunk.** Paths with no feedback (key, curve, gain,
    oversampling FIRs, wave shapers) run as their own loops over a chunk,
    so they vectorize; `fast_exp2` has selects in place of early returns
    for the same reason.
  - **The mix path and admission**: section 5, "The price of an op".
  - **Edits.** `Show::lookup` finds objects by ID through maps built once;
    validation, scene capture and recall and the parameter slot table of a
    layout use it, where each lookup searched a list.
  Left as they are, each for a reason: the limiter and the transient
  shaper (no bit-identical form was faster); the designs of a moving EQ
  band, de-esser and reverb (libm calls whose arguments change on every
  frame); a bypassed insert still runs its kernel (section 5); the plan
  build still makes the state of every strip, also of a strip that
  carries (`Plan::install` needs it when the plan before is not the one
  it was built against). `fx/multiband.rs` holds lane forms of
  `FilterState::tick`, `PeakDetector::tick` and `fast_log2`: a change to
  one of those must change its lane form, and the fingerprint shows a
  difference. The process does not lock its memory (`mlockall` needs FFI,
  so it belongs in `quanta-audio-io`): a DSP worker takes a page fault on
  the first write to a page of a new delay ring or kernel after a plan
  change, and the calibration leaves such faults out of its prices.
- Two x86-64 builds (21 December 2026). The Linux package holds
  `lambda-engine` for the x86-64 baseline and `lambda-engine-v3` for
  x86-64-v3 (AVX2). At its start the baseline build runs the other one in
  its own place (`exec`: same process ID, arguments and environment) if the
  CPU has every feature of that level (`apps/lambda-engine/src/cpu.rs`). A
  52-channel show takes about 13% less time, with the same bits. The choice
  is per program and not per kernel, because `#[target_feature]` reaches
  only code that inlines into the marked function: a dispatch around a task
  left every kernel on SSE2. No unsafe code is necessary. `cargo build`
  makes the baseline build only; the benchmark compares the two
  with `RUSTFLAGS="$RUSTFLAGS -C target-cpu=x86-64-v3"`. There is no
  AVX-512 build: it is about 4% faster than AVX2, and only with 512-bit
  registers turned on by an unstable flag. Wider registers do little for
  the kernels of one channel, which wait on their own recurrences.
- Bus formats (14 November 2026, the faults and console features plan, E1;
  decisions 7, 8 and 9). A bus has a format; channels and FX kernels stay
  mono or stereo. The format encodes as the channel count in the bus's old
  width key, so an old show loads unchanged. The loudspeaker directions are
  the nominal ones of ITU-R BS.2051-3 (upper layer at 30°; 7.1.4 upper
  layer checked against the published tables) and BS.775 for the 5.1
  surrounds at 110°. A channel has the position values only while it
  sends to a surround bus or names a renderer object (E2), and a send has
  its own only while its bus is one, so old shows keep their parameter
  lists and scenes. An edit that takes a channel's position values away
  (its last surround send, the bus, the bus format, the object or the
  renderer) also removes their MIDI bindings and soft keys in the same
  transaction (`Show::apply`; scene bodies keep the values and a recall
  skips them, section 6); the channel keeps the values.
  Before 16 November 2026 such an edit failed validation when a scene or
  a binding held one (review of E1). Presets and templates hold no
  position values, and OSC stores no map (an address resolves when it
  arrives). A stereo source
  into LCR is balanced on L and R and gives C nothing; at centre share 0 a
  send into LCR is bit-identical on L and R to the same send into a
  stereo bus, for each tap, follow pan, channel pan and send pan: a
  post-fader send that follows the channel's pan takes the channel's
  panner gains, then the send gain, then its own pan as balance, in a
  stereo bus's order (review of 16 November 2026; before it, the send's
  own pan was lost there). A moving position is computed per 16-frame
  segment, not per frame: the work is bounded by the measured source
  price, with no new calibration entry, and settled gains stay exact.
  LCR keeps per-frame gains for its stereo-bus identity (it is cheap). A
  surround bus has one polarity switch.
  Dynamics: the keyed kinds (compressor, gate, expander, dual expander,
  character compressor, and from 28 November 2026 the de-esser, the
  multiband compressor and the dynamic EQ) are linked through the fold
  key; the limiter and the transient shaper run their groups unlinked. A metered tap on a surround bus measures the fold, with no
  per-channel BS.1770 weights. OSC reaches the channel's position values
  (`position/...` keys); a send's position and LFE level are reachable by
  MIDI and clients but not by OSC, as a send's pan is not. Not done: bass
  management, a plug-in per channel pair on a surround bus, a surround
  channel input.

- Object positions to a renderer (16 November 2026, the faults and console
  features plan, E2). The format is ADM-OSC v1.0, the living standard of
  16 October 2026 (immersive-audio-live.github.io/ADM-OSC), checked on 14
  November 2026: `/adm/obj/<n>/aed` (`fff`; azimuth -180 to 180, positive
  to the left; elevation positive up; distance 0 to 1) and `/name` (`s`,
  128 characters at most), in one bundle per object, time tag
  "immediately". ADM-OSC's minimum sender sends `aed` or `xyz`; Lambda
  sends `aed` only. It never sends `gain` or `mute` (the fader and mute act
  on the audio that Lambda sends) and does not read the renderer's query
  replies. Divergence, centre share and spread are not sent: ADM-OSC has
  no such values. Removing a renderer clears its channels' objects; it is
  not refused. The address is an IP address with no name lookup, so the
  host never waits for DNS. The worker follows the show as a hub client,
  so it sees what clients see: a ramp is reproduced from the set's ramp
  time, linearly, as `control::ramp` moves the audio. Distance is a
  channel parameter (35) stored with the object, absent at 1; the model
  numbers taken are show key 64, channel key 37, edits 134 to 137, errors
  133 and 134, object-ref 51, capability key 62 and host-report key 51.
  The tests use a loopback socket as the renderer; no real renderer was
  used. Not done: other renderer protocols (the enum leaves room; the
  native d&b DS100 addresses are not verified), Cartesian `xyz`, `w`
  (extent), and reading a renderer's replies.

- v1 has channel direct outputs at the pre-insert, pre-fader and
  post-fader taps (section 5). Output sources are buses, the cue bus and
  channel direct outputs. An engine declares its taps in
  `Capabilities::direct_taps`; the PC engine runs all three.
- Channel alignment is 0 to 340 ms in the show model, as on the reference
  console (13 November 2026; 680 ms would double the memory). The range
  of an engine is its own: it states its largest channel delay in
  `Capabilities::max_channel_delay_ms` (key 15), and it clamps a larger
  show value to it. An absent key means 10 ms, so the Qubit role keeps
  its channel memory size. The PC engine runs 340 ms. A show from before
  this change holds at most 10 ms and sounds the same. The UI ends the
  alignment scale at the engine's value, and shows both delays in ms,
  metres, feet or samples (`docs/ui-design.md`, §5). Redundancy does not
  compare the channel delay of the two engines yet: a backup with a
  smaller maximum clamps a longer delay. A bus delay is 0 to 680 ms, as
  on the reference console (9 November 2026); it is the operator's
  offset, like the alignment. A stereo channel has a stereo mode and width (9 November
  2026). Reverb is the eight-line FDN in
  `spec/dsp/reverb.md`; delay is the manual/tempo-sync stereo delay in
  `spec/dsp/delay.md`. Incoming MIDI clock is not implemented. Tap tempo
  runs through `SoftKeyAction::TapTempo` (UI soft keys and Mackie F1–F8,
  which set `tempo_bpm` on every Delay without forcing Sync on so manual
  slap delays stay untouched) and through the Delay editor's Tap button
  (which sets `tempo_bpm` and enables Sync on that Delay).
- An FX kind that the engine does not run is a placeholder (section 5):
  the show keeps it with all its settings and admission does not reject
  it. A new nested wire-enum value, including a new FX kind, requires a
  protocol major version. `FxKind::Plugin` (12) and the kinds 13 to 31
  were added before the first release.
- The native FX library covers the Allen & Heath Avantis set, DEEP models
  included, by function and circuit family, not by product emulation
  (7 November 2026). New kinds: graphic EQ, console EQ, dynamic EQ,
  multiband compressor, character compressor (eight models), dual-threshold
  expander, transient shaper, gated reverb, chorus, flanger, phaser, pitch
  shifter, rotary speaker and bass enhancer. Existing kinds gained the
  compressor types, a gate key filter, delay characters, two reverb modes
  and a second preamp stage; their old defaults stay bit-identical. Codes
  13 to 26 are PC only; the Qubit role decides when it adopts them. The
  Compressor and Gate additions change the Qubit baseline contract.
  Avantis features that are not FX (the automatic mic mixer, duckers) are
  not in this set.
- A look-ahead peak limiter, `FxKind::Limiter` (code 27, 10 November
  2026), protects the main bus and in-ear mixes: no output sample is above
  its ceiling, for any input (`spec/dsp/limiter.md`). It is PC only, an
  insert like any other kind, in the Dynamics family. Its look-ahead is
  fixed at 1.5 ms (72 frames at 48 kHz, 144 at 96 kHz), because a kernel's
  latency is fixed and the compiler compensates it at plan time. The limit
  is on sample peaks; true-peak (oversampled) limiting is not in it. A
  stored calibration table of format 2 has no cost for it and does not
  load (format 3); the host measures again.
- The limiter has a true-peak mode (14 November 2026, plan D2): the
  choice `detect` (parameter 4), Sample (the default, the 10 November code
  path, bit-identical) or True peak, in which the gain computer also reads
  the 4× oversampled peak of the BS.1770 annex 2 filter, 6 frames late,
  inside the fixed look-ahead, so the latency stays 72 and 144 frames. The
  output's true peak stays within the ceiling plus 0.1 dB on the test
  signals of `spec/dsp/limiter.md` (0.057 dB measured), and sample peaks
  stay at or under the ceiling exactly. The limiter uses 4× at 96 kHz too,
  where the meters use 2×: at 2× the measured margin was 0.30 dB. The
  vectors list the new parameter in every case and add the point
  `true_peak`; the audio of every older case is unchanged. A stored
  calibration table of format 4 measured only the sample mode and does not
  load (format 5); the host measures again. A change of `detect` applies to the
  frames that enter after it (review of 14 November 2026): each frame
  keeps its mode through the delay, so True peak going on ramps the gain
  as an attack (at most 0.033 dB per frame on the spec's sine, where the
  first version stepped 0.23 dB). The vectors did not change.
- Vocal and guitar kinds (28 November 2026): `VocalTuner` (code 29) and
  `Harmoniser` (30), in the Modulation family, and `AmpCab` (31), in the
  Colour family, all PC only (`spec/dsp/vocal_tuner.md`,
  `spec/dsp/harmoniser.md`, `spec/dsp/amp_cab.md`). The tuner and the
  harmoniser share one YIN pitch detector at a 12 kHz analysis rate. It
  spreads its analysis over the frames of each 5.33 ms hop, one lag per
  frame, so its cost is the same on every frame and block size; one burst
  per hop made the 16-frame p99 13 times the median. Both report 0 frames
  of latency, as the pitch shifter does: the dry path is not delayed and
  the wet path carries the shifter window. The amp reuses the valve
  preamp's half-band pair, so its latency is 32 frames at both rates for
  every amp, cab and mix. A stored calibration table of format 9 has no
  cost for them and does not load (format 10); the host measures again.
- Loudness, true-peak and correlation meters (14 November 2026, plan D1,
  decision 6): the show names at most 4 metered taps (show key 24, edits
  72 and 73, model errors 62 and 63; gaps before them for parallel work),
  and their state is the engine's (section 5.2). After review (14 November
  2026): gating runs block by block on a 0.002 LU histogram (-70 to
  +61.072 LUFS, `+inf` over range), within 0.001 LU of the exact blocks;
  ring blocks carry a mark, so a tap change, a reset, a start or a stop
  takes effect at a defined block and a width change keeps the queued
  audio's width; a tick does a bounded amount of meter work; edits 72 and
  73 make no plan (they did compile one), also for a show that is not
  admitted; the 96 kHz K-weighting keeps the 48 kHz table's high-pass gain
  (it read 0.022 LU low). Capabilities key 20,
  subscribe keys 12 and 13, request 14, meter frame keys 5 and 6. The
  true-peak table of BS.1770-4 annex 2 is written from memory of the
  recommendation and checked for its symmetry and DC gains, not against
  the published document (`spec/dsp/meters.md`). Not done: OSC and MIDI
  addresses for the meters, a sound-level (SPL) meter, enforcement of the
  marks, metering the cue bus, carrying the integrated value to a backup
  engine.
- A mute stops every send (9 November 2026). Before, a pre-fader send was
  taken before the mute, so a muted channel still played in every monitor
  mix. Now the mute applies to pre-fader sends too, as on the reference
  console; PFL, the pre-fader meter and direct outputs still read before
  the mute. The show format stays 1 and a document does not change, but an
  existing show with a muted strip and pre-fader sends sounds different.
  This changes the base contract (`spec/dsp/base.md`): the Qubit role must
  follow it. A stored calibration table of format 1 does not load (the
  strip and source ops now include the mute of a pre-fader send); the host
  measures again.
- The strip input and send rules (9 November 2026) add document keys:
  bus 12 (pre-fader point), 13 (follow pan), 14 to 16 (trim, polarity,
  delay) and channel 14 and 15 (stereo mode and width). Each is left out
  while it holds its default, so a document written before loads
  unchanged and the format stays 1. The pre-fader point is an edit
  (`SetPreFaderPoint`, a new plan); the others are parameters. OSC reaches
  none of them yet (its strip addresses are fader, mute and pan); a MIDI
  map reaches the continuous ones (bus trim and delay, stereo width).
- DCA groups, mute groups and the monitor (10 November 2026, plan P3
  items 3b and 3e). A DCA adds its dB to the member's fader (one sum,
  rounded once), so one DCA is bit-identical to the member's own fader
  holding the sum; several DCAs add in show order. Groups live on the
  control side, so membership needs no new plan and a group has no DSP
  cost. A MIDI `SetParam` binding can target a DCA fader (a continuous
  number). No MIDI action switches a DCA mute or a mute group yet:
  `SetParam` takes a continuous number and `ToggleMute` takes a strip. OSC
  reaches none of them. The cue monitor
  adds a solo mode (additive or exclusive, show state, not in scenes),
  dim with its level, mono and a PFL trim (parameters, not in scenes).
  Not done: DCA spill, soft keys, solo in place (decided against on
  3 October; reversed and done on 25 November, below), a second cue bus
  (done 25 November), talkback, listen points.
- The signal generator and talkback (10 November 2026, plan P7 "Signals",
  section 5). The generator's top level is −18 dBFS for every kind,
  because pink noise peaks 15.1 dB over its RMS (measured over the noise
  source's full period); a per-kind top would make a kind change refuse or
  clamp a level. The level is the peak of a sine and the RMS of noise. A
  kind change goes through off (5 ms down, 5 ms up) rather than
  crossfading two kinds. Talkback is momentary on the client that holds it
  and ends when that client detaches. A stored calibration table of format
  3 has no cost for the new ops and does not load (format 4); the host
  measures again. Not done: band-pass noise, a sweep, a second generator,
  the generator as a channel source, a talkback high-pass filter,
  talkback to the cue bus, OSC and MIDI addresses of their own (a MIDI
  `Toggle` or `SetParam` binding and a soft key toggle can target them
  already).
- Side-chain keys (10 November 2026, plan P7 "Side-chain key"): a key
  from any strip at its pre-insert, pre-fader or post-fader tap, in the
  same block, by moving the keyed strip to a later layer (section 5). This
  was chosen over a key one block late (1.3 ms for 64 frames at 48 kHz),
  which would open a fast gate too late on every hit. A key with more
  latency than the audio is used late and reported, not compensated by
  delaying the audio. A compressor with a key is the ducker (factory
  preset "Ducker"). Scenes, templates and presets do not hold a key: it is
  structure. Not done: keys for plug-ins, the de-esser and the multiband
  kinds, a key from an I/O input that is not a strip (make a channel for
  it), the automatic mic mixer.
- Plug-in editor windows are in (10 November 2026): native windows on the
  engine's screen first, the streamed window in the UI later. The audit
  plan had editors as later, not in v1. On macOS an editor was the
  worker's own window on the engine's screen until the macOS stream (26
  November 2026, below); without the stream it still is, and a UI on
  another machine says so.
  Edits in the window are show values (section 8.9, "Window edits"). Not
  done: the window's position, reopening a window after a new worker.
- Streamed editors on Linux (10 November 2026, section 8.9, "Streamed
  editors"). The capability is the editor mode, `Screen` or `Stream`,
  changed in place. The host, not the engine, relays the pictures:
  Superposition's streamer sends zstd tiles over a Unix socket, and the
  host re-encodes changed tiles as RGB rectangles in raw DEFLATE, because
  the UI also builds for the web, where a C zstd does not build; RGB and
  DEFLATE were chosen over raw RGBA (about six times smaller on ZamComp).
  A picture is the answer to a request, so a client has one picture in
  flight and the engine never queues them. Pop-ups come as more windows
  with their place, not composited, so a menu can reach past the editor
  window. Control: the client that opened the editor last holds it.
  "Touch and slide" (after Waves eMotion LV1): `PluginLive::touched` names
  the parameter of the newest window edit, and the UI gives it one large
  fader. Not done: the macOS streamed mode (Superposition streams from the
  worker there, not verified on a Mac), restarting a streamer that went,
  plug-in dialog windows without a slot, a picture of more than one
  editor at a time per client.
- Streamed editors on macOS (26 November 2026, section 8.9, "Streamed
  editors"). Each worker streams its own editor windows over the same
  session as the Linux streamer, so one relay serves both systems. The
  window stays off the engine's desktop (Superposition's hidden-editor
  option, added for this), because an editor that the operator works in a
  page must not cover the engine's screen or take its focus. Pictures
  came first from `cacheDisplayInRect`, which has Core Graphics content
  only (ZamComp, OpenGL, gave one flat colour, and its toolkit put a
  window on the screen by itself). They come now from the window server
  through ScreenCaptureKit's current-process content, which needs no
  permission and pictures OpenGL and Metal too (ZamComp and the JUCE
  editor of FETish were checked); the window refuses the toolkit's calls
  that order it in. The flat-picture rule (`EditorState::OnScreen`) stays
  for an editor that the window server does not picture either.
- Streamed editors that open soon (27 November 2026, section 8.9,
  "Streamed editors" and "Live state"; the owner: "loading the plugin window
  could be faster", now that a plug-in's card opens its editor). With
  `FETish` and `AGain`, from the open request to the first drawn picture at
  a client: an open within 1 s of the last close of the same worker took
  about 735 ms, as the worker connected again only 1 s after the relay hung
  up; now about 60 ms (`AGain`) and 135 ms (`FETish`, of which about 75 ms
  is the plug-in attaching its view). The first open after a worker start
  took about 230 and 450 ms, now about 200 and 285 ms: the metadata reads
  that an open waits for were one per 9 ms (the worker's loading thread
  slept up to 8 ms before it saw a read), now one per 1.2 ms. The other
  first-open costs are the process's first window (about 75 ms) and its
  first screenshot (about 80 ms). The other choices: an open that does not
  wait for the metadata (a window edit before the last read would not be
  known, so a scene could miss it), a dropped first screenshot while the
  plug-in attaches its view, and a listing of the shareable content when
  the worker starts (each saved less than 10 ms); a picture of a window
  made when the worker starts would save the first window and screenshot
  but costs each worker a window; and keeping closed editors open.
- Streamed editors that keep up (27 November 2026, section 8.9, "Streamed
  editors"; the owner's report: a FabFilter Pro-Q 4 editor felt slow). For
  a window of 1200 × 750 points that changes all the time, the worker gave
  about 21 pictures a second, each 32 to 38 ms after the plug-in drew it:
  one screenshot at a time every 33 ms, about 20 ms each plus 3 ms to draw
  the image into pixels, and the picture that went out was the one of the
  pass before. Now up to two screenshots are on their way, each picture
  goes out when it comes, and the pixels come from the sample buffer:
  about 35 a second, about 15 ms old. With the relay's 25 ms bound (it was
  33 ms), a drag on AGain's slider gives about 31 changed pictures a
  second at a client (26 before), and a step of the drag shows in a
  picture about 20 ms after the input (57 ms before). The other choices:
  a capture stream (`SCStream`), which gives no frames of a window that
  is not ordered in; and fewer codec steps for an in-process client
  (zstd, then DEFLATE), which cost about 1 ms each for such a window and
  would need a protocol change.
- Streamed editors without waits in Lambda (10 December 2026, section 8.9,
  "Streamed editors"). Measured on Linux with ZamComp
  (`plugins_editor::a_streamed_editor_shows_a_drag_soon`, 60 drag steps
  each, from the input to the first picture at the client with the
  step's look): 12 ms median, 21 ms 95th percentile after a quiet
  window; 16 ms and 23 ms for a step soon after a picture. Two waits were
  Lambda's: the answer waited up to 5 ms for the control loop's tick,
  and a step soon after a picture waited up to 25 ms for the relay's
  bound. Now the relay wakes the control loop, and the bound is 10 ms:
  10 ms and 17 ms after quiet, 12 ms and 17 ms in a drag. The rest is the
  worker's editor drawing the step (0 to 17 ms) and the streamer's capture;
  zstd decoding (about 0.04 ms) and the DEFLATE encoding of a knob's
  tiles (about 0.1 ms) were never the cost. The streamer already captures
  on damage, at once after a quiet window, so it was not changed.
- An editor fault is not the plug-in's (26 November 2026, the first Mac
  report). Its worker answers the supervisor's parameter reads on the
  window's thread, not by stopping its audio, and refuses other work that
  needs that thread while the window keeps it busy for more than 250 ms.
  A worker that is replaced while the plug-in's window is open is not
  counted toward its quarantine; the window closes with the worker, and
  the plug-in's page says so. The other choice, counting it, quarantined
  FETish after three replacements that its open editor caused.
- Rack starts and the plug-in control path (10 December 2026, section
  8.9, "Workers", "Live state" and "Window edits"; the owner: "make native
  and Windows VST3 plug-in performance way faster"). Measured with the
  `plugin_control` example of `lambda-host` on the Ryzen 5 9600X: the test
  plug-ins and three Zam plug-ins, 64 frames at 48 kHz, no plug-in cores.
  The worker's time for a block was 4 to 6 µs (99th percentile, most of
  it the wake) and 360,000 blocks at 32 frames had no miss before and
  after: the time was in the control path and in the starts.
  - A control request took 1 ms or more: the worker's control thread
    slept 1 ms between two looks for the answer, and an answer of the
    worker's main thread waited for the next audio block (8 ms with no
    audio). Now each thread is woken. 200 value
    writes and a state save: 200 ms, now 2 ms (4 ms under Wine). One
    state save: 4.3 ms, now 0.06 ms. The display text after a write:
    2.7 ms, now 0.08 ms. The live parameter lists of 8 racks of
    ZaMultiCompX2 (39 parameters each): 1.1 s after the show, now 26 ms.
  - Racks started one after the other, and a rack that closed held the
    supervisor until its worker had exited. Racks start together now, in
    batches, and a stop does not wait. 8 native racks played 64 to 154 ms
    after the show, now 18 to 25 ms (32 ms with the old helpers); 4
    Windows racks 275 ms, now 123 ms; 12 Windows racks play after 0.22 s.
    A replaced worker is killed at once, so its rack has the new worker
    100 ms sooner (by the code, not measured).
  - The first Windows worker of an engine start came 5.3 to 5.8 s late
    on this machine, now 65 ms: its GPU was in runtime suspend, and Wine's
    desktop process waited for it. Wine processes and workers on the
    private display render in software and do not open the GPU.
  - The private display took 1.6 to 3.4 s to start on this machine, at
    every engine start, for the same GPU: now 20 ms (section 8.9,
    "Workers").
  - The host's cost of a plug-in slot in a block, apart from the plug-in's
    own work (Superposition's `block_cost`, in-process): one gain slot at
    32 frames 411 ns, now 180 ns; eight 3.17 µs, now 1.26 µs.
  - Defects that ended on the way: the worker took only the rack indexes
    0 to 7, so the ninth rack of a host never started; a Wine worker ended
    at its first control request on a host with both `RLIMIT_RTPRIO` and
    rtkit (section 8.9, "Workers"), so Windows plug-ins were quarantined
    as hanging; a worker that started on a loaded machine refused its
    first request; and news that the control thread had not taken (an
    adopted value) was committed after a newer value of the operator and
    wrote the old value back. That last one showed when the parameter
    reads became fast: a new instance is adopted before the operator's
    first value. A committed value now removes that news, and the echo
    filter moved to the control thread's handle, where a take and its
    echoes are in order: in the supervisor, the echo of an older edit of
    a drag was written to the plug-in, and the control jumped back.
    A written value is read again after the plug-in played it (section
    8.9, "Live state"): the fast reads come before the first block of a
    new worker, and a plug-in that shows a written value only after it
    played it showed the old one for good.
  Not done: scans in parallel (a new bundle takes about 10 ms native and
  55 ms under Wine, a known one under 1 ms); `wineboot` at each engine
  start (it cannot be skipped: Wine runs it at the first process of a new
  `wineserver` anyway, and without the Mono and Gecko override).
- Plug-ins (section 5.1): templates hold catalogue kinds only, not
  plug-ins. Plug-in states are by reference on the wire (13 November 2026,
  section 6): a state is at most 16 MiB, the snapshot stays one message of
  at most 1 MiB, and the engine refuses a change after which it would not
  (`Limit::Message`, section 8.2). The other choice, a chunked snapshot,
  sends every state to every client at each connect. Scenes use the same
  design (25 November 2026, section 6, "Scenes by reference"), and their
  bodies are written once by hash beside the running show's file. Not
  done: plug-in states are still written whole at each autosave (the same
  store beside the file would write each once). A show list reads only the
  start of each file (14 November 2026). A preset list runs on the storage
  thread and decodes only new or changed files (16 December 2026, section
  6). A changed file is still read whole once. On Linux the host runs
  racks through the plug-in supervisor (section 8.9) and gives them to
  each session.
- Large show documents on the control thread (14 November 2026). Still on
  the control thread, and so a stall of control (not of audio: the I/O
  callback and the DSP workers do not wait for it): a show load (read,
  decode, validate, hash each state, the wide length and the plan), an
  explicit Save and Save As (attach, encode, write and sync), an uploaded
  show when its last chunk comes (decode, hash, validate, encode, write),
  and a download chunk (one 64 KiB read). The largest show, 128 MiB with
  120 MiB of states, costs one read or write of that size, one SHA-256
  pass over 120 MiB and one CBOR pass; on a desktop SSD that is in the
  order of a second, not measured here. Meanwhile parameter sets, meters
  and clients wait. Explicit saves do not go through the autosave writer,
  because their answer reports the write's result. The rule for a live
  show: load, save and upload large shows outside the performance. Moving
  them to the storage thread with a later answer is the next step.
- The plug-in rack limits are host settings with measured defaults
  (10 November 2026). The operator changes the rack time floor of a row
  and the worker cap on the Setup screen, or resets the rows to the
  defaults, without `serve --qualify`. The defaults stay in the code, and
  an unchanged machine stores no table, so it gets new measured defaults
  with a new Lambda version (section 8.9).
- Extra devices are a host setting; the layout uses stored counts
  (10 November 2026). A show on a local device keeps one clock device
  (`ClockSource::Local`), and the show format does not change: the extra
  Core Audio devices belong to the machine, next to the block size. The
  stored counts keep each patch on the same channel when a device is
  missing or reports other counts (section 8.3). An entry keeps its counts
  until the operator removes it and adds it again. Multi-device JACK is
  not planned: one JACK server is one device.
- Disable, FX scope rules and the FX update (10 November 2026), after a
  look at the Waves eMotion LV1. Disable is a second state beside bypass:
  the instance keeps its settings and its place, and the plan treats the
  position as empty, so it costs nothing. It is structure, as on LV1,
  where scenes never change rack structure. A disabled plug-in left its
  rack, and the plug-ins on both sides joined one rack; since 14 November
  it stays in the rack as a slot that is off (the entry "Disable with no
  rack restart" below). A recall-safe or
  scoped instance is a scope rule (`StripSet::Fx`) that decides before the
  strip rules, not a second mechanism. `UpdateFxInScenes` refuses a named
  locked scene and skips locked scenes only for "every scene", because an
  edit has no partial result to report. Templates and presets keep the
  disabled flag; scenes do not. Document keys: fx 7, template-fx 4,
  preset-fx 4; edits 68 and 69 and model error 58 (a gap after 63 and 54
  for parallel work). The format stays 1. The insert menu sends these edits
  (`docs/ui-design.md` §5.3).
- Every channel and every bus has 8 insert positions (10 November 2026).
  This replaces the product plan's choice of four or eight positions per
  channel and the four positions of a bus. Older shows load (section 6).
- Click-free structure changes (13 November 2026, the faults and console
  features plan, package B and decision 1). Bypass is a 10 ms linear
  crossfade, in the base contract that the Qubit role shares
  (`spec/dsp/base.md`, "Insert bypass"); only the 10 ms after a toggle
  differ from the hard select before, and no reference vector toggles
  bypass. A structure change fades the affected strip, 5 ms down and up.
  Running the old and the new strip side by side for the fade would need
  no dip, but the strip would cost twice during the fade, admission would
  have to price it, and it needs a second plan swap. A delay that changes
  its stage count starts empty and the strip fade covers it: the lead
  waits until the dropped old delays hold silence. Moving the old content
  into the new delay was not chosen: a longer delay needs older history
  than the old one kept. Review fixes (14 November 2026): a new send or
  output fades in at the input of its delay, so no delay length can make
  its first sample step; a removed send closes its gate and a removed or
  re-sourced output fades out before the new plan installs; a change of
  a bus's pre-fader point fades the pre-insert tap too; key listen
  follows the strip fade, and the cue sources fade back when it ends. A
  key change fades the keyed strip, for its key listen; the programme
  dips as for an insert change. A new key delay feeds the detector its
  own input until it is full; holding the gain computer at unity was not
  chosen, because the programme would swell for the fill. The fade tests
  also require each output to come back to what a new engine with the
  edited show plays. `EngineControl::installed_revision` (section 5) is
  for redundancy: an engine that follows is not ready (`not-ready` 1,
  Syncing) while its audio side has not installed the last change, so a
  hand-over in those milliseconds is refused and asked again. Not done: a key listen
  that ends by a new subscription or a disconnect still cuts the key
  (the cue sources fade back); a change of a send's tap parameter
  switches at the next frame, as before.
- Disable with no rack restart (14 November 2026, the faults and console
  features plan, item A2 and decision 2; section 5.1, "Slots that are
  off"). A disabled plug-in keeps its worker slot and its latency reserve
  while another plug-in of its rack runs, so a disable is a dip of the
  strip and no restart: the neighbours keep their tails and envelopes. The
  switch goes through the rack's lane, not through a `RackHost` call on
  the control thread: the lane is timed with the blocks, so the rack asks
  for it exactly after the strip fade and the install, and stops
  publishing until it is applied, for at most 250 ms of blocks (next
  entry). A control-thread call is not ordered with the install. A full-rack bypass now tells the worker after the
  engine's crossfade, and back before it (section 5.1, "Bypass"); before,
  the worker bypassed at once and the crossfade jumped.
  - **Make the new rack before the old one stops** (design note, not
    built). Add, remove and move of a plug-in still open a new rack: the
    strip dips, the new workers load every plug-in, and wet audio returns
    three valid blocks later; the plug-ins that stay lose their tails. The
    fix is an install that waits for the host: the lead holds the new plan
    while the old rack keeps playing, and the strip task of the old plan
    also publishes its input to the new rack's lane (no output used), so
    the new workers start, load, warm up and fill their delays on live
    audio. The new plan installs when the new rack has had its three valid
    blocks, counted in blocks (the fake is ready at once, so offline
    renders stay deterministic), or after a time limit, when it installs
    as today. The lead needs a "wait for rack" state beside the hold of
    the strip fade, and the old plan must give the new plan's lanes a
    place to publish. The supervisor runs two racks for one strip for a
    time: the worker cap, the plug-in cores and the bank count must hold
    both, and admission must price the strip's layer with both racks (two
    windows) or refuse the overlap and restart as today. The new rack still
    starts the plug-ins that stay from the show's state, not from their
    live state, so their tails are still lost: only a crossfade from the
    old rack's output to the new one hides that.
  - **A plug-in into a free slot of a running worker.** Read in the
    pinned worker source (`sp-plugin-worker` `main.rs`,
    `worker_runtime.rs`; not run from Lambda): yes. `LoadPlugin`,
    `UnloadSlot` and `ReorderRack` are chain edits "while the rack keeps
    processing": the loading thread loads and activates the plug-in off the
    processing thread, a `LoadPlugin` needs an empty slot, and the
    processing thread inserts it between blocks and warms it up for three
    good blocks behind its input delayed by its latency, then fades it in
    over 16 frames. So an add, remove or move inside one segment can keep
    the worker and the other plug-ins' state, with the rack carried by a
    map of slots as the switch here does; a change of segments (a new
    platform) still needs another worker. The supervisor does not use
    them yet.
- Slot switch limits and plug-in costs (14 November 2026, review of the
  plug-in racks; sections 5.1 and 8.9). A slot switch holds the strip for
  at most 250 ms of blocks, counted on the engine side, then plays the
  fallback: a supervisor that gave up, a scan, an editor request of up to
  30 s or a lost answer must not keep a strip silent, and a dry strip is
  the normal fallback. A scan answers `Unavailable` rather than serving
  switches between bundles: the scan runs on the supervisor thread, and
  the answer is one flag. The rack asks again after every `Waiting`, so
  the newest request decides. Only an imported cost refuses a show: a
  learned one comes from whatever load the machine had and cannot be
  checked, so it warns; it is the lowest of the last 5 sessions, so it
  improves when the load goes. Admission asks the supervisor's catalogue
  for the version at each check, so a scan that installs a newer build
  changes admission in the running session (a show load or an edit after
  it); before the first scan ends, the show's version counts. The machine
  identity is the CPU model name and the logical CPU count: enough to
  tell a workstation from an appliance, not two machines of the same
  model under different cooling.
- Remote preamps (14 November 2026, the faults and console features plan,
  package F1, section 8.10). Preamp values are edits, not parameters: a
  parameter would need a slot in the engine's plan, and a preamp has no
  DSP. The owner list lives in its own `preamps` file, beside the
  settings, so the settings document keeps version 9. A stereo channel
  shows the preamp of its first input. Not done: the Tunnel (Phonon)
  backend on the product channel (package F3; it waits for the Tunnel and
  Phonon change proposal and Phonon's message schema), the Core Audio
  backend for local interfaces (F3, in `quanta-audio-io`), gain
  compensation of a gain step at the reported media time (F2), identify,
  and an owner claim that the device enforces. F2 and the draft Phonon
  backend came the same day (next entry).
- Alignment groups (14 November 2026, the faults and console features
  plan, item C2). Groups hold outputs, not channels, as on LV1; sums stay
  aligned, and only the output padding is per group. The cue bus has one
  alignment: groups with a cue output join at the largest latency of
  those groups, so no cue output needs its own delay. A fixed latency
  includes the one block and leaves out D, so a new receive delay does
  not change it. Compensation off for a rack plug-in leaves out its
  reserve; the rack's block only when every plug-in of the rack is
  uncompensated (the simplest rule; a rack still delays by one block while
  one plug-in is compensated). A send tap change that crosses insert
  latency makes a new plan and goes to it, not to the old plan, so no
  block plays a tap at the old alignment. Not done: an AES67 send over two
  groups is refused, not split.
- Compensation review (14 November 2026, review of item C2 with bus
  formats). The compiler keeps two latencies per strip, the aligned one
  and the real one, and carries both through every bus: a bus is as late
  as its latest source after its delay (the latest, not a mix, when its
  sources differ; with one source it is exact). Keys align against the
  real one. A send tap change across inserts with latency fades its
  strip: the check compares what the source reads, not the bus's
  pre-fader point, and a tap change across uncompensated latency makes a
  new plan too (it moves the send in time, not the alignment). An output
  whose delay gains or loses a stage fades on its own fade, not its
  strip's, so an edit in an automatic group leaves a fixed group's output
  of the same strip bit-identical. A re-patch keeps the output's group in
  the model, not in each client: the matrix and other clients send a
  patch with no group, and only `SetOutputGroup` moves an output to the
  default group. A preset or paste onto an FX of the same kind sends
  `SetFxDisabled` and `SetFxUncompensated` where the copy differs, so the
  result does not depend on whether the position was empty; the FX keeps
  its own key (a copy holds none). Admission prices each delay stage past
  the first as one bus input op per channel: the table has no figure for
  a bare delay stage, and that op is the smallest measured one that holds
  a delay line. It is conservative (on the test machine, 64 outputs at
  100 ms measure 0.95 ms per block in a debug build against 2.6 ms
  admitted). Tests also hold, with no change needed: a pre-insert and a
  post-insert send of one strip meet aligned at a later sum through two
  buses; compensation off in a rack with a disabled plug-in follows the
  reserve rule of 5.1; groups, a fixed latency and compensation off work
  on a 5.1 bus.
- Gain compensation and the draft Phonon backend (14 November 2026,
  packages F2 and F3, section 8.10). The offset is a gain of the engine
  input, applied by the lead before every task, on its own ring: a plan
  slot would not survive a plan swap, and the trim belongs to the show.
  The records of one input apply in order; each input has its own slot
  in the lead for a record of a later block, so inputs do not hold each
  other (review of the same day); a frame more than 2 s ahead applies at
  once. The Phonon
  backend is built against Lambda's own draft of the schema
  (`docs/preamp-phonon-draft.md`), marked as a draft, behind a development
  option. The draft adds three things to the proposal's `gain-step` sketch:
  a `restore` flag, a boot number in `hello`, and `full` in `subscribe`
  (the simulated Phonon showed that each is needed). Not done, each with
  its reason: the Core Audio backend (input gain and phantom properties of
  a local interface: the calls belong in the `quanta-audio-io` repository
  and need a Mac to build and check), ALSA controls (JACK does not say
  which card is behind a port), AES70 and vendor protocols of AES67 stage
  boxes (no single standard), a test against real Phonon firmware (none
  exists), and an owner claim that the device enforces (open in the
  draft).
- Preamp safety (14 November 2026, review of packages F1 to F3). Phantom
  power follows only an operator's own phantom edit (a transaction of its
  own) and the re-push of a confirmed state after a reboot; every other
  difference is reported, never pushed, in both directions, as turning
  phantom off mid-show is unsafe too. The choices that cannot hurt
  equipment or ears: an unconfirmed phantom action lapses after 10 s; a
  reboot re-pushes phantom on only where this engine confirmed it on while
  the show agreed, and the show still says on (an engine that took over
  has no such state, so the operator applies it); phantom on waits for
  gain and pad, phantom off does not; the host sends a change that lowers
  the level first and holds a raising one until the device confirms it;
  a value counts as pushed only on the device's report, with a back-off
  from 1 s to 8 s. "Keep the device's 48 V" sets the show to the device's
  value with a phantom edit that switches nothing. Compensation is bounded
  at each layer: device reports against the offer, an offset to the
  device's gain span, an engine input gain to ±72 dB. A pair's controller
  identity comes from the protected group number, which both engines
  share and which is unique in one Tunnel system. Not closed: a route
  change reaches the compensation up to 250 ms plus one registry query
  late (Tunnel gives no route-change notice with a media time); a gain
  that a device reports as confirmed before it is in effect would defeat
  the order (the draft asks Phonon to report a gain once in effect).
- Preamp driver packages (16 November 2026, the preamp driver packages
  plan, phases P1 to P3; section 8.10, `docs/preamp-drivers.md`). A box
  family's driver is a separate process, not a library or a WASM module: a
  fault in it cannot stop the engine, it can link a vendor library whose
  licence keeps it out of Lambda, and it has its own release dates. It
  talks CBOR over its standard input and output, so there is no socket and
  no question of who may connect. The driver only translates; the host
  keeps ownership, the phantom rule, the order, range checks and retries.
  The crate `lambda-preamp-driver` owns the order of writes and the checks
  before a write, so an author who uses its `run` cannot get them wrong;
  the rules that it cannot check are in the guide. The Phonon draft stays in the host (plan
  decision 1): it needs the Tunnel product port and the media clock. The
  link from a driver's input to the engine inputs is in the show (decision
  3), so it moves with the show file and to the backup engine. A move to a
  spare box takes this host's owner entry with it (decision 5). A driver
  runs only after the operator turns it on, and only for the hash of every
  file of its package then, checked on a run copy at every start
  (decision 2).
  The choices that cannot hurt equipment or ears, where the plan left one
  open: a target with a bad offer leaves the report as well as taking no
  value; a driver that stops voids an operator's phantom action that waits
  (a `voided` report), so its new process never gets 48 V from a press
  made before; a raising value that waits in a driver while a lowering one
  must go first is replaced by the box's own value; a driver whose queue of
  1024 messages is full stops (it does not read its input), so a role
  change is never lost; the crate adds 250 ms to a box's longest mute; the
  stop wait, the silence, the Offline time and the back-off scale together
  in tests only. A package's folder name must equal its manifest's name.
  A move is seen as a change of a show preamp's target between two passes,
  so the engine that follows (which applies the other engine's edits) and
  an undo move the owner entry too. The name in a driver's hello is not
  checked against the package name: the package name is the identity, and
  a test runs one program as two packages. Names over 128 bytes are cut,
  not refused. The host report lists the manifest's settings (driver report
  key 8), so Setup offers a field for each before a value is stored. "Turn
  on" in Setup needs a second click, as other consequential Setup actions
  do, and the first click arms the driver by its name and state, not by
  its row.
  The review and its fix round (16 November 2026) added these choices. A
  set carries a rising number and each input of a state carries `done`,
  as an addition to protocol 1: before it, nothing tied a state to the
  set that it answered, and a box that still showed its old record during
  a mute could confirm a value that had not landed. A state without
  `done` confirms no numbered value, so a driver built before the numbers
  keeps its values "not confirmed" rather than confirming them by chance.
  A value that is over without effect is sent again at once, at most
  every 100 ms. A replacement's level change counts against the device and
  the open request. A phantom action is bound to its target at the commit,
  and the owner entries move as one mapping for each pass. The driver
  crate applies each message and makes the check and the write under one
  lock. Each start runs a run copy of the package, hashed and checked
  (at most 128 MiB), so what runs is what was hashed; this guards against
  an update under a running system, not against another program with the
  engine's rights. A worker lists, reads and hashes packages, so
  `DriverOn` and discovery do no disk I/O on the control thread; the host
  still saves the settings on the control thread when a hash arrives, as
  it does for every settings change. At most 64 boxes for a driver in
  total, across its processes, and a start forgets the boxes that the
  show does not name. Every started process is stopped and reaped, also
  when its start is abandoned. Not done, each with its reason: gain compensation behind a driver (a
  driver has no view of the sample clock, and the host cannot tell another
  controller's change from a box that came back with other values); a
  sandbox or signed packages (a driver has the engine's rights, as a VST
  plug-in does); inputs that move together (a box whose two inputs share
  one gain); a check that two drivers claim one box (only two driver
  preamps on one engine input are refused; a Phonon preamp and a driver
  preamp on one input are not); a driver for a real box (an Allen & Heath
  DT driver needs a sender for Dante ConMon vendor messages, and the notes
  on the DT come from disassembly and were never tried on a box); and any
  run on macOS (the code uses the standard library only, but nothing of
  it was built or run there).
- Monitoring (25 November 2026, the council review against Avantis and
  eMotion LV1): two cue buses, solo in place, a cue output delay, an
  external cue input and input priority (section 5, "Cue buses"). The
  review found that one shared cue made two operators fight over solo.
  Solo in place reverses the decision of 3 October: it is a switch that
  the operator arms, it shows a warning on every screen, and it never
  stores in scenes. Kept out: more than two cue buses, cue tap selection
  (PFL and AFL stay the taps), talkback routing presets, a separate
  alignment per cue bus, solo in place on a bus solo, and a cue bus that
  runs with a solo but no output (an engine computes a cue bus only while
  an output plays it, so its meter reads silence until then). Access: a
  Mix client still has no solo, also not on Cue B; a monitor engineer who
  solos needs full access.
- Presets (9 November 2026, plan P3 item 3f): presets live in the engine's

  data directory, not in the show, so every show on that engine has them,
  with export (`Get`) and import (`Save`) of one CBOR document. A recall
  copies values into the show, so a show is complete without them. Factory
  presets are compiled in, in `lambda-model` beside the types (not in
  `lambda-dsp`, which has no IDs or names of this kind). Applying a preset
  is not an engine request. Not yet: presets inside a show, sends in a
  strip preset, factory strip presets.
- Scenes (10 November 2026): one order of the scenes, by number; no named
  cue lists, no per-parameter fade times, no scene that recalls another
  engine. Undo takes back one recall, from memory, and is not an undo of
  edits. Go, Next and Previous are scene requests; MIDI and OSC messages
  for them come later, in the host.
- Protocol 1.0 is not released yet, so until the first release it changes
  in place (direct outputs, the host report, MIDI learn messages, the
  show requests New, SaveAs, Delete and Rename, the preset requests, and
  the groups, the monitor values and `ClearSolo` were added this way;
  capabilities key 6, the insert counts, and the `inserts` admission limit
  were removed this way). After
  the first release, the version rules in `spec/protocol.cddl` apply.
