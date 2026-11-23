# Lambda: architecture

This document is the design contract for the Lambda workspace. The product
decisions are in [the PC engine plan](../plans/2026-10-03-lambda-pc-engine-plan.html)
and [the product plan](../plans/2026-09-25-lambda-mixer-product-plan.html).
This document says how the code implements them. Keep it true: when the code
changes a rule here, change the rule in the same commit.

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
| `lambda-dsp` | nothing in the workspace | Kernels for the base strip operations and every FX kind. The FX catalogue: kinds and parameter descriptors. No threads, no I/O, no allocation after `prepare`. |
| `lambda-model` | `lambda-dsp` (catalogue only) | The versioned show model: stable IDs, channels, buses, inserts, FX instances, patch, cue bus, scenes, recall safes, MIDI and OSC maps, templates, AES67 streams, surface layers. Presets and the factory preset table. Validation, edits and migrations. No I/O. |
| `lambda-protocol` | `lambda-model` | Control messages, their CBOR encoding, capabilities, admission results, revisions. No transport. The CDDL schema is `spec/protocol.cddl`. |
| `lambda-engine` | `lambda-dsp`, `lambda-model`, `lambda-protocol` | The CPU engine: control side, plan compiler, cost model and admission, DSP worker pool (`exec`), plug-in racks (`rack`, the engine side only), scenes, show store and preset store, offline runner. Block in, block out. No OS audio, no sockets, no async runtime, no worker processes. |
| `lambda-client` | `lambda-model`, `lambda-protocol` | The remote engine link, with no audio: the TLS WebSocket + CBOR transport (`RemoteLink`), reconnect after link loss (`Connection`), pairing, DNS-SD browsing (`discover`, `Browser`), and token and pin storage behind `CredentialStore` (`FileStore` on the desktop). Its `wire` module is the wire format that the server shares. It must not depend on `lambda-host` or `lambda-engine`, and must build for `aarch64-linux-android` (section 2). |
| `lambda-host` | `lambda-engine`, `lambda-model`, `lambda-protocol`, `lambda-dsp`, `lambda-client` (`wire`, and a backup's link to its main), `lambda-preamp-driver`, `quanta-audio-io`, Tunnel, Superposition (Linux: `sp-rack-lane`, `sp-shared-memory`, `sp-shared-memory-os`, `sp-supervisor`, `sp-protocol`, `sp-wine`) | The `Host` (section 8): clock selection, engine sessions, audio backends, Tunnel device, MIDI, OSC, WebSocket server, pairing, the DNS-SD advertisement, data directory, the redundancy role, the plug-in supervisor (section 8.9), the preamp backends and the preamp driver supervisor (section 8.10). The async runtimes live here and in `lambda-client` only. |
| `lambda-preamp-driver` | nothing in the workspace | The preamp driver protocol (section 8.10): the messages and their CBOR, the framing, the manifest, the `Driver` trait and `run` for driver authors, and a test harness that plays the host. The schema is `spec/preamp-driver.cddl`; the guide is `docs/preamp-drivers.md`. |
| `lambda-ui` | `lambda-model`, `lambda-protocol`, `lambda-dsp` | The egui operator UI. Talks to an engine through an `EngineLink` only. |
| `apps/lambda` | `lambda-ui`, `lambda-client`, `lambda-host`, `lambda-model`, `lambda-protocol`, `tunnel-types`, `tunnel-device` | Desktop app (`lambda`): UI, host and server in one process, and remote engines through `lambda-client` (section 9). |
| `apps/lambda-engine` | `lambda-host`, `lambda-engine`, `lambda-model`, `lambda-protocol`, `quanta-audio-io`, `tunnel-types` | Headless engine (package `lambda-engine-bin`, binary `lambda-engine`) (section 9). |
| `apps/lambda-web` | `lambda-ui`, `lambda-model`, `lambda-protocol` | Web client (`wasm32-unknown-unknown`): `lambda-ui` on eframe's web runner, with a browser WebSocket `EngineLink`, pairing and a token in `localStorage`. The engine serves it on the control port (`serve --web`; `docs/remote-control.md`, "Web client"). |
| `tools/lambda-vectors` | `lambda-dsp` | Renders and checks the DSP reference vectors in `spec/vectors/`. |
| `tools/preamp-driver-example` | `lambda-preamp-driver`; its tests also `lambda-host`, `lambda-engine`, `lambda-model`, `lambda-protocol`, `lambda-client` | An example preamp driver with one simulated box in the shape of an Allen & Heath DT, and the tests that run it as a package under the host (section 8.10). |

External: `quanta-audio-io` (AUHAL on macOS, the JACK API on Linux),
Tunnel (`tunnel-host`, `tunnel-device`, `tunnel-types`) and, on Linux,
Superposition's plug-in crates (section 8.9). All are pinned git revisions
on SSH remotes. Superposition is pinned at `2e73582` on its `main`; the
flake's Superposition input, which builds the plug-in helpers, must be at
the same revision.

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
`Cargo.lock` revisions with your git and SSH agent.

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
   system call. The only waits are for the next block and at a layer barrier.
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
  stage of a compensation delay runs on every block. The op that holds a
  delay (a bus source, an output, a key, a rack's dry and wet delays, a
  cue delay) covers its first stage; each further stage costs one
  `Op::BusInput` per delay channel (`Op::Wide` past two). That op measures
  one delay line per channel with trim and polarity, so it bounds a stage,
  and the calibration format does not change. So a long fixed latency or
  a long compensation path is in admission and the load report.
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
  The calibration table keeps format 5. The source price holds while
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
    crossfade. When the listen ends, the solos and the idle source fade
    back over 5 ms (a ramp that carries over a recompile); so a listen
    that ends because its instance or strip goes fades out and back, and
    does not cut.
  - **Installed revision.** The control side commits an edit when it
    accepts it, but a held plan reaches the audio 5 to 10 ms later (more
    with long new delays). `EngineControl::installed_revision` gives the
    newest revision that the audio side runs: the revision before the
    oldest plan that the lead has not installed, or the show revision if
    the lead runs the newest plan (a parameter record reaches the audio
    at the next block). The control side maps plan IDs to the revisions
    that they commit and reads the lead's installed plan ID (an atomic in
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
  if an output of the group plays the cue bus, those of every strip (any
  strip can be soloed). The cue bus has one alignment, so every group
  with a cue output plays at the largest latency of those groups. A show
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
- A channel **direct output** (`OutputSource::Direct`) sends one channel to
  outputs at the channel's width. It is never panned. Its tap
  (`DirectTap`) is one of:
  - `PreInsert`: after trim, polarity and alignment, before the inserts;
  - `PreFader`: after the inserts, before mute and fader;
  - `PostFader`: after mute and fader, before pan.

  A pre-insert tap has no insert latency; the other taps have the channel's
  insert latency. The output task delays each direct output to the latency
  of its alignment group, as it does for a bus output, from the latency of
  the tap that it uses: a pre-insert direct output is not padded for the
  inserts. The tap is in the patch, so a change of it is an edit and a new
  plan. Only a strip with a patched
  pre-insert output, or with a send to a bus that takes its pre-fader
  sources before the inserts, keeps an extra tap buffer. Removing a channel
  removes its direct outputs.
- Each bus sets its **pre-fader point** (`Bus::pre_point`,
  `Edit::SetPreFaderPoint`): its pre-fader sources come from after the
  inserts (the default) or from the sending strip's pre-insert tap. The
  edit makes a new plan: it changes tap buffers and compensation. A bus
  aligns each source at the tap that its send uses now: a pre-fader send
  to a bus with the pre-insert point has the sending strip's input
  latency, with no insert latency, so a monitor mix of such sends is not
  padded for inserts that it does not hear. The arrival latency of the bus
  is that of its latest source at its tap. Each source keeps the delay of
  both of its taps (a tap later than the arrival gets none) and crossfades
  between them. The tap of a send is a parameter (in scenes): where the
  bus takes its pre-fader sources before the inserts and the sending
  strip's inserts have latency, also latency that alignment leaves out
  (`Plan::tap_moves_alignment`), the control thread sends the new tap to a
  new plan, not to the old one, and the strip fade covers the change of
  tap (the send moves in time, also when its delay keeps its stage
  count); if that plan cannot build, the old plan takes the tap. Any
  other tap change keeps the time of the send and needs no new plan. Each stereo
  bus has **follow
  pan** (`BusParam::FollowPan`, a parameter in the Sends scene group): off,
  its post-fader sources arrive from before the sending strip's pan, with
  only the send's pan. `spec/dsp/base.md` ("Engine signal widths") has the
  rules. The PC engine runs all three taps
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
- The **cue bus monitor** (`CueBus` keys 2 to 6, `ParamRef::Cue`): the
  PFL trim acts on each PFL source as it enters the cue bus; then mono,
  the cue level and dim act on the bus, in that order. Each is a ramped
  primitive (`GainStage`, `StereoImage`) that does nothing while settled
  at its default, so a show at the defaults renders as before, bit for
  bit. The cue task keeps one block of PFL trim gains (no allocation).
  Admission prices the monitor as one `Op::StereoImage` and one
  `Op::Strip(Stereo)` in the cue task; a PFL source with its trim stays
  within its `Op::Source` (the cue path has no send gain, pan or on/off
  ramp). The solo mode is the engine's rule: in exclusive mode a set that
  turns a solo on also turns every other solo off in the same commit
  (`Show::solo_rule`), for every sender. `Request::ClearSolo` turns every
  solo off in one commit; an engine that follows in a protected group
  refuses it, as it refuses parameter sets.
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
    group folds into a fader: the dim acts while Dim is on or talkback is
    on with its option.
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
  channel batches (`BATCH_CHANNELS`, 8 channels per task). Then there is one
  layer per bus depth: buses fed only by channels, then buses fed by those
  buses. A strip with a side-chain key moves to a later layer than its key
  strip ("Side-chain keys" below). The last layer holds parallel tasks: the cue bus task (only if an
  output plays the cue bus) and the output tasks (`OUTPUT_BATCH`, up to 8
  bus or direct output patch entries per task). After the pool run, the
  lead builds the output block in output patch order (`Plan::output`).
- Workers claim tasks in a layer with one atomic counter. A barrier ends each
  layer: a worker spins at a wait, then also yields its core
  (`SPINS_BEFORE_YIELD`), so a pool with more workers than free cores does
  not stall for a whole time slice. Between blocks, workers sleep until the
  lead wakes them.
- After each layer, the thread that completes it runs
  `Program::layer_done` once: the last worker at the layer's barrier (after
  it opens the barrier), or the lead after the last layer, before it builds
  the output block. The hook must not block. Plug-in racks use it to wake
  their workers (section 5.1).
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
  Gate, Expander, DualExpander, CharacterCompressor) may read its detector
  key from a strip at one of that strip's taps, pre-insert, pre-fader or
  post-fader (`DirectTap`), in the same block. Without a key it reads its
  own input, as before (`spec/dsp/dynamics.md`, "External key").
  - **Scheduling.** The compiler gives each strip a level: a channel is at
    level 0, a bus at level 1 or more and one more than each strip that
    sends to it, and a strip with a keyed instance one more than each key
    strip. Layer L holds the channels of level L (runs of channels in show
    order, in batches of `BATCH_CHANNELS`) and the buses of level L; an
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
    open. The engine takes the listen of the first client in client order
    that asks. The cue bus then plays that key in place of the solos and
    its idle source (a mono key on both sides), with no compensation
    delay, then mono, the cue level and dim. A new subscription without
    it, or the client's disconnect, ends it. It never changes another
    output. The lead latches the request before each block (as the
    analyser taps); the instance's strip task writes the filtered key into
    the plan's listen buffer, and the cue task reads it in the last layer.
    Off, it costs one relaxed load per keyed-kind insert and one in the cue
    task. It is not in admission: one instance at a time listens. An
    instance that the plan does not run, or a plan with no cue task,
    leaves the cue bus as it was. Listen starts at once; when it ends, the
    solos and the idle source fade back over 5 ms ("Recompile", "Key
    listen").
- Shared buffers and FX state are borrowed through `AtomicRefCell`. The
  layer schedule guarantees that a borrow never conflicts; a conflict is a
  bug and panics in tests.
- Admission: for each layer with total cost T, largest task M and w
  workers, the bound is T/w + (1 − 1/w)·M plus one barrier (the
  list-scheduling bound, so it is safe). The sum of the bounds must be at
  most the configured budget of a block period (70% by default,
  `BudgetPercent::DEFAULT`). Admission uses the
  fewest workers that fit. Costs come from a calibration of this machine at
  the clock's rate, block size and pool size; the host measures a table at
  the first clock start with that format and stores it (section 8.3). A live
  clock uses the built-in estimate only with `Calibration::Never`, which is
  for tests. Clockless sessions use a zero-cost model and enforce structural
  caps only. When the clock opens, admission checks the measured budget; a
  stored show that does not fit plays silence and the host reports its
  reasons.

### 5.1 Plug-in racks

The plan is the [Lambda PC product plan](../plans/2026-11-05-lambda-pc-product-plan.html),
sections 04 and 05. VST3 plug-ins run in Superposition's worker processes,
outside the engine. `lambda_engine::rack` is the engine side; it has no OS
code.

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
  the last block (`RackLane::read`), then publishes this block's input
  (`RackLane::publish`) with the bypass of each plug-in. It touches only
  memory. After the strip's layer, the thread that completes the layer
  wakes the rack's workers once (`RackLane::wake`). The worker window runs
  from that wake to the read in the same layer of the next block.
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
  sliders, scenes and every client see it; the state saved when a window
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
  surround bus), the gain reduction of each insert and the cue meter (in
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
- **Analyser** (`Subscribe::spectrum`): at most `SPECTRUM_TAPS` (4)
  different taps at a time, a strip at a meter tap or the cue bus. Slots go
  to taps in client order; a tap past the limit gets `Spectrum::refused`
  (`TapLimit`: needed, available) until a slot frees. Clients that ask for
  the same tap share its slot.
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
  to their defaults and every reference to them goes. The patch does not
  move: the show must validate at the new width.
- Layers (`Layers`, key 16) are the operator's pages of strips for
  surfaces, as on a console: each layer is a row of columns that hold a
  strip, a DCA group, a mute group or nothing (`LayerItem`; its channel
  and bus codes are those of `StripRef`, so a layer of strips encodes as
  before), and the layer size (8, 12 or 16) says how many a surface shows.
  No engine runs them; every engine keeps them with the show, so every UI
  on that engine sees the same layers. A removed strip or group leaves its
  columns empty. Layer edits need no new DSP plan.
- Soft keys (`Show::soft_keys`, key 20, at most 24, absent while empty)
  are the operator's own keys for a show: a stable ID (`SoftKeyId`), a
  label, an optional colour and one `SoftKeyAction`: a MIDI map action as
  one trigger (toggle, set to, recall, scene step; not `SetParam`), clear
  solo, all channels to source A or B, or the surface actions Mix and Spill.
  As for layers, no engine runs them; every engine keeps them with the
  show, and a UI turns a press into a request or a change of its own state.
  `PutSoftKey`, `RemoveSoftKey` and `MoveSoftKey` need no new DSP plan. A
  removed object removes the keys that name it, as it removes MIDI
  bindings.
- DCA groups (key 17, at most 24) and mute groups (key 18, at most 16)
  have stable IDs (`DcaId`, `MuteGroupId`; `GroupRef` names either). A
  group's members are strips, each at most once; a strip may be in several
  groups. Membership is structure: edits change it (`SetMember`), scenes
  never do. The DCA fader and mute and the mute group switch are
  parameters in the Groups scene group (`ParamGroup::Groups`). They belong
  to no strip, so only a scope rule for every strip holds them, in a
  scene's scope and in the recall safes. A removed strip leaves every
  group; a removed group takes its scene values, its MIDI bindings and its
  layer columns with it. `Show::muted_by` lists the groups that mute a
  strip, for clients.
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
  every scene that is not locked when the list is empty. A named scene
  that is locked refuses the whole edit (`SceneLocked`); with the empty
  list a locked scene is skipped, and a client counts the skipped scenes
  from its own show. In each scene the values replace the instance's old
  values; a scene that did not hold them gets them at their place in
  capture order, so each parameter stays at most once and in order. The
  edit does not change a scope: a scene whose scope does not hold the
  instance keeps the values and does not recall them. It needs no new
  plan.
- Scenes (show key 11) store values, never structure. A scene has notes
  (key 6) and a lock (key 7), each left out of the document at its
  default. A locked scene keeps its scope and its stored values and cannot
  be removed (`ModelError::SceneLocked`); its name, number, ramp, notes and
  lock still change, and it recalls as usual.
- Scene pointers (`ScenePointers`, show key 19) name the last recalled
  scene and the next scene. Scenes are in the order of their numbers.
  `Recall` and `Go` (a recall of the next scene) make the scene the last
  scene and the scene after it the next scene; past the last scene there
  is none. Next, Previous and SetNext move only the next scene. The engine
  commits each pointer change as one `Edit::SetScenePointers` with no new
  plan, so every client sees it and autosave keeps it. As every
  `Change::Edits`, it makes a transaction with an older base stale. A
  removed scene leaves no pointer to it.
- Undo of a recall: the engine keeps one undo record in memory: the show's
  value of each parameter that the last recall set, as it was just before
  it (a running ramp counts as its target), the pointers before it and the
  scene's ramp time. `SceneRequest::Undo` recalls those values over that
  ramp time (the recall safes apply, as to every recall), puts the
  pointers back and drops the record. Values that the operator changed
  after the recall go back too. A new recall replaces the record. A show
  load, a new show, an engine restart and an edit that removes an object
  that the record names (the object of a stored value, or a scene of its
  pointers) drop it. The pointers' `undo` flag tells clients that a record
  exists: the engine clears it in a show that it loads or starts with, and
  in the same commit as an edit that drops the record. MIDI and OSC
  recalls are scene requests to the engine, so they set the pointers and
  the record too. An engine that follows in a protected group gets the
  pointers with the main's edits, but no record.
- The show document and every protocol message are CBOR (`minicbor`, integer
  map keys, deterministic encoding). `spec/protocol.cddl` is the schema.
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
  `ModelError::ShowStateSize`); a show document at most 128 MiB
  (`MAX_SHOW_BYTES`: the states plus a wire form that fits one message),
  for a file, an upload and a download, so a show that validates always
  fits its file. Every free text (the show's name, strip, scene, template,
  group and stream names, scene notes, soft key labels, the local clock
  device, a plug-in's name, vendor and version) is at most 4 KiB
  (`MAX_TEXT_BYTES`, `ModelError::TextSize`). Partial uploads of all
  clients hold at most 160 MiB together by their declared totals
  (`UPLOAD_BYTES`, `Failure::UploadBusy`), one show and one state upload
  per client, and an upload with no chunk for 30 s expires
  (`UPLOAD_EXPIRY`, `Failure::UploadExpired`). Why these figures: large
  plug-ins (samplers, convolution, multi-instrument hosts) save states of a
  few MiB, and a live show holds a few of them; the bounds keep the
  engine's memory for states under about 470 MiB at worst (the show's
  120, a show on its way 120, the recent 64 and the partial uploads 160),
  plus the copy that a load or an autosave encodes. The
  autosave encodes the document on its storage thread, not on the control
  thread; it holds one waiting document at most (a newer one replaces it),
  and still writes the whole document, states included, at most once a
  second while the show changes.
