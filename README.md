# Lambda

Lambda is a live audio mixer. It has two engines with one show model and one
control protocol:

- the **PC engine**, which runs on the CPU of a macOS or Linux machine, and
- the **Qubit role**, which runs on Qubit FPGA hardware. Its work stopped on
  5 November 2026; the PC engine is the main engine.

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
frames by default; `HostChange::Block` changes it, 1 to 1024 frames). Other apps that use the same device can be affected while Lambda
runs (not measured).

A show can also use more Core Audio devices at the same time, for example
an interface, the built-in microphone and a loopback device. The show's
device is the clock. The host setting `HostChange::Devices` turns the others
on. Core Audio joins them to the clock device and keeps them in time with it.
Their channels come after the clock device's channels, in the order of the
setting, each with the name `"<device name> <n>"`. Each device keeps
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
`lambda-engine calibrate` measures it again. The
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

Streams and the receive delay are part of the show (`Aes67Receive`,
`Aes67Send`):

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

Open `https://HOST:5190/` and accept the engine's self-signed certificate.
The client shows a demo show: it does not pair or control an engine yet
([docs/remote-control.md](docs/remote-control.md#web-client)). To serve it
on loopback only (no DNS-SD, no other interface), use the `web_serve`
example in `lambda-host`. To work on the client:

```sh
nix develop -c pnpm --dir web install --frozen-lockfile
nix develop -c pnpm --dir web dev     # a development server
nix develop -c pnpm --dir web check   # types, tests and the bundle
```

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

`lambda-engine --help` describes every command and option. In addition:

- `serve` saves most of its options in the data directory settings. The
  desktop accepts the same MIDI, Tunnel, AES67, worker and budget options.
- The default qualification rows (`--qualify`) are smoke-test values on
  Linux and the values measured on 10 November 2026 on macOS.
- A paired client changes most of these settings without SSH, with
  `HostRequest::Change`
  ([remote-control.md](docs/remote-control.md#host-settings)): the engine
  name, the MIDI inputs and outputs, the Tunnel and AES67 interfaces, AES67 master
  mode, the worker count, the budget and the block size of a local device
  (a JACK server keeps its own). Only `--data-dir`, `--port`, the
  redundancy role and the plug-in options need the command line. A change
  that the running clock uses starts a new session; the name shows on the
  network from the next start.
- Preamp drivers control the preamps of stage boxes from other makers
  ([docs/preamp-drivers.md](docs/preamp-drivers.md)). A driver is a
  package folder in `<data directory>/preamp-drivers/<name>/`: its
  `driver.json` and its program. The host finds a new folder within 2 s.
  A driver is off until the operator turns it on (`HostChange::DriverOn`),
  and it runs only while its files are as they were then. A driver is a
  program with the engine's rights: install only drivers that you trust.
  `tools/preamp-driver-example` is an example to install and try with no
  hardware ([its README](tools/preamp-driver-example/README.md)).
- To set up redundancy, pair the engines with `pair` and `pair-peer`, then
  run `protect` with no options on one engine and `protect --peer-endpoint
  ID` with that ID on the other. See
  [architecture section 8.8](docs/architecture.md#88-redundancy).
- The engine also calibrates by itself at the first start with a new rate,
  block size or pool size.
- On Linux, a device that `devices` lists is a JACK server.

**Plug-ins** (Linux and macOS) are installed on the machine, from the
console or over SSH; there is no remote installer in v1. On Linux, put
native VST3 bundles in `~/.vst3` of the engine's user (on the appliance,
`/var/lib/lambda/.vst3`), or in a folder of `VST3_PATH`. Run Windows
installers in the engine's Wine prefix, `<data directory>/plugins/wine`:
`WINEPREFIX=/var/lib/lambda/plugins/wine $SUPERPOSITION_WINE setup.exe` as
the engine's user. Then restart the engine, or send
`HostRequest::ScanPlugins`: running racks keep playing during that scan. Licence managers such as iLok may not run under Wine.

On an appliance with the Windows plug-in VM (`services.lambda-engine.pluginVm`),
Windows plug-ins that are installed in the VM run there. A client restarts
and resets the VM (`HostRequest::Vm`), shows its screen (`VmScreen`) and
runs an installer on it (`VmInstall`).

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
and the host report says why. There is no app bundle yet.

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
measured cost for it: `serve --plugin-costs REPORT` imports the report of a
check on this machine. The host also learns costs from the running engine;
they only warn. `HostRequest::ClearPluginCosts` clears stored costs. See
[architecture section 5.1](docs/architecture.md#51-plug-in-racks).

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
to build the show. `ShowRequest::New` makes a new show from one of four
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
are off by default. See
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
then shows a six-digit code in the terminal that
runs `lambda-engine serve` (only an interactive terminal; logs never contain
codes). Enter the code on the remote UI and connect again. The client then
keeps a token and pins the engine's certificate.

A `serve` without a terminal, such as a systemd service, makes no code for a
remote request. On the engine's machine, as the engine's user or root, run
`lambda-engine pair` (with the same `--data-dir`, if the service has one;
on the NixOS appliance, `sudo lambda-engine pair`). It prints a code that is
valid for five minutes. Then connect from the remote UI and enter it.

Five wrong codes lock pairing until the engine restarts. Saved tokens still work. Pair on a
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
and the host report says so until an operator dismisses it.
[Architecture section 8.6](docs/architecture.md#86-data-directory) lists the
layout.

## Qubit

The Qubit mixer role stopped at round 3 on 5 November 2026. Hardware
capacity and sizing live in the Qubit repository; do not keep another
capacity table in Lambda. The PC engine has no fixed capacity: it admits
each show against the active device, its measured DSP cost and structural
limits.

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
