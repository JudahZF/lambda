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
- [AES67 plan](plans/2026-11-05-lambda-aes67-plan.html): AES67 as a third
  audio path and clock source of the PC engine, with PTP follow and master
  modes and SAP discovery. Status: the show model and the protocol (phase
  A3), the host's AES67 I/O on Linux (phase A4) and the UI (A5: receives,
  sends and the receive delay on the Patch screen, the AES67 clock and PTP
  state on Setup) are done. The AES67 interface and the PTP master settings
  are on Setup → Audio → Network audio and on the command line. The checks with
  real devices (A6) are not done.
- [Faults and console features plan](plans/2026-11-13-lambda-faults-and-console-features-plan.html)
 : the known plug-in and
  click faults, a longer channel delay with alignment groups, loudness,
  true-peak and correlation meters, LCR and surround buses, and remote
  preamp control. Status: built on 16 November 2026 on the branch
  `t3/assess-mixer-product-gaps`, with what is not done in the plan's
  status section. No audio hardware, stage box or renderer was used.
- [Preamp driver packages plan](plans/2026-11-16-lambda-preamp-driver-packages-plan.html)
 :
  a driver process for each family of stage boxes, installed as a folder,
  with the safety rules kept in the host. Status: built on 16 November
  2026 on the branch `t3/assess-mixer-product-gaps` (phases P1 to P4,
  after five review rounds of the plan by three models), with what is open
  in the plan's status section. No real box was used.
- [Windows plug-in VM plan](plans/2026-11-06-windows-plugin-vm.html), part
  B of [Plug-in windows and iLok](plans/2026-11-06-plugin-windows-and-ilok.html):
  iLok-protected Windows plug-ins in a real-time Windows VM on the Linux
  appliance. Status (section 12 of the plan): the VM port, the guest agent
  and the worker in the guest (in Superposition), VM racks in the host, the
  NixOS module, the VM section of Setup with the VM screen and the
  installer drop are written and tested with a hand-built VM
  (`tools/vm-v0`). The go/no-go measurement (32 frames at 96 kHz, 8 hours
  on isolated cores), the iLok test and the NixOS units on a machine are
  not done.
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
- [UI design](docs/ui-design.md): the style and layout of the operator UI.
- [Remote control](docs/remote-control.md): the TLS WebSocket server,
  pairing, certificate pins and DNS-SD.
- [OSC](docs/osc.md): OSC addresses, feedback and limits.
- [Preamp drivers](docs/preamp-drivers.md): how to write, package,
  install and test a preamp driver, and the driver contract
  ([schema](spec/preamp-driver.cddl)).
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
| `crates/lambda-client` | The remote engine link, with no audio: TLS WebSocket transport, reconnect, pairing, DNS-SD, credential storage |
| `crates/lambda-ui` | The egui operator UI |
| `crates/lambda-preamp-driver` | The preamp driver protocol, and the crate for driver authors: the `Driver` trait, `run` and a test harness |
| `apps/lambda` | The desktop app: UI and engine in one process |
| `apps/lambda-engine` | The headless engine (`lambda-engine`) |
| `apps/lambda-web` | The web client: `lambda-ui` in a browser, served by the engine |
| `tools/lambda-vectors` | Generates and checks `spec/vectors/` |
| `tools/lambda-screens` | Renders the operator UI to PNG files for design review |
| `tools/preamp-driver-example` | An example preamp driver with a simulated box in the shape of an Allen & Heath DT |
| `crates/ah-dt-preamp` | Disasm-recovered codecs for Allen & Heath DT preamps (never tried on a real DT) |
| `tools/ah-dt-driver` | The Allen & Heath DT preamp driver: real DT message bytes, a simulated DT; the ConMon transport for a real DT is not built |
| `tools/vm-v0` | The hand-built Windows VM of phase V0 of the plug-in VM plan: the probe and the VM tests use it |

Dependencies outside this repository:

- `quanta-audio-io`, `quanta-aes67` (the sans-IO AES67 core: RTP, SDP,
  SAP, receiver, packetiser) and Tunnel (`tunnel-host`, `tunnel-device`,
  `tunnel-types`, `tunnel-ptp`, `tunnel-os`), each pinned to a git revision
  on an SSH remote. Cargo fetches them with the system `git` and your SSH
  agent (`.cargo/config.toml`).
- Superposition (Linux and macOS): `sp-rack-lane`, `sp-shared-memory`,
  `sp-shared-memory-os`, `sp-supervisor` and `sp-protocol`, and on Linux
  `sp-wine`, `sp-ivshmem` and `sp-vm-agent`, for plug-in racks and the
  Windows plug-in VM, pinned to `294ebee` on its `main`. The package ships
  its `sp-plugin-worker`, `sp-plugin-scanner` and, on Linux, the Wine bridge
  (`nix/plugin-helpers.nix`).
- Tunnel is pinned to `473102d` and Superposition to `294ebee`, both on
  their `main`. The flake's Superposition input must be at the same
  revision as the `sp-*` crates in `Cargo.toml`, because the package
  builds Superposition's plug-in helpers from it.

The plug-in tests run in the `plugins` shell: the JACK and editor tests on
Linux, and the paced tests and the check test (`plugins check` on the test
plug-ins), which need no audio device, on Linux and macOS:

```sh
nix develop .#plugins -c cargo test -p lambda-host --test plugins_jack -- --include-ignored
nix develop .#plugins -c cargo test -p lambda-host --test plugins_editor -- --include-ignored
nix develop .#plugins -c cargo test -p lambda-host --test plugins_paced -- --include-ignored
nix develop .#plugins -c cargo test -p lambda-host --test plugins_check -- --include-ignored
```

Some tests are `#[ignore]` because they need more than the build:

| Test | Needs |
| --- | --- |
| `lambda-host` `host_jack`, `e2e_remote_jack` | `jackd` from the dev shell. Each test starts a private server with the dummy driver. |
| `lambda-host` `plugins_jack` (JACK tests) | The `plugins` dev shell: `jackd`, the plug-in helpers, the test plug-ins (built from source), the pinned Wine and Xvfb. The Wine prefix is kept in `LAMBDA_TEST_WINE_PREFIX` (default `$TMPDIR/lambda-test-wine`); the first run makes it, which takes a minute. |
| `lambda-host` `plugins_editor` (Linux) | The `plugins` dev shell: the native plug-in helpers with the window streamer, the native test plug-ins, Xvfb, and `jackd` for the streamed-editor test. No Wine. The window opens on the private display, never on the desktop. |
| `lambda-host` `plugins_editor_macos` (macOS) | The plug-in helpers built with Superposition's hidden editor and the window-server capture (`LAMBDA_PLUGIN_HELPERS`); `again.vst3` of the VST3 SDK in `~/Library/Audio/Plug-Ins/VST3` for the VSTGUI test, `LAMBDA_TEST_VST3` (the `plugins` dev shell) for the OpenGL one (ZamComp), `/Library/Audio/Plug-Ins/VST3/FETish.vst3` for the JUCE one. No audio device; the rack plays 64 frames at 96 kHz. Each editor opens off the desktop and stays there, and no permission is asked. |
| `lambda-host` `plugins_check` | The `plugins` dev shell: the native plug-in helpers and the native test plug-ins; on Linux also Xvfb and the window streamer, for ZamComp's editor. No audio device, no Wine. The scan visits only a temporary folder with links to `LAMBDA_TEST_VST3` and one broken bundle. |
| `lambda-host` `plugins_paced` (Linux, macOS) | The `plugins` dev shell: the native plug-in helpers and the native test plug-ins (built from source). No audio device, no JACK. The scan visits only `LAMBDA_TEST_VST3`. |
| `lambda-host` `plugins_vm`, `plugins::vm::e2e` (Linux) | The Windows VM of `tools/vm-v0` in agent mode, with the Lambda test plug-in, and its directory in `LAMBDA_TEST_VM_DIR`; `plugins_vm` also needs `jackd`. A quiet machine: a loaded host makes the rack miss blocks. |
| `lambda-host` `midi_osc_control` (ALSA test) | Access to `/dev/snd/seq`. Without it, the test prints a skip message. |
| `lambda-host` `server_control` (DNS-SD test) | A network interface with multicast. |
| `lambda-host` `aes67_gstreamer` | Unprivileged user namespaces (`unshare`) and the `aes67` dev shell: GStreamer with its Python bindings, and `ptp4l`. |
| `lambda-host` `aes67_gstreamer` `every_sample_arrives_within_the_declared_latency` | As above, and real-time priority (`RLIMIT_RTPRIO`). It fails on this rig: see Status. |
| `lambda-vectors` `committed_vectors_match_the_kernels` | x86_64 Linux. The committed bytes are exact only there; the test is ignored on other platforms. |