- **The message guard** (section 8.2): every change that commits passes
  one check, and the commit takes its proof (`Fits`), so no path commits
  around it: transactions, show loads, new shows, Save As, renames, scene
  recalls and their undo, plug-in saves and the changes of a followed
  engine. A structural change (`Change::Edits`, `Change::Show`) measures
  the show after it at its *wide length* (`cbor::wide_len`): every float
  in single precision and every key that a default leaves out present.
  The engine keeps that bound. A parameter set changes only values, so it
  cannot make the show encode longer than the bound, and it needs no
  whole-show encode; a set that adds a parameter key (an FX parameter
  that the instance does not hold, or a plug-in value) adds 16 bytes for
  each key to the bound (`NEW_VALUE_BYTES`) and is refused when the bound
  would pass one message. So the snapshot always fits once a change
  commits. A show from before this rule may start above the bound; a set
  that adds no key still commits there.
- The show format version is 1. A show section that holds only defaults is
  left out of the document (the AES67 section, key 15, the layers,
  key 16, the DCA and mute groups, keys 17 and 18, the scene pointers,
  key 19, the soft keys, key 20, the generator and talkback, keys 21 and
  22, the preamps, key 43, a scene's preamp values, scene key 8, and the
  cue bus monitor keys 2 to 6), so a document written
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
| `lambda-editors`, `lambda-editors-read` | normal | Linux: the relay of the streamed editor (section 8.9): reads the window streamer's socket, keeps the windows' pixels, makes each client's pictures, sends input. |
| `lambda-vm-screen`, `lambda-vm-screen-read` | normal | Linux, with a VM: the relay of the VM screen (section 8.9): reads QEMU's VNC socket while a client watches, keeps the screen's pixels, makes each client's pictures, sends input. |
| `lambda-midi`, `lambda-osc` | normal | The MIDI and OSC workers: input, and feedback to MIDI outputs and OSC subscribers (section 8.5). Each is a hub client. |
| `lambda-websocket` | normal | The server's single-thread Tokio runtime (section 8.7). |
| `lambda-driver-<name>-read`, `-write`, `-errors` | normal | One set for each preamp driver process (section 8.10): reads its output into its mailbox, writes its queue to its input, logs its error output. A `-start` thread makes the run copy of the package, hashes it and starts its program; an `-abandon` thread waits for a start that the host left and stops the process that it gives; a `-stop` thread waits for a stopped driver, kills it and reaps it. |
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
  the control thread does not block.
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
  rate, with the last live block size and I/O channels (or 64 frames and 128
  channels each way); an AES67 show uses the AES67 format. Clients can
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
- Dependency: Lambda pins Tunnel `473102d` on its `main`: the
  protected-flow API, and the host cycle size changed at T of its commit
  (before, a cycle change switched every receiver).

