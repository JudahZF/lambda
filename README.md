# Lambda

Lambda is a live audio mixer. It has two engines with one show model and one
control protocol:

- the **PC engine**, which runs on the CPU of a macOS or Linux machine, and
- the **Qubit role**, which runs on Qubit FPGA hardware.

This repository contains the PC engine, its host, the operator UI, the
desktop app and the headless engine. The same UI controls any Lambda engine
through the control protocol.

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
(`setcap cap_net_bind_service=ep`; in a package, also `lambda-engine-v3`
beside it), or run it where these ports are free to bind. PTP uses software
timestamps.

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
lock, a refused typed value and the recovery banner) for a 1080p console
screen at a display scale of 100 % and of 85 % (`1080p-100`, `1080p-85`):
`nix develop -c cargo run --release -p lambda-screens -- [OUT_DIR]
[FILTER] [SIZES]` (default `target/screens`; FILTER keeps the pictures or
variants whose name holds it; SIZES keeps the variants named in a
comma-separated list). Do not commit the pictures.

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

To measure what an operator waits for when plug-ins load and change (the
scan, the load of N racks, the live parameter list, value writes, a state
save, the editor window), run the `plugin_control` example of
`lambda-host` on a folder of plug-ins; its head comment has the options:

```sh
nix develop .#plugins -c cargo run --release -p lambda-host \
    --example plugin_control -- $LAMBDA_TEST_VST3 --racks 8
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
inputs.lambda.url = "github:JudahZF/lambda";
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

## Qubit

With a Qubit engine, the UI runs on a separate device. The Qubit 2 target is
Z7020 at 96 kHz with 128×128 network audio over Tunnel and no local audio
I/O; AES67 devices connect through the Qubit IO role. Hardware figures are
planning estimates. Hardware capacity and sizing live in the Qubit
repository; do not keep another capacity table in Lambda. The PC engine
has no fixed capacity: it admits each show against the active device, its
measured DSP cost and structural limits.

## Commercial license and support

Lambda is free under the AGPLv3, also for paid shows and installations. These
are available for a fee, by agreement:

- **Commercial license**: use Lambda in a closed-source product, appliance or
  service without the conditions of the AGPLv3.
  [COMMERCIAL_LICENSE.md](COMMERCIAL_LICENSE.md) says when you need one.
- **Turnkey appliance**: Lambda set up as an appliance on your hardware. The
  [appliance module and tarball](#linux-appliance-and-tarball) themselves are
  free under the AGPLv3.
- **Support and engineering**: a support agreement, or custom engineering
  work on Lambda.

There is no price list. Write to **judah@judahfuller.com** with your product
or installation, the parts of Lambda that you plan to use, and your timeline.

For bugs and questions, open an
[issue](https://github.com/JudahZF/lambda/issues). Issues have no guaranteed
response time.

## License

- **Core engine, host, desktop app, headless engine, web UI, and NixOS
  appliance module**: dual-licensed under **GNU AGPLv3** ([LICENSE](LICENSE))
  or a **Commercial License** ([COMMERCIAL_LICENSE.md](COMMERCIAL_LICENSE.md)).
- **Protocol, model, catalogue, client, preamp driver SDK, and specs**:
  **MIT** ([LICENSE-MIT](LICENSE-MIT)).

See [TRADEMARKS.md](TRADEMARKS.md) for trademark policy and
[CONTRIBUTING.md](CONTRIBUTING.md) for contribution guidelines.
