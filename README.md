# Lambda

Lambda is a live audio mixer. It has two engines with one show model and one
control protocol:

- the **PC engine**, which runs on the CPU of a macOS or Linux machine, and
- the **Qubit role**, which runs on Qubit FPGA hardware.

This repository contains the PC engine, its host, the operator UI, the
desktop app and the headless engine. The same UI controls any Lambda engine
through the control protocol. The repository was spelled `lamda` until
3 October 2026; its remote keeps that name until it is renamed.

## Plans

- [Mixer product plan](plans/2026-09-25-lambda-mixer-product-plan.html)
 : accepted requirements,
  replaced proposals and ownership.
- [PC engine plan](plans/2026-10-03-lambda-pc-engine-plan.html)
 : the PC engine and the
  Lambda-wide decisions of 3 October 2026 (channel base, buses, scenes, cue
  bus, control transport, Tunnel endpoints), with phases and checks.
- [Quanta product split](../plans/2026-10-02-quanta-product-split.html)
 : Lambda owns all mixing
  and effects, including later effects racks and bus placement across
  several Qubits.
- [Qubit role contract](../qubit/plans/roles/2026-09-25-lambda-mixer.html)
 : what the Qubit engine
  does and its lifecycle.

## Documents

- [Architecture](docs/architecture.md): the design contract of this
  workspace. Read it before you change code.
- [Remote control](docs/remote-control.md): the TLS WebSocket server,
  pairing, certificate pins and DNS-SD.
- [OSC](docs/osc.md): OSC addresses and limits.
- [Protocol schema](spec/protocol.cddl), [DSP specs](spec/dsp/README.md) and
  [DSP reference vectors](spec/vectors/README.md).

## Workspace

| Path | Contents |
| --- | --- |
| `crates/lambda-dsp` | DSP kernels and the FX catalogue |
| `crates/lambda-model` | The show model: validation, edits, scenes, migrations |
| `crates/lambda-protocol` | Control messages and their CBOR encoding |
| `crates/lambda-engine` | The CPU engine: compiler, admission, DSP worker pool, control, show store, offline runner |
| `crates/lambda-host` | The host: clocks, audio, Tunnel, MIDI, OSC, WebSocket server, pairing, data directory |
| `crates/lambda-ui` | The egui operator UI |
| `apps/lambda` | The desktop app: UI and engine in one process |
| `apps/lambda-engine` | The headless engine (`lambda-engine`) |
| `tools/lambda-vectors` | Generates and checks `spec/vectors/` |

Dependencies outside this repository:

- `quanta-audio-io` and Tunnel (`tunnel-host`, `tunnel-device`,
  `tunnel-types`), each pinned to a git revision on an SSH remote. Cargo
  fetches them with the system `git` and your SSH agent
  (`.cargo/config.toml`).

## Build and test

Build only inside the Nix dev shell. It pins Rust 1.95 and provides JACK,
`jackd`, `pw-jack`, ALSA, pkg-config and the GUI libraries.

```sh
nix develop -c cargo build --workspace
nix develop -c cargo test --workspace
nix develop -c cargo clippy --workspace --all-targets
nix develop -c cargo fmt --all --check
```

Some tests are `#[ignore]` because they need more than the build:

| Test | Needs |
| --- | --- |
| `lambda-host` `host_jack`, `e2e_remote_jack` | `jackd` from the dev shell. Each test starts a private server with the dummy driver. |
| `lambda-host` `midi_osc_control` (ALSA test) | Access to `/dev/snd/seq`. Without it, the test prints a skip message. |
| `lambda-host` `server_control` (DNS-SD test) | A network interface with multicast. |

Run them with:

```sh
nix develop -c cargo test -p lambda-host -- --include-ignored
```

The JACK tests never connect to your own JACK or PipeWire server. jack2 has
only 8 server registry slots. The tests stop their servers with SIGTERM; if
you stop a test by force, check for `jackd` processes that remain and stop
them with SIGTERM.

## Run

The desktop app, with its local engine:

```sh
nix develop -c cargo run -p lambda
nix develop -c cargo run -p lambda -- --remote HOST[:PORT]
```

### Audio on Linux

On Linux, Lambda's audio device is a JACK server. Most desktops run
PipeWire, not `jackd`. Start Lambda under `pw-jack` to use PipeWire's JACK
library:

```sh
nix develop -c pw-jack cargo run -p lambda
```

Without a JACK server, the engine starts and reports "no JACK server is
running". If the server stops later, the engine waits and reconnects when
the server returns.

The server owns the rate and the block size. Lambda runs at the server's
rate if it is 48 or 96 kHz, and at its block size from 1 to 1024 frames. A
show that is not empty must have the server's rate. Lambda connects its
inputs and outputs to the server's physical ports in order. A device with
no physical ports, such as PipeWire's "Dummy Output", gives no channels.

PipeWire often runs a block of 1024 frames (21 ms at 48 kHz). For lower
latency, set a smaller block for the whole desktop, and reset it after:

```sh
pw-metadata -n settings 0 clock.force-quantum 128
pw-metadata -n settings 0 clock.force-quantum 0
```

### Headless engine

The headless engine:

```sh
nix develop -c cargo run -p lambda-engine-bin -- serve
nix develop -c cargo run -p lambda-engine-bin -- calibrate
nix develop -c cargo run -p lambda-engine-bin -- devices
nix develop -c cargo run -p lambda-engine-bin -- midi
nix develop -c cargo run -p lambda-engine-bin -- render --show S --input in.wav --output out.wav
```