**AES67 (Linux).** AES67 is off until the host settings contain the AES67
interface (`--aes67-interface IPv4[/PREFIX]`). The first session with the
AES67 clock starts the AES67 I/O (`aes67::Aes67Io`); a session with another
clock stops it. The [AES67 plan](../plans/2026-11-05-lambda-aes67-plan.html)
gives the design. On other platforms the AES67 clock fails with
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
`SetParam` sets a number across a range (data 0 to 127, linear; on an FX
toggle or choice it rounds to the nearest whole number, so a knob steps
through the choices), `ToggleMute` and `Toggle` flip a switch, `SetTo`
sets one value (a switch state, a source side, a tap, a solo state or a
whole number), `RecallScene` recalls a scene, `Scene` steps through
the scenes (`SceneStep`: Go, Next, Previous or Undo, sent as the
`SceneRequest` of the same name), and `ClearSolo` sends
`Request::ClearSolo`. The targets include the DCA fader and mute, the mute
group switch and the cue monitor values. A note on, a control change at 64
or above and any program change trigger a toggle, a fixed value, a recall,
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
  value scaled back to 0 to 127 (`MidiAction::data`, the inverse of the
  input scaling); a toggle or a fixed value sends 127 (a note on with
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
  each mute that turns on) in one delta at the start, with its ramp, and
  the other switches in a delta when the ramp ends; the steps of the ramp
  go to the DSP only. So feedback sends the target value at once, and a
  motor fader moves to it at its own speed while the audio ramps.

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