Run them with:

```sh
nix develop -c cargo test -p lambda-host -- --include-ignored
nix develop .#aes67 -c cargo test -p lambda-host --test aes67_gstreamer -- --ignored passthrough
```

The AES67 tests run in a private user, network and mount namespace with a
veth pair; they never touch your network.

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

### Audio on macOS

On macOS, Lambda's audio device is a Core Audio device. A show names its
device by the device UID, which `lambda-engine devices` prints in brackets
(for example `MacBook Pro Speakers [BuiltInSpeakerDevice]`). Lambda asks
the device for the show's rate and for the block size of the settings (64
frames by default; Setup or `HostChange::Block` changes it, 1 to 1024
frames). Other apps that use the same device can be affected while Lambda
runs (not measured).

A show can also use more Core Audio devices at the same time, for example
an interface, the built-in microphone and a loopback device. The show's
device is the clock. Turn the others on in Setup, Audio, "Audio and I/O", "More
devices" (a host setting, `HostChange::Devices`). Core Audio joins them to
the clock device and keeps them in time with it. Their channels come after
the clock device's channels, in the order in which you turned them on, and
the Patch screen names each channel `"<device name> <n>"`. Each device keeps
the channel counts that it had when you turned it on, so a patch stays on
the same channel: a device that is not connected is silent. To take new
counts, turn the device off and on again. At most 128 channels in each
direction.

A new data directory starts with a Front of house show on the
default output device; to start with another show, write it to
`<data directory>/shows/running.show` first. The `starter_show` example
writes a starter show:

```sh
mkdir -p /tmp/lambda-data/shows
nix develop -c cargo run -p lambda-model --example starter_show -- \
    main-only 0 2 BuiltInSpeakerDevice /tmp/lambda-data/shows/running.show
nix develop -c cargo run --release -p lambda-engine-bin -- serve --data-dir /tmp/lambda-data
```

Use a release build for audio. The first start at a new rate, block size
or pool size measures a cost table before audio starts: 10 to 25 s in a
release build on an Apple Silicon laptop, minutes in a debug build. When a
stored table is wrong (a show that should fit is over the DSP budget),
Setup, Engine, "Measure again" measures it again. The
`session_report` example of `lambda-host` runs the running show of a data
directory for a time and prints the device format, the thread priorities,
the misses and the underruns; it has no network listener.

### AES67 (Linux)

A show whose clock is AES67 runs on the AES67 network: its PTP domain is
the clock, and the engine has 128 AES67 inputs and 128 AES67 outputs at the
show rate (48 or 96 kHz), in 1 ms blocks. Set the AES67 interface once; the
host saves it in the settings:

```sh
nix develop -c cargo run -p lambda-engine-bin -- serve --aes67-interface 192.168.10.2/24
```

- `--aes67-interface IPv4[/PREFIX]`: the interface of the AES67 network.
  Without it, an AES67 show waits for its clock.
- `--aes67-master on|off`: with `on` (the default) the engine is the PTP
  grandmaster when the network has no better clock. It announces priority1
  250 and clockClass 248, so any real grandmaster wins. With `off` it only
  follows.
- `--aes67-priority1 N` (0 to 254): the priority1 of the master mode.

PTP binds UDP ports 319 and 320. Give the binary `CAP_NET_BIND_SERVICE`
(`setcap cap_net_bind_service=ep`), or run it where these ports are free to
bind. PTP uses software timestamps.

Streams are part of the show (`Aes67Receive`, `Aes67Send`). The Patch
screen adds, edits and removes them, and sets the receive delay:

- A receive names an SDP session that SAP announces, and its first AES67
  input. The host subscribes it when SAP finds it. It must be L16 or L24 at
  the show rate, with 1 ms or 125 µs packets; a stream at another rate, or
  with a PTP reference on another domain, is not run and the host report
  says why. So is a stream whose channels pass input 128 or cover the
  first input of another receive.
- A send sends L24 at the show rate from its first AES67 output, with
  payload type 98 to port 5004 of its group (the show's group, or one that
  the host picks in 239.69.0.0/16). The host announces it by SAP every 30 s
  with the current grandmaster, and deletes the announcement when the send
  stops.
- The receive delay D (default 2 ms) is the same for all receives. The
  declared latency of an AES67 show is one block (1 ms) plus D, plus the
  show's DSP latency: 3 ms by default.

Dante devices take part only in AES67 mode (set in Dante Controller), at
48 kHz with 1 ms packets.

### Web client

The engine serves the operator UI to a browser on its control port. The
NixOS module does this by default (`services.lambda-engine.web`). By hand:

```sh
nix build .#lambda-web -o result-web
nix develop -c cargo run -p lambda-engine-bin -- serve --web result-web
```

Open `https://HOST:5190/`, accept the engine's self-signed certificate, and
pair on the Connect screen as in the desktop: connect without a code, read
the code at the engine (`lambda-engine pair` on a service), enter it and
connect again. Such a code pairs a client that only views; for more, make
the code first with `lambda-engine pair --mix BUS` (a monitor mix) or
`pair` (full control), or in Setup, Clients, Remote clients
([docs/remote-control.md](docs/remote-control.md), "Client access"). The
browser keeps its token in `localStorage`. To work on the
client on loopback only (no DNS-SD, no other interface), use the
`web_serve` example in `lambda-host`. A dev build: `env -u RUSTFLAGS cargo
build -p lambda-web --target wasm32-unknown-unknown --release`, then
`wasm-bindgen --target web --out-name lambda_web` (both in the dev shell).

### Screenshots of the UI

`tools/lambda-screens` renders the real operator UI to PNG files with no
window, display server or GPU: it runs `LambdaApp` on the fake engine with a
realistic show (40 channels, 8 mixes, DCAs, an automix group, 30 scenes, a
recorder that records) and rasterises egui's triangles itself. It writes
each picture (the mixer, a mix, a spill, the strip page, the meters, Patch,
Routing, Scenes, the Recorder, Setup, every popover, pairing, Connect, the
lock, a refused typed value and the recovery banner) for a mouse at
1600 × 1000 and 1280 × 800, a touch tablet at 1024 × 768, a phone at
390 × 844 and a 1080p touch screen at a display scale of 120 % and of
150 %: `nix develop -c cargo run --release -p lambda-screens -- [OUT_DIR]
[FILTER]` (default `target/screens`; FILTER keeps the pictures or variants
whose name holds it). Do not commit the pictures.

### Headless engine

The headless engine:

```sh
nix develop -c cargo run -p lambda-engine-bin -- serve
nix develop -c cargo run -p lambda-engine-bin -- pair
nix develop -c cargo run -p lambda-engine-bin -- pair-peer --code DDDDDD
nix develop -c cargo run -p lambda-engine-bin -- hand-over
nix develop -c cargo run -p lambda-engine-bin -- calibrate
nix develop -c cargo run -p lambda-engine-bin -- devices
nix develop -c cargo run -p lambda-engine-bin -- midi
nix develop -c cargo run -p lambda-engine-bin -- render --show S --input in.wav --output out.wav
nix develop -c cargo run -p lambda-engine-bin -- plugins check DIR --report report.json
```

- `serve` runs until Ctrl-C or SIGTERM. Options: `--data-dir D`, `--port P`
  (default 5190), `--name N`, `--midi-input NAME` (repeat for each input),
  `--midi-output NAME` (repeat for each output that gets feedback: the
  bound values, for motor faders and lamps)
  and `--tunnel-interface IPv4[/PREFIX]` (once for Tunnel path A, again for
  path B), the AES67 options (see above), `--workers N`,
  `--budget PERCENT` (1 to 100, default 70) and the redundancy role
  (`--role main|backup --group N --peer HOST[:PORT]`, with the other
  engine's address),
  and the plug-in options: `--plugin-cores LIST` (Linux only, for example
  `10-11`; racks are refused until it is set; macOS has no core pinning
  and refuses the option), `--plugin-workers N` (16 by default) and
  `--qualify PLATFORM:BLOCK:FLOOR_US` (repeat; replaces the default
  qualification table: on Linux the P1 smoke values, on macOS the values
  measured on 10 November 2026), and `--plugin-costs REPORT` (imports the
  block times of a `plugins check` JSON report of this machine as imported
  plug-in costs; `--plugin-costs-force REPORT` takes a report of another
  machine and marks its costs foreign). `serve` prints the qualification
  table, the count of imported and learned costs and the plug-in notes. The Setup screen, Engine, "Plug-ins", changes the rack
  time of each row and the worker cap too, and "Reset to measured values"
  puts the default rows back; both write the same plug-in settings file.
  The host saves these options in
  the data directory settings. The desktop accepts the same MIDI, Tunnel,
  AES67, worker and budget options (but not `--name`).
- A paired client changes most of these settings without SSH, on the
  Setup screen or with `HostRequest::Change`
  ([remote-control.md](docs/remote-control.md#host-settings)): the engine
  name, the MIDI inputs and outputs, the Tunnel and AES67 interfaces, AES67 master
  mode, the worker count, the budget and the block size of a local device
  (a JACK server keeps its own). Only `--data-dir`, `--port`, the
  redundancy role and the plug-in options need the command line. A change
  that the running clock uses starts a new session; the name shows on the
  network from the next start.
- `serve --web DIR` serves the web client from `DIR` on the control port
  (not saved). Build `DIR` with `nix build .#lambda-web`; see "Web client".
- `--fake-preamps N` (on `serve` and the desktop) is a development option:
  N fake remote preamps with Phonon's ranges on the first N inputs, so
  the preamp controls can be tried with no hardware (not saved). Make the
  engine the owner on Setup → Audio → Preamps, and add each
  preamp to the show there.
- `serve --phonon-draft on` is a development option: on the Tunnel clock,
  the host controls Phonon preamps over the Tunnel product channel with
  Lambda's draft schema, which Tunnel and Phonon have not accepted
  ([docs/preamp-phonon-draft.md](docs/preamp-phonon-draft.md)). Off by
  default, not saved; it runs beside `--fake-preamps` and the preamp
  drivers.
- Preamp drivers control the preamps of stage boxes from other makers
  ([docs/preamp-drivers.md](docs/preamp-drivers.md)). A driver is a
  package folder in `<data directory>/preamp-drivers/<name>/`: its
  `driver.json` and its program. The host finds a new folder within 2 s.
  A driver is off until the operator turns it on in Setup, Audio, "Preamp
  drivers", and it runs only while its files are as they were then. A
  driver is a program with the engine's rights: install only drivers that
  you trust. `tools/preamp-driver-example` is an example to install and
  try with no hardware ([its README](tools/preamp-driver-example/README.md)).
- Under systemd, `serve` reports readiness and sends watchdog keep-alives
  while its control loop runs (`Type=notify`, `WatchdogSec`).
- `pair` prints a pairing code of the `serve` that runs with the same data
  directory (see Pairing): for full control, or with `--view` or `--mix
  BUS` for a client that only views or sets one monitor mix.
- `pair-peer` pairs an engine with the other engine of its protected group,
  with a code from `pair` on that engine. Run it on both engines, as each
  engine's user. `hand-over`, on the engine in control, asks the Tunnel
  master to switch the group to the other engine; it is refused while that
  engine is not ready. After a takeover the old main follows the backup by
  itself. `protect` sets the group on the Tunnel master once: with no
  options it prints this engine's "Lambda outputs" ID; on the other
  engine, `protect --peer-endpoint ID [--master IPv4:PORT]` sends the
  group and keeps the system's other groups. See
  [architecture section 8.8](docs/architecture.md#88-redundancy).
- `calibrate` measures and stores a new cost table for the show's clock.
  The engine also measures one by itself at the first start with a new
  rate, block size or pool size.
- `devices` lists audio devices. On Linux, a device is a JACK server.
  `midi` lists the MIDI input names for `--midi-input` and the MIDI output
  names for `--midi-output`.
- `render` runs a show file through the offline engine and writes a 32-bit
  float WAV at the show's rate.
- `plugins check DIR` checks each plug-in in `DIR` (see "Plug-ins" below).
  It needs no audio device. Options: `--report FILE` (the JSON report),
  `--block 32,64,128` (default 64), `--rate 48000|96000` (default 48000),
  `--blocks N` (default 2000) and `--timeout SECONDS` for each plug-in
  (default 120). It exits with 0 when the check ran, also when plug-ins
  failed, and with 1 when it could not run (no folder, no helpers).

**Plug-ins** (Linux and macOS) are installed on the machine, from the
console or over SSH; there is no remote installer in v1. On Linux, put
native VST3 bundles in `~/.vst3` of the engine's user (on the appliance,
`/var/lib/lambda/.vst3`), or in a folder of `VST3_PATH`. Run Windows
installers in the engine's Wine prefix, `<data directory>/plugins/wine`:
`WINEPREFIX=/var/lib/lambda/plugins/wine $SUPERPOSITION_WINE setup.exe` as
the engine's user. Then press Setup → Engine → Plug-ins → Scan again (or restart
the engine, which scans at start). Running racks keep playing during the
scan. Licence managers such as iLok may not run under Wine.

On an appliance with the Windows plug-in VM (`services.lambda-engine.pluginVm`),
Windows plug-ins that are installed in the VM run there. Setup → Engine → Windows VM
shows the VM's state, restarts and resets it, and shows its screen. To
install a plug-in or a licence manager, drop its installer on the Setup
screen of a client: it runs on the VM screen.

On Linux a plug-in's own window (its editor) shows inside the Lambda UI,
in the plug-in page, also on a remote UI and in the browser. For that the
engine needs Xvfb (`SUPERPOSITION_XVFB`, or `Xvfb` on `PATH`) and
Superposition's `sp-window-streamer` beside the worker in the helper
directory (the Nix package and `nix build .#plugin-helpers` have both).
Without them the engine runs plug-ins as before, shows no editors, and the
host notes say why.

On macOS the engine scans `/Library/Audio/Plug-Ins/VST3` and
`~/Library/Audio/Plug-Ins/VST3` (`VST3_PATH` has no effect), and runs
native VST3 plug-ins only: a Windows plug-in in a show is a placeholder
that keeps its settings and passes audio. A scan starts each bundle in a
scanner process, so a plug-in can show a licence window or contact its
licence service at that time. The engine needs Superposition's helpers:
build them and point `LAMBDA_PLUGIN_HELPERS` at them, or put them beside
the binary. Without them the engine scans nothing and blames no plug-in,
and Setup, Engine, Plug-ins says why. There is no app bundle yet.

```sh
nix build .#plugin-helpers -o result-helpers
LAMBDA_PLUGIN_HELPERS=$PWD/result-helpers/libexec/lambda \
    nix develop -c cargo run --release -p lambda-engine-bin -- serve
```

To check plug-ins before a show, run `lambda-engine plugins check DIR` on
the folder that holds them, with the engine's helpers
(`LAMBDA_PLUGIN_HELPERS`, as for `serve`). It scans only `DIR` into a
temporary data directory, and runs each plug-in class in its own rack,
with no audio device: the scan result and the quarantine, the load, one
block of audio, the latency that the plug-in reports, the state size
(against the show's limit), a state save and restore that must give the
same output back, the editor (Linux only, on the private display), and
the worker's time for a block (largest and 99th percentile) at each
`--block` size. A plug-in that crashes, hangs or fails to load is
recorded, and the check goes on. It prints a table, for example on the
test plug-ins (Linux, `--block 32,64,128`):

```text
Plug-in         Platform  Scan       Load  Audio  Latency  State       Round trip  Editor  Block time max/p99 µs
ZamComp         native    supported  pass  pass   0        pass 154 B  pass        pass    32: 6/6, 64: 12/8, 128: 10/10
Lambda Test FX  native    supported  pass  pass   0        pass 115 B  pass        skip    32: 22/6, 64: 16/6, 128: 9/8
```

`--report FILE` writes the same as JSON (format 1, documented in
`lambda_host::plugins::check::Report`): the Lambda version, the platform,
the Superposition revision, and one entry per plug-in with each step's
`status` (`pass`, `fail` or `skip`) and `detail`. On Linux, Windows
plug-ins in `DIR` run under Wine when the helpers have the Windows
worker. Set `SUPERPOSITION_WINE_PREFIX` to the engine's prefix to use its
licences; without it the check makes a new prefix, which takes a minute.
On macOS Windows plug-ins are reported as not run.

Admission counts a plug-in's CPU only when the operator imported a
measured cost for it (at that block size and rate, for the version that
runs): `serve --plugin-costs REPORT` imports the 99th percentiles of a
report of this machine (the same CPU model and count; at most 8 MiB and
4096 plug-ins). A rack then needs its window to hold the floor plus each
imported cost × 1.25, or the show is refused with the plug-in named. A
plug-in that runs alone in a rack gets a learned cost from the running
engine after 20 000 blocks: the lowest of the last 5 sessions. It is
advisory: it never refuses a show, and the plug-in page warns when the
rack needs more than its window with it. A plug-in with no cost is
admitted; the plug-in page says "not measured". Setup, Engine, "Plug-ins", lists
the stored costs and clears them. The page also shows the rack's time for
a block as a part of its window, and warns above 70 %.

On macOS the system places the plug-in workers (there are no plug-in
cores), and the default DSP pool leaves one more performance core free
for them. To measure racks on a loopback device such as BlackHole, see
the `best_path` example; it refuses the default input and output device.

On first start, the engine makes a Front of house show on the default
output device: a stereo main on outputs 1 and 2, one mono channel per
input (at most 16), each on its input with a send to main and the Standard
template (HP/LP, gate, 4-band EQ and compressor; only the EQ is in, flat),
four monitor auxes, and a reverb and a delay return. The channel faders
start at off: raise the fader of channel 1 and input 1 plays on outputs 1
and 2. Use the desktop UI, or a remote UI,
to build the show. Setup → Show → New show makes a new show from one of four
starters (Empty, Main only, Front of house, Monitors). To use the
Tunnel clock, set the Tunnel interfaces, select Tunnel as the show's clock
source, and adopt the engine into a Tunnel system.

### Linux appliance and tarball

The flake has a NixOS module for the Lambda appliance, the `lambda-engine`
package and a Linux tarball:

```nix
# flake.nix of the machine
inputs.lambda.url = "git+ssh://git@origin.cursor.com/judahzf/lamda.git";
# In the NixOS configuration:
imports = [ lambda.nixosModules.default ];
services.lambda-engine = {
  enable = true;
  jack.device = "hw:1"; # the audio interface
};
```

It runs `lambda-engine serve` as the `lambda` user with the data directory
`/var/lib/lambda` (put it on its own partition with a `fileSystems` entry), a
system JACK server at 48 kHz with a 32-frame quantum, and the settings of
Superposition's module (rtprio 95, `preempt=full threadirqs`, `ntsync`, the
pinned Wine, Xvfb). systemd restarts the engine when it fails or its control
loop hangs, and drives the `sp5100_tco` hardware watchdog. SSH is on.
The service ships Superposition's plug-in helpers;
`services.lambda-engine.plugins` sets the plug-in cores, the worker cap and
the qualification rows. `services.lambda-engine.kernel` has the kernel options of the BIOS and kernel
profile (`isolcpus`, `nohz_full`, `amd_pstate`, the deepest C-state); they
are off until the plan's phase P0 fixes them. See
[nix/nixos-module.nix](nix/nixos-module.nix) for all options.

```sh
nix build .#lambda-engine-tarball   # lambda-engine-<version>-<system>.tar.gz
nix flake check                     # builds the tarball and runs the appliance VM test
```

The tarball has the binary, a systemd unit and a README for other Linux
distributions. The binary needs the glibc version that its README names
(2.43 for the current build) and the distribution's `libasound` and
`libjack`. The VM test needs KVM. It checks that the service reports ready
on a dummy JACK server at 32 frames, that `pair` prints a code over the local
socket for root and the service user and refuses another user, and that
systemd restarts the engine when its keep-alives stop.

## Pairing

A remote UI pairs once with each engine. Connect without a code: the engine
then shows a six-digit code in the desktop window, or in the terminal that
runs `lambda-engine serve` (only an interactive terminal; logs never contain
codes). Enter the code on the remote UI and connect again. The client then
keeps a token and pins the engine's certificate.

A `serve` without a terminal, such as a systemd service, makes no code for a
remote request. On the engine's machine, as the engine's user or root, run
`lambda-engine pair` (with the same `--data-dir`, if the service has one;
on the NixOS appliance, `sudo lambda-engine pair`). It prints a code that is
valid for five minutes. Then connect from the remote UI and enter it.

Five wrong codes lock pairing until the engine operator resets it (desktop)
or restarts the engine (headless). Saved tokens still work. Pair on a
trusted network. See [remote-control.md](docs/remote-control.md).

## Data directory

Both apps use the platform data directory for Quanta Systems / Lambda
(`~/.local/share/lambda` on Linux,
`~/Library/Application Support/uk.co.Quanta-Systems.Lambda` on macOS).
`LAMBDA_DATA_DIR` or `--data-dir` overrides it. It holds the settings, the
running show with its last three autosaves, the show library and the user presets, calibration tables, the TLS identity,
paired client tokens, the desktop's remote engine credentials and the Tunnel
state. Back it up with care: it contains credentials. Two engines on one
machine need separate data directories and separate ports. A running show
that does not load at a start does not stop the engine: it moves to
`shows/damaged/`, the newest autosave that loads runs (else a new show),
and the UI says so until an operator dismisses it. Setup → Show → Show library
exports a stored show to a file and imports one, also in the web client.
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
  screen patches them ("Direct outputs"). Tie lines feed an input
  straight to an output, bit-exact and outside compensation ("Tie
  lines"), so a stage box input records with no channel.
- A recorder and a player in the host (architecture section 8.11): 64
  recorder tracks ("Rec 1" up) and 64 player tracks ("Play 1" up) are
  virtual devices in the patch, so a bus, a direct output at any tap or
  the inputs record, and a file plays to source A or B (walk-in music,
  a multitrack virtual soundcheck: a mode with a panel, a mark on every
  screen and one Return to live, plus shortcuts that tie the inputs to Rec
  and patch Play to source B). Takes are 24-bit or
  32-bit float WAV (RF64 past 4 GiB) in the data directory's
  `recordings` folder; the header is rewritten each second, a take stops
  at 1 GiB free, and lost frames and player underruns are counted. The
  Recorder screen arms Record and Stop in two steps; the top bar shows
  `Recording` and its time on every screen. Tests: a take reads back
  sample for sample, a full ring drops and counts without waiting, an
  empty feed plays silence and counts an underrun, a file at another rate
  is refused. Admission still refuses a patch to a device channel that the
  clock does not have, and the engine copies only the device's channels
  and the virtual tracks in use. The Recorder screen downloads, uploads,
  renames and deletes files: the desktop app streams a download of any
  size to its file; a browser holds a download in memory, up to 512 MiB.
  The player plays WAV and FLAC files at any rate from 8 to 384 kHz,
  resampled on its reader thread (`rubato`, 256-tap sinc). A recording
  goes on in a new part after an engine session restart at the same
  rate, and a banner names the gap; a finished take keeps its count of
  lost frames. The WAV reader takes hostile files without large
  allocations. Not built: MP3. No real device has recorded yet.
- A change of structure in a running show does not click: an FX with no
  latency crosses from or to dry over 10 ms (also bypass), and other
  changes (an FX with latency, a plug-in, a removed channel, a width
  change) fade the strip 5 ms down and up. Offline renders of each edit
  keep every sample step within the signal's own (`engine_fades`).
- LCR and surround buses (package E1 of the faults and console features
  plan): a bus is mono, stereo, LCR, 5.1, 7.1, 5.1.4 or 7.1.4, one object
  with N outputs. Offline renders: a mono send on 5.1 plays from C, L, R,
  Ls or Rs alone at their azimuths, the power sum of a send is 1 over a
  grid of positions, an LCR send at centre share 0 equals a stereo send
  bit for bit, a stereo channel lands on L and R, LFE plays only through
  the send's LFE level, AFL and a send to a stereo bus play the BS.775
  fold, a compressor on a 5.1 bus links its channel groups, and renders
  are bit-identical for 1, 2 and 8 workers; the median block time of a
  7.1.4 show stays under its admitted cost. A plug-in on a surround bus is
  a placeholder. Not built: dynamics kinds without a key input run their
  groups unlinked; nobody has listened. An edit that takes a channel's
  position values away (its last surround send, the bus, the format)
  also takes their MIDI bindings; scenes keep the values and a recall
  skips them.
- An automatic microphone mixer (`spec/dsp/automix.md`), in two modes as on
  an Avantis: gain sharing (the Dugan principle: each member's gain is its
  share of the group's summed level, so the gains add up to one open
  microphone) and NOM (a gate per member near the loudest member and clear
  of its noise floor, 0.5 s hold, −15 dB closed, the last microphone stays
  open, a chair member closes the others, and −3 dB for each doubling of
  open microphones). Up to 4 groups of up to 64 channels. Per member a
  weight (−12 to +12 dB, the chair's priority in gain sharing), a bypass
  and a chair (NOM); per group On, the NOM threshold and step; all are
  scene values. The gain acts after the inserts and, by default, after the
  pre-fader tap, so monitor sends and PFL do not pump ("Automix the monitor
  sends too" puts them inside). Members with different insert latency get
  an alignment pad, and a group runs in one task, frame-exact for any
  worker count. The Automix popover (strip settings, "Automix…", or the
  `Auto` mark on a member's column) has a one-touch group switch, the mode,
  and the members as columns: Open or Closed, the gain reduction in dB and
  as a bar, weight, Chair, In or Bypass. Tests: the kernel against its
  reference vectors (`spec/vectors/automix.cbor`, both modes), two equal
  members at −6.02 dB with the monitor taps at unity and a talker that
  takes the gain with the gains summing to 1 (`plan` tests), and an old
  show that loads unchanged. Not built: OSC addresses for the automix
  values; nobody has listened, and the Qubit role does not run it (a
  placeholder).
- Gangs (link groups): up to 16 gangs of channels, each with a name, a
  colour and its links (fader and send levels relative in dB, pan, trim
  and delay relative, mute, polarity and send on copied, insert values
  copied position by position to the same FX kind). The engine links them for every client,
  MIDI, OSC and the Mackie surface in one commit; a scene recall does not
  link. "Link as gang…" makes one from a selection of many; a mark on each
  member's column opens it, and Suspend lets one member move alone. Not
  built: bus gangs, and a held modifier to move one member alone.
- Names and membership in scenes: the scope groups Names (strip name and
  colour) and Members (DCA and mute groups), off in every old scene and in
  a new one. A recall of membership moves a strip to its new DCA level
  over the ramp, with no jump; Undo, safes and the lock handle both.
- Scenes by reference (format 2): snapshots and deltas hold scene heads;
  the engine keeps each body by hash, as plug-in states, and the engine
  that follows fetches every body before it is ready. A show holds up to
  1000 scenes and 128 MiB of scene data: about 900 full scenes of 128
  channels and 48 buses (before: none of that show, four of 48 channels
  and 16 buses). Measured in a release build with 500 full scenes on that
  show: store 11 ms, recall 25 ms, strip removal 29 ms, a 298 KB
  snapshot, an autosave pass of about 2 ms (bodies are written once by
  hash beside `running.show`), Update FX in all 500 scenes 0.5 s (now on
  the storage thread). Format 1 shows load unchanged. Not built: a view of
  a scene's stored values in the UI (no screen needs a body), plug-in
  states written once by hash in the same way.
- Scene workflow: each scene head says which groups of which strips it
  stores, and the scope editor shows recalls, in scope with nothing
  stored, and stored but not recalled, by shape; Capture stores one group
  column or strip row and keeps the rest. Tools: Copy scope and Update
  across scenes (chosen groups and strips into all scenes, a range or
  picked scenes, absolute or relative in dB to a reference scene), run on
  the storage thread with a confirm step that names the scenes. Named cue
  lists (scenes in any order, a scene more than once, cue numbers such as
  12.5) that Go, Next and Previous follow on every surface while one is
  active; Go names the next cue, so a stale press cannot recall another
  cue of the same scene. Scene actions set a state, never a level (mute or unmute,
  a switch on or off, clear solo, all sources; one per target, so a second
  recall changes nothing), and MIDI (program change, control change, note
  on) and OSC messages after recall go from the host of the engine in
  control to a MIDI output or a named OSC target; both run once and are
  not undone.
  The Scenes screen works with a mouse and in touch mode on a tablet and a
  phone. Not built: a drag to reorder cues (Up, Down and Move to… do it),
  an undo of a capture.
- Object positions to a renderer (package E2): the show names object
  renderers (ADM-OSC v1.0, an IP address and port; Setup, Control, "Object
  renderers"), and a channel names one object of one renderer (its strip
  page: direct output, renderer, object number, the position pad and the
  distance). The host sends each object's position as `/adm/obj/<n>/aed`
  (the azimuth sign changed to ADM's) and its name, paced as OSC
  feedback, with a recall's ramp and its exact target last; the host
  report counts sends and errors per renderer. Tested only with a UDP
  socket on loopback as the renderer: no real renderer was used.
- Remote preamps (package F1 of the faults and console features plan),
  against a fake device only: a show holds a preamp per physical input
  (gain, pad, phantom, high-pass), and the owner's host pushes gain, pad
  and high-pass to the device, the change that lowers the level first,
  each until the device confirms it (else reported "not confirmed"); a
  target that another controller holds gets nothing. Phantom power
  switches only on an operator's held press (a transaction of its own),
  and after a reboot back to the state that the host confirmed; a show
  load or recall that differs reads "48 V differs". A protected pair is
  one owner. The host report gives the
  device's true values, also when it clamps. A recall moves gain and pad
  only when the safes allow it (a new show keeps preamps safe), never
  phantom. The strip page has the preamp part (a held press for phantom)
  and the mixer column reads the gain. Gain compensation (F2): when
  another controller steps a preamp's gain, an engine that does not own
  it applies the opposite gain to the input from the exact sample of the
  step, before every channel that reads it; the host report gives each
  input's offset, the late ones and the dropped device reports, and the
  strip page shows gain, offset and trim with "Clear compensation". An
  offset survives a link outage, clears on a reboot or a route change, and
  stays within the device's gain span; the engine refuses an input gain
  outside ±72 dB. A draft Phonon backend (F3) runs
  against a simulated Phonon on Tunnel's simulated product channel, behind
  `--phonon-draft on`. Not built: the Core Audio backend (it needs code in
  `quanta-audio-io` and a Mac), ALSA and AES70; no real device was set,
  and the Phonon schema is Lambda's draft until Phonon writes its own.
- Preamp driver packages (the driver packages plan): a stage box family's
  driver is a program in a folder of the data directory's
  `preamp-drivers/`, turned on in Setup for the exact content of its
  files. The host runs each driver that is on as its own process beside
  the fake device and the Phonon draft, with the rules above for its
  inputs, a pad's settle time before a raising change, no 48 V re-push
  without the box's boot number, Offline after 10 s of silence, a restart
  back-off that stops after 5 starts in a minute, and a move of a preamp
  to a spare box that takes the ownership with it. Each set has a number,
  and a value counts as set only from a state whose `done` reaches it, so
  a box that still shows its old record during a mute confirms nothing.
  Each start runs a hashed copy of the package, and the host lists, reads
  and hashes packages on a worker, not on its control thread. A driver
  preamp is linked to the engine inputs that it feeds on Setup,
  Audio, "Preamps". An independent review found 12 defects and the documents
  phase 3 gaps; all 15 are fixed, each with a test. Checked
  on Linux with the example driver (`tools/preamp-driver-example`, one
  simulated box in the shape of an Allen & Heath DT): each driver rule as
  a harness session, and the host rules through real driver processes
  installed as packages of a test's data directory, also from a remote
  client. UI tests draw the driver list, the link and the move with no
  window. Not checked: no real box was controlled, and nothing was built
  or run on macOS. `tools/ah-dt-driver` speaks a DT's own message bytes
  to a simulated DT; it cannot reach a real DT until a ConMon sender
  exists.
- Output alignment groups: the outputs of a group arrive on the same
  sample, and a faster group exactly its latency difference earlier; a
  fixed group latency keeps the group's other outputs bit-identical
  through an edit inside it, and the capabilities say "over" above it. A
  monitor bus that takes its sends before the inserts is not padded for
  them, and a limiter with latency compensation off arrives 72 frames late
  with nothing else padded (`engine_alignment`, impulse renders). The
  Patch screen groups outputs; the insert menu switches compensation. A
  redundant pair compares each group's latency, and an AES67 send over two
  groups does not run.
- An FX kind that the engine does not run stays in the show as a
  placeholder: it keeps its settings and passes audio through unchanged.
  The UI shows it as "Not running". The PC engine runs every catalogue
  FX kind: 26 native kinds, 25 that cover the Avantis library, DEEP
  models included, and a look-ahead peak limiter (`spec/dsp/README.md`
  lists them); on Linux and macOS with the plug-in helpers, plug-ins run
  in racks; elsewhere they are placeholders. On macOS a Windows plug-in is
  a placeholder.
- Loudness, true-peak and correlation meters of up to 4 metered taps of
  the show (`spec/dsp/meters.md`): EBU Tech 3341 and 3342 level, gating
  and range cases, the true peak of a sine at a quarter of the rate, and
  the correlation of equal, inverted and unrelated sides read within their
  tolerances, at 48 and 96 kHz. The integrated value survives a plan swap
  and a client that subscribes again; the stereo copy on the DSP side does
  not allocate. The Meters screen has a Loudness part with a goniometer,
  and the main bus column shows its short-term loudness. The limiter has
  a true-peak mode (Detect). The BS.1770 true-peak table is not checked
  against the published document.
- Plug-in racks in the engine, with an in-process fake worker: a rack
  plays at its declared latency (one block plus its reserve), a crash, a
  hang and a latency change beyond the reserve fall back and recover as
  Superposition does, other outputs stay bit-identical, and admission
  refuses rack shows with the reason. The real-time side does not
  allocate. The rack report gives the rack's window and its block time
  (99th percentile and peak of the last second), and admission counts
  the measured cost of each plug-in that has one (an import of a `plugins
  check` report, or the running rack of one plug-in); tested with a slow
  fake worker (`engine_rack_cost`) and an imported report.
- Plug-in inserts show the plug-in's name. The generic page hides hidden
  parameters, shows the plug-in's own display text with the unit, a toggle
  for an on/off parameter, a snapping slider for a stepped one, and the
  rack's reported and declared latency. A value changed in the plug-in's
  window is a show value (scenes and other clients see it), and the close
  stores the plug-in's state when the show holds one. The editor shows
  inside the UI: on Linux the host streams it from the private Xvfb display
  (Superposition's window streamer); on macOS each worker streams it from a
  window that stays off the engine's desktop (Superposition's hidden
  editor), pictured by the window server, also when it draws with OpenGL
  or Metal (no Screen Recording permission is needed). An editor that it
  gets only a blank picture of opens on the engine's screen with a note on
  the page.
  The client that opens it works it
  with the pointer, the wheel and the keys, and "Editor | Parameters"
  switches the page. Under the editor, one large fader follows the
  parameter touched last ("touch and slide"). Tested on Linux with ZamComp
  in the real host (`plugins_editor`): the whole window comes first, a
  drag on a knob comes back as a window edit in the show and as the
  touched parameter, then only the changed rectangles come (about 40 KB
  for the whole 800 × 107 window, 5.4 to 7.4 KB for one knob). Tested on
  macOS (`plugins_editor_macos`, 64 frames at 96 kHz) with AGain (VSTGUI),
  ZamComp (OpenGL) and FETish (JUCE): each editor is pictured with no
  window on the desktop, a drag in the picture touches a parameter, and
  the rack plays 1500 blocks with the editor open and pictured with no
  miss. ZamComp's own UI draws its 1× artwork at half size in its window
  on a 2× screen.
- VST3 racks in the real host on Linux, through Superposition's workers
  (`plugins_jack`, private dummy JACK at 48 kHz, 128 frames): a native rack
  (ZamComp), a Windows rack under Wine (Lambda Test FX, built with
  mingw-w64) and a mixed rack play at the declared latency, measured with an
  impulse. With the test plug-in, a latency change inside the reserve keeps
  the declared latency, a change above it falls back, a crash and a hang are
  replaced on the second bank, and an output without a rack stays
  bit-identical throughout. Over-limit shows are refused with the reason.
- Best path with a native rack (smoke runs, not the gate): `best_path
  --rack native:ZamComp` at 96 kHz and 32 frames on a private real-time
  dummy JACK server, 2 minutes: 96 frames handoff to handoff (1.000 ms) for
  all 120 impulses in both runs. One run had 2 rack misses (both replaced)
  and 1 underrun; the other had none. The first 8-hour P2 gate (target
  ≤ 2 ms, plan D7) failed on devbox: 1.000 ms for all 28 762 impulses, but
  3 rack misses and 64 underruns. Wake-ups up to 147 µs on the cores with
  the GPU, network and USB interrupts, and JACK threads on the plug-in core
  (fixed: the host keeps every thread off the plug-in cores). The gate is
  still to pass.
- MIDI from an ALSA virtual port, including reconnect, and feedback to a
  second virtual port; OSC over UDP, with feedback to subscribers. A MIDI
  map binding takes a 14-bit pitch bend as a fader, with feedback.
- Mackie Control (MCU) surfaces (unit tests of the surface state machine,
  no hardware run yet): a main unit and up to 3 XT extenders (32 motor
  faders) on their own port pairs, one bank across them; the master on
  the main unit; 14-bit pitch bend with touch, V-Pots (pan, trim, send to
  the selected mix), Mute (blinks under a group or solo in place), Solo
  on Cue A with Rude Solo, Select, Rec (off by default; optional source
  A/B for a channel with a B patch), Flip (the sends of the selected mix
  on the faders), banks and layers, the LCD, the two-digit and timecode
  displays, meters, scenes on the transport keys, soft keys on F1 to F8,
  the device query and the Logic Control handshake. Setup → Control → "Mackie
  Control surface" sets the units, their order and ports, and Rec. HUI is
  not supported.
- All 128 Tunnel inputs and outputs in a simulated system at 96 kHz, at
  the declared latency, with receive counters in telemetry.
- Redundancy with Tunnel protected flows in a simulated system
  (`protected_sim`, plan phase P5 in virtual time): two engines with the
  same show, a Tunnel master that is neither, two receivers that check
  every sample at 48 kHz. 0 missing samples at both receivers for a DSP
  halt with the process alive, the loss of the main's links and a kill of
  the main. Packet loss at one receiver moves both within 0.5 ms; a blocked
  report raises split mix after 1.003 s. After a takeover the backup takes
  edits and the old main follows; the return loses no edit. A cycle change
  of both engines causes no switch and plays 7.2 ms after T; a kill of the
  main during it switches 1.000 s after T. The outputs match sample for
  sample, so a cut adds no step (click size 0; the step at the cut is the
  signal's own, −21 to −26 dBFS for the test sines). See architecture
  section 8.8.
- AES67 in the show and the protocol: the AES67 clock source, receive and
  send streams with their validation, the AES67 capabilities, host report
  and telemetry round-trip through CBOR and match the schema. An engine
  without AES67 says why an AES67 show does not run.
- AES67 audio on Linux (`aes67_gstreamer`, in network namespaces on one
  host, 48 kHz, 2 channels, 1 ms packets): GStreamer sends L24 noise with a
  non-zero `mediaclk` offset, announced by SAP; Lambda subscribes it by its
  session name, passes it through a show at unity gain and sends it back.
  Every sample that Lambda sends is the GStreamer sample exactly the
  declared latency (144 frames: 1 ms block + 2 ms D) before it, and
  GStreamer depayloads Lambda's packets unchanged. Lambda's SAP
  announcement names the current grandmaster; Lambda deletes it at
  shutdown. This passes with Lambda as the PTP grandmaster and with
  `ptp4l -S` (priority1 100) as the grandmaster that Lambda follows. The
  host report gives the PTP state, grandmaster, found streams and stream
  states; telemetry gives the PTP offset and the receive counters. Lambda
  as master serves TAI; `ptp4l -S` served a timescale 37 s away, so the
  change from Lambda to ptp4l stepped the timeline and the streams started
  again.
- Stream rules (unit tests): range and overlap checks of found receives,
  rate and domain checks, and stable groups that avoid groups in use. The
  block thread follows the media clock (fake clock), and its block path
  does not allocate or free.
- A new Front of house show is silent (its channel faders start at off).
  With the fader of channel 1 at 0 dB it plays input 1 on outputs 1 and 2
  at the declared latency, 3 dB down from the centre pan (`engine_starter`,
  offline). Every starter validates for 0 to 64 inputs and outputs.
- The show library requests (list, save, save as, load, new, rename,
  delete) on the engine's store, and the refusals of the engine that
  follows. A running show that does not load moves aside and the newest
  autosave generation that loads runs in its place.
- The UI draws every screen and overlay without a window. On an empty show
  the mixer says "No main bus" and opens the add-bus form on Main. A new
  main bus gets the sends and the output patch, and new channels the next
  free inputs, each in one transaction.
- The insert row (headless, `tests/inserts.rs`): an IN button bypasses an
  FX in one click; a tile shows Disabled, Not running, Bypassed, Ready and
  a safe mark; the insert menu disables, copies, pastes an FX or its
  settings across strips, sets the recall safe and updates an FX in
  scenes; a drag moves, swaps or (with Alt) copies an FX, also between
  mixer columns; a strip step keeps the insert position. Not yet checked
  on a real screen or with touch.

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

Verified in a NixOS VM (`checks.x86_64-linux.appliance`, 5 November 2026):
the appliance service starts on a dummy JACK server at 32 frames, reports
ready to systemd, and `lambda-engine pair` prints a code for root and the
`lambda` user over the local socket; another user is refused, also with the
file modes opened. After a SIGSTOP, systemd reports a watchdog timeout and
restarts the engine. The data directory is on its own disk, and systemd runs
QEMU's hardware watchdog with a 30 s timeout. A remote client that pairs with
a code from the local socket is tested on loopback (`server_control`).

Checked on macOS on 10 November 2026, on a MacBook Pro (Apple Silicon,
10 performance cores, macOS 27.2), in the Nix dev shell:

- The workspace builds, clippy has no warnings, and `cargo test
  --workspace` passes: 796 tests, 4 ignored (the DNS-SD test; the byte
  comparison of the reference vectors, which is exact only on x86_64
  Linux, where on the Mac 15 of the 28 CBOR files differ in the last bits;
  and the 2 plug-in tests, which need the `plugins` shell). The
  golden render is bit-identical with 1, 2 and 8 workers and has its own
  macOS hash. `lambda-web` checks for `wasm32-unknown-unknown`.
- `devices` lists the Core Audio devices with their UID, channel counts,
  rates and block range (15 to 4096 frames for most devices). `midi` lists
  the CoreMIDI ports (IAC Driver buses, Network Session 1).
- `render`: Front of house with the fader of channel 1 at 0 dB plays a
  −12.04 dBFS sine on input 1 at −15.05 dBFS on outputs 1 and 2, 64 frames
  late. With the fader off the output is silent.
- A live session on the built-in speakers, with a silent show (Main only:
  no channel, no input), release build: the clock opened at 48 kHz with
  64-frame blocks; Core Audio reported an output latency of 798 frames. The
  DSP lead and its 8 helpers ran at real-time priority (the report gives no
  level on macOS). In 30 s: 0 deadline misses, 0 underruns, 0 xruns. The
  block size setting (`HostChange::Block` 128) started a new session at
  128 frames; 30 s more with 0 misses, 0 underruns and 0 xruns. The first
  start at each block size measured a cost table: about 10 s at 64 frames
  and 25 s at 128 frames (about 4 minutes at 64 frames in a debug build).
- `serve` ran 30 s with the same show in a new data directory, `pair`
  printed a code over the local socket, and SIGTERM stopped `serve` with
  exit code 0 in 0.13 s.

Checked on macOS on 10 November 2026, plug-in racks (same MacBook Pro;
Superposition `39f6b9e`; its helpers and the test plug-ins built by the
flake for aarch64-darwin; the linker's ad-hoc signature was enough):

- `plugins_paced` (no audio device: the offline engine with the real
  supervisor and workers, paced in real time at 128 frames and 48 kHz):
  the scan visits only the test folder (2 bundles, 2 classes). A native
  rack plays Lambda Test FX at the declared latency (256 frames, exact).
  A value reaches the worker. A state saved from the worker restores the
  plug-in. A crash and a hang each fall back to the dry signal at once,
  are counted, and a new worker plays wet audio again. The output without
  a rack stays exact. 2 tests; they passed in each of 9 runs.
- `best_path --rack "native:Lambda Test FX"` on BlackHole 64ch at
  48 kHz, release build, 60 s per block size, impulses at −40 dBFS on
  channels 61 to 63:

  | Block | Declared | Measured (60 impulses) | Rack misses, faults | Deadline misses | Underruns | Xruns |
  | --- | --- | --- | --- | --- | --- | --- |
  | 32 | 96 frames | 96 frames | 0, 0 | 0 | 0 | 1 |
  | 64 | 160 frames | 160 frames | 0, 0 | 0 | 0 | 1 |
  | 128 | 288 frames | 288 frames | 0, 0 | 0 | 0 | 0 |

  The rack window of these runs was almost a whole block (662, 1324 and
  2648 µs). Each run measured its own cost table first.
- Rack windows shorter than a block, with `best_path --rack-window US`:
  the cap counts a completion later than US after the publication as a
  miss, with the fallback and the replacement of a real miss. 60 s per
  step, the same show and device, while Judah's own Lambda app ran. The
  Mac was on battery from 11:51 at the latest (the power log); the
  32-frame steps before that may have been on AC power. "Clean" is no rack miss, fault or replacement, also at the start;
  every run had 0 deadline misses and 0 underruns.

  | Block | Clean windows | Not clean (misses in 60 s) |
  | --- | --- | --- |
  | 32 | whole block, 400, 333, 300, 200, 167, 150 µs | 100 µs (1), 75 µs (3), 50 µs (2, and 1 at start) |
  | 64 | whole block, 667, 400, 333, 300, 200, 150, 100 µs | 75 µs (3), 50 µs (3 at start); a 20 s run at 100 µs missed once at start |
  | 128 | whole block, 1333, 667, 400, 300, 200, 150 µs | 100 µs (1), 75 µs (3), 50 µs (3 at start) |
  | 256 | whole block, 2667, 1333, 400, 300, 200, 150 µs | 100 µs (3), 75 µs (3), 50 µs (3 at start) |

  The macOS qualification table sets each floor to twice the shortest
  clean window: 300 µs at 32, 64 and 128 frames. One more 60 s run at
  300 µs was clean at 32 and 128 frames; at 256 frames it had one miss, so
  256 is not qualified. The lid of the Mac closed twice during the sweep:
  the Mac slept during the 50 µs runs at 32 and 128 frames (and in the
  last second of the 75 µs run at 32 frames). The 50 µs run at 32 frames
  had 12 xruns. The other 75 and 50 µs runs show the same misses without
  a sleep.
- The case of the error report: the front-of-house starter show (8
  channels, 7 buses) with a compressor on Main insert 1 and Lambda Test FX
  on Main insert 2 at 64 frames (`best_path --show front-of-house`). The
  old floor (1320 µs) refused it; admission gave that rack a 650 µs window
  in one run. With the new table it is admitted, and with a 300 µs cap it
  ran 60 s with 0 rack misses, faults and replacements, 0 deadline misses,
  0 underruns and 1 xrun. One earlier try of this run was refused by the
  DSP budget (1.085 ms needed, 0.933 ms available): each run measures its
  own cost table, and that one measured higher costs.

Not checked for racks on macOS: ZamComp in a rack (it scans), runs longer
than 60 s, other plug-ins, other machines, runs on AC power for every block size, runs under
CPU load from another process, a real audio interface, the desktop app
with racks, block sizes 12 and 24, whether the xrun at the start of most
runs comes from the probe stream that `best_path` opens on the same
device, and whether a workgroup can span a worker process (Superposition
has no workgroup code).

Checked on Linux on 13 November 2026, values and states in a new worker
(`plugins_paced`, Superposition `39f6b9e`): before the fix, a worker that
replaced a crashed one played the test plug-in's default gain until a
value changed (first seen on macOS). The supervisor wrote the show's values
while the slot was off; Superposition sends such values at activation in a
process call with 0 frames, and the DPF plug-in does not apply them. Now it
writes them to the active slot, and the first real block delivers them.
After a crash and after a hang, the new worker plays the show's half gain
with no second write, and the output fades from the dry level to it with
no step. A state saved from a worker restores the plug-in in a new rack's
first worker and in the worker that replaces it after a crash. The show
keeps Crash and Hang at 1; the new worker gets them before its first
block, where the test plug-in ignores them, so it does not fail again
(since 14 November the test reads the new worker's own Crash and Hang
values, so it shows that the replacement restores them).
3 tests; they passed in each of 3 runs (about 12 s each, with other builds
running on the machine). Not checked on macOS since the fix: these tests,
and the best_path rack runs above.

Not checked on macOS: any audible audio or listening test, device inputs
and the microphone permission, a device that runs at another rate than the
show, a real interface at 96 kHz, membership of the device's audio
workgroup (the host report does not show it), the default data directory,
the desktop app and the web client in a browser.

Not done:

- The plan's hardware checks: a real interface at 96 kHz on a Mac and on
  Linux, measured round-trip latency, an 8-hour soak, published admitted
  load per machine.
- Tunnel on a real network (128 inputs and outputs from another host), and
  Tunnel on macOS.
- AES67 timing on this rig: without real-time priority (`RLIMIT_RTPRIO`
  0), the DSP lead runs at normal priority and misses some blocks. In 5 s,
  0.05 to 0.25 % of the samples are zeros (engine underruns; the AES67
  receive counters show no late or lost packets), and after a long stall
  the engine plays a few blocks late until it catches up. The strict variant
  of the test, which allows none of this, needs a machine with real-time
  priority and has not run.
- AES67 with real devices (plan phase A6): a third-party AES67 device and
  a Dante device in AES67 mode, on a real switch, with an 8-hour run. Not
  on macOS. Hardware timestamps for PTP.
- A Reset pairing control outside the pairing prompt.
- Control surfaces: a run on real Mackie Control hardware (X-Touch, MCU,
  iCON, an XT extender), HUI, and (N)RPN or 14-bit controller pairs in the
  MIDI map.
- Redundancy on a real Tunnel system (plan phase P5): two appliances on a
  real switch, a real kill -9 and power loss, Phonon and Observer firmware
  as receivers (the group rule runs only on the host-class CPU receiver
  today), a full plug-in show through a cycle change, the real session
  start time after a cycle change, and a client that reconnects to the
  backup. The simulated checks above stand in for them until then.
- The Windows plug-in VM (see its plan): the 8-hour measurement on
  isolated cores, an iLok-protected plug-in with its key, the NixOS units
  on a machine, the `windows-vm` rack times, the iLok key in the host
  report, and the editor button for a VM plug-in (its window opens on the
  VM screen). After the merge of `main`, `plugins_vm` has run only on a
  loaded machine: the rack ran in the VM, the VM screen and an upload
  worked, and the 10 s without a miss passed in 1 run of 5.
- macOS: AES67 and Tunnel, Windows plug-ins, a drag in a native `AppKit`
  control of a streamed editor (a click works), AU plug-ins, and the helpers
  inside an app bundle. Plug-in CPU on macOS:
  the workers share cores with the DSP pool, and the DSP budget does not
  count their time (architecture 5.1, "Not covered by the cost").
- Plug-in CPU of a plug-in with no measured cost is not counted, and a
  rack of more plug-ins gives no cost (its one time cannot be split).
- Distribution: a signed macOS app. The Linux tarball needs a new glibc
  (2.43); a build against an older glibc is not done.
- The appliance on its hardware (plan phase P3): the disk image, the BIOS and
  kernel profile values from P0, `sp5100_tco` on the chosen board, a forced
  hang that reboots the box, a show that plays after AC power returns, a
  desktop client that pairs through `lambda-engine pair` on the box, and the
  P0 soak on the box.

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