- `serve` runs until Ctrl-C or SIGTERM. Options: `--data-dir D`, `--port P`
  (default 5190), `--name N`, `--midi-input NAME` (repeat for each input)
  and `--tunnel-interface IPv4[/PREFIX]` (once for Tunnel path A, again for
  path B), `--workers N` and `--budget PERCENT` (1 to 100, default 70). The
  host saves these options in the data directory settings. The desktop
  accepts the same MIDI, Tunnel, worker and budget options (but not `--name`).
- `calibrate` measures and stores a new cost table for the show's clock.
  The engine also measures one by itself at the first start with a new
  rate, block size or pool size.
- `devices` lists audio devices. On Linux, a device is a JACK server.
  `midi` lists MIDI input names for `--midi-input`.
- `render` runs a show file through the offline engine and writes a 32-bit
  float WAV at the show's rate.

On first start, the engine makes an empty show on the default output
device. Use the desktop UI, or a remote UI, to build the show. To use the
Tunnel clock, set the Tunnel interfaces, select Tunnel as the show's clock
source, and adopt the engine into a Tunnel system.

## Pairing

A remote UI pairs once with each engine. Connect without a code: the engine
then shows a six-digit code in the desktop window, or in the terminal that
runs `lambda-engine serve` (only an interactive terminal; logs never contain
codes). Non-terminal `serve` refuses new pairing; saved tokens still work.
Enter the code on the remote UI and connect again. The client then
keeps a token and pins the engine's certificate. Five wrong codes lock
pairing until the engine operator resets it (desktop) or restarts the
engine (headless). Pair on a trusted network. See
[remote-control.md](docs/remote-control.md).

## Data directory

Both apps use the platform data directory for Quanta Systems / Lambda
(`~/.local/share/lambda` on Linux,
`~/Library/Application Support/uk.co.Quanta-Systems.Lambda` on macOS).
`LAMBDA_DATA_DIR` or `--data-dir` overrides it. It holds the settings, the
running show and the show library, calibration tables, the TLS identity,
paired client tokens, the desktop's remote engine credentials and the Tunnel
state. Back it up with care: it contains credentials. Two engines on one
machine need separate data directories and separate ports.
[Architecture section 8.6](docs/architecture.md#86-data-directory) lists the
layout.

## Status

Verified by tests on Linux (x86_64):

- Offline renders of a reference show are bit-identical with 1, 2 and 8
  workers. The DSP side does not allocate.
- Local audio through a private JACK server (dummy driver): audio passes at
  the declared latency, the engine restarts when the server returns or the
  show rate changes, and cost tables are stored and reused.
- A remote client over TLS pairs, edits a show, mixes live JACK audio and
  subscribes again after an engine restart. It receives the host report
  (clock, DSP faults, unadmitted shows, MIDI and OSC inputs) and the MIDI
  messages for MIDI learn.
- Channel direct outputs at the pre-insert, pre-fader and post-fader taps
  play their signal at the declared latency, never panned. The Patch
  screen patches them ("Direct outputs").
- An FX kind that the engine does not run stays in the show as a
  placeholder: it keeps its settings and passes audio through unchanged.
  The UI shows it as "Not running". The PC engine runs every FX kind.
- MIDI from an ALSA virtual port, including reconnect, and OSC over UDP.
- All 128 Tunnel inputs and outputs in a simulated system at 96 kHz, at
  the declared latency, with receive counters in telemetry.
- The UI draws every screen and overlay without a window.

Checked by hand on Linux on 11 October 2026, with a private PipeWire 1.6.9
daemon and virtual devices (no audio hardware):

- Through `pw-jack`, the headless engine connects to the physical ports and
  passes a 1 kHz sine from input 1 to output 1 at unity gain (−12.04 dBFS in
  and out), at 48 kHz with 256- and 64-frame blocks. A 2.5-second recording
  at 64 frames has no dropouts.
- The desktop app opens on Wayland, runs its local engine at 3 % of the DSP
  budget with no misses or underruns, and meters the signal.
- With `jackd`, the engine survives a server stop during first-start
  calibration and while audio runs, and reconnects when the server returns.
  Before the `quanta-audio-io` fix of 11 October, a stop during calibration
  crashed the engine.
- Ctrl-C stops the headless engine with exit code 0.

macOS: from Linux, `cargo check --target aarch64-apple-darwin` passes for
`lambda-dsp`, `lambda-model`, `lambda-protocol`, `lambda-engine`, `lambda-ui`
and `quanta-audio-io` (Rust only; the AUHAL C shim is skipped).
`lambda-host` and the apps do not type-check this way, because `ring` (used
by rustls) needs an Apple C toolchain. Nothing has run on a Mac yet.

Not done:

- The plan's hardware checks: a real interface at 96 kHz on a Mac and on
  Linux, measured round-trip latency, an 8-hour soak, published admitted
  load per machine.
- Tunnel on a real network (128 inputs and outputs from another host), and
  Tunnel on macOS.
- A Reset pairing control outside the pairing prompt.
- Distribution: a signed macOS app and a Linux tarball with a systemd unit.

## Qubit

With a Qubit engine, the UI runs on a separate device. The Qubit 2 target is
Z7020 at 96 kHz with 128×128 network audio over Tunnel and no local audio
I/O; AES67 devices connect through the Qubit IO role. Hardware figures are
planning estimates. Hardware capacity and sizing stay in Qubit: the
[Qubit execution and sizing plan](../qubit/plans/2026-09-24-qubit-2-mixer-plan.html)
 is the source, and
`python3 plans/calculations/render_qubit_mixer_plan.py` in `../qubit`
regenerates it. Do not keep another capacity table in Lambda. The PC engine
has no fixed capacity: it admits each show against the active device, its
measured DSP cost and structural limits.