The [Lambda PC product plan](../plans/2026-11-05-lambda-pc-product-plan.html)
(section 08, decisions D6, D9 and D11, amended 5 November 2026) gives the
product rules. Tunnel's protected flows carry the audio (Tunnel spec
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
`peer-client/`. On each new link it says hello. It subscribes with a
snapshot (no meters, no telemetry) only while the other engine's host
report says that it is in control, and it stops applying changes when a
report says otherwise. So two engines never follow each other. It applies
the snapshot and each delta to its own engine with `EngineControl::follow`,
with admission as for a client's edit. The snapshot and the deltas name
plug-in states by reference (section 6). Before it applies a change, the
follower fetches each state that the change names and its engine does not
have (`EngineControl::missing_states`), by hash in 64 KiB chunks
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

**Ready.** An engine that follows is ready when all of these are true. The
host report gives each one that is false (`not-ready`):

1. The link is open and the show is that of the engine in control: a
   snapshot, every plug-in state that it names (checked by hash), then
   contiguous deltas, each applied after the states that it names. A
   change that waits for a state does not count (`NotReady::States`): the
   follower's status names only the revision up to which it applied every
   change, so the engine in control releases control only after the
   follower has the states of every edit.
2. The same inventory: the capabilities of the engine in control give the
   same FX kinds that run (not placeholders). Plugin FX adds the plug-in
   inventory to `same_inventory`. The plug-in states are in the follower's
   store (1), so a takeover loses none.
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

**Edits.** While the engine follows, the control loop answers each
transaction, parameter set, scene request, show load, new show, save as and
library rename (a rename renames the running show when it has the ID) with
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
commands and checks its racks every 2 ms. Bank creation and bank reset run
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
for a quiet bank. When it is quiet, the supervisor stops the first
segment's worker, resets the other bank, starts a new worker there with the
plug-ins' last states and values, links it to the next segment, counts it
for `fresh_worker`, and hands the bank to the lane. When the lane has
switched, the supervisor resets the old bank. A later segment whose link
failed (`chain_link_failures`) is replaced the same way, and the segment
before it is pointed at the new bank. A rack gets at most 5 replacements in
60 s; after that it stays in its fallback until it is opened again, and no
pass serves it: its lane answers each slot switch `Unavailable`. A
failure of a one-plug-in segment counts against that plug-in in the
quarantine (a crash if the process exited, else a hang).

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
once. The engine publishes no block meanwhile, so each
command waits for the worker's idle poll (8 ms at most) and a stalled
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
the unit). It spends at most 1 ms per pass on these reads
(`METADATA_BUDGET`), so a plug-in with thousands of parameters takes a
fraction of a second and never holds the thread. When every parameter was
read, `RackHost::params` gives the live list instead of the scan's. After a
value changes (a write, a state, or a change that the plug-in reports), the
supervisor reads that parameter again: a written value at the next pass, a
change that the plug-in reports within 50 ms. With the meter frame (33 ms),
a display text lags its value by up to about 100 ms.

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
the set back (`set_value`); the supervisor drops that one write, because
the plug-in has the value already (the echo filter). A value that Lambda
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

On macOS the window is the worker's own window on the engine's screen, so
the host shows editors there (`EditorMode::Screen`). On Linux the window
opens on the private Xvfb display, and the host streams it to the clients
(`EditorMode::Stream`).

**Streamed editors** (Linux, `plugins::stream` and `plugins::picture`).

- *Processes.* `PluginHost::start` starts `sp-window-streamer` (beside the
  worker in the helper directory) on the private display: `--listen` a
  socket in the temporary directory, `--max-fps 60`, the display's
  `XAUTHORITY`. It is ready when it prints `listening`; closing its stdin
  stops it (a kill after 1 s covers a hung one). The relay connects as its
  one controller. With no streamer binary, or a streamer or display that
  does not start, there is no stream: the capability is absent, a note
  says why, and audio is not affected. A streamer that goes later makes
  every picture request answer `Failed(Unsupported)` and a note; the
  capability stays until the next start (it is not restarted).
- *Threads.* The relay thread (`lambda-editors`) owns the socket's write
  side, the windows' pixels (Superposition's `WindowStreamClient` decodes
  the zstd tiles) and each client's picture state; a reader thread
  (`lambda-editors-read`) reads the socket. The control loop gives the
  relay the clients' `Picture`, `StopPicture` and `Input` requests and the
  `OpenEditor` requests (for the holder), and sends the answers that the
  relay made at each pass; it never waits for the relay. No real-time
  thread touches any of it.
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
  target, the web client included, decodes it). Bounds: one picture per
  client every 33 ms at most; at most 768 KiB of pixel data per picture
  (the rest is owed to the next one); one picture request per client in
  flight, so a slow client gets the latest pixels once, never a queue, and
  the hub's backlog of 128 messages never fills with pictures. A window
  shows once its first pixels came. ZamComp (800 × 107): about 40 KB for
  the whole window, 5.4 to 7.4 KB for one turned knob (two tile rectangles).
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
Plug-ins).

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

**Windows plug-in VM** (`plugins::vm`, `plans/2026-11-06-windows-plugin-vm.html`).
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
  (`plugins::picture`: changed tiles, at most 30 pictures a second for each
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
tarball holds the binary with the system loader and no Nix library paths,
a unit file and a README; it needs the glibc version that the README names.
`checks.x86_64-linux.appliance` is a NixOS VM test of the service.

## 10. Recorded plan choices and deferred work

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
  renderer) also removes their scene values, MIDI bindings and soft keys
  in the same transaction (`Show::apply`); the channel keeps the values.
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
  character compressor) are linked through the fold key; the limiter,
  de-esser, multiband, dynamic EQ and transient shaper run their groups
  unlinked. A metered tap on a surround bus measures the fold, with no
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
  `spec/dsp/delay.md`. Tap tempo and incoming MIDI clock are not implemented.
- An FX kind that the engine does not run is a placeholder (section 5):
  the show keeps it with all its settings and admission does not reject
  it. A new nested wire-enum value, including a new FX kind, requires a
  protocol major version. `FxKind::Plugin` (12) and the kinds 13 to 27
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
  3 October), a second cue bus, talkback, listen points.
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
  plan had editors as later, not in v1. On macOS an editor is the worker's
  own window on the engine's screen; a UI on another machine says so.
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
- Plug-ins (section 5.1): templates hold catalogue kinds only, not
  plug-ins. Plug-in states are by reference on the wire (13 November 2026,
  section 6): a state is at most 16 MiB, the snapshot stays one message of
  at most 1 MiB, and the engine refuses a change after which it would not
  (`Limit::Message`, section 8.2). The other choice, a chunked snapshot,
  sends every state to every client at each connect. Not done: the
  running show's file is written whole at each autosave (a store of states
  by hash beside it would write each state once); a preset list reads each
  preset file whole. A show list reads only the start of each file
  (14 November 2026). On Linux the host runs racks through the plug-in
  supervisor (section 8.9) and gives them to each session.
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
