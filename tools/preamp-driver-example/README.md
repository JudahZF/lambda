# preamp-driver-example

An example Lambda preamp driver, written with `crates/lambda-preamp-driver`.
It is the worked case of the author's guide,
[docs/preamp-drivers.md](../../docs/preamp-drivers.md). The driver controls
no real box: it simulates one box in the shape of an Allen & Heath DT, so
that the contract is tested against a box of that shape (guide section 9).
`src/lib.rs` describes the box and implements the `Driver` trait over it.
Every input starts at +20 dB, pad out, 48 V off.

## 1. Build and install (guide sections 2.5 and 2.6)

A build in the Nix dev shell runs on the machine that built it, also on
NixOS. The package is `driver.json` and the program at
`bin/preamp-driver-example`. On another Linux platform, change `platform` in
`driver.json` (for example to `linux-aarch64`) before you turn the driver on.
This example uses a data directory of its own:

```sh
DATA=/tmp/lambda-try
nix develop -c cargo build -p preamp-driver-example
mkdir -p "$DATA/preamp-drivers/example/bin"
cp tools/preamp-driver-example/driver.json "$DATA/preamp-drivers/example/"
cp target/debug/preamp-driver-example "$DATA/preamp-drivers/example/bin/"
```

(With `CARGO_TARGET_DIR` set, the program is under that directory.)

## 2. Try it in Lambda (guide sections 2.7 and 2.8)

Start the desktop app on that data directory, with no `--fake-preamps`.
Run it under JACK (see "Audio on Linux" in the README), so that the engine
has inputs to link to:

```sh
LAMBDA_DATA_DIR=/tmp/lambda-try nix develop -c pw-jack cargo run -p lambda
```

`lambda-engine serve --data-dir /tmp/lambda-try` with a remote UI works the
same way.

Then turn the driver `example` on and link its input 1, as in guide
sections 2.7 and 2.8. Leave both settings empty. A gain change goes to the
box and reads back; the box takes 2 s to show a 48 V change.

Move the box as a second controller with the control file (section 3):

```sh
echo "set 0 gain 40" >> /tmp/lambda-try/preamp-driver-state/example/control
```

The owner reads +40 dB, and sends the show's gain back. `away` makes the
inputs read Offline; `stop` makes the driver stop, and the host starts it
again.

## 3. The test switches

The switches are for host tests. They come from three places.

**Settings** (the text settings of the manifest, in the host hello):

| Key | Value | Effect |
| --- | --- | --- |
| `time-scale` | a whole number; empty: 1 | Every time of the driver and the box runs this many times faster than real time: the 2 s life of a set, the 1 s poll, the mutes. A host test sets the host's driver times to the same scale (`HostConfig::driver_time_scale`); a host that runs at real time does not. |
| `boot-number` | `on`, `off`; empty: off | `on`: the box has boot number 1, and each `reboot` adds 1. |

**The control file** `control` in the driver's state directory (from the
host hello: `<data directory>/preamp-driver-state/example/control`). The
driver reads it about once a second (driver time) and applies each line
that is new since the last read. A driver that starts skips the lines that
are there already, so a driver that the host starts again does not apply a
`stop` of the one before. Append lines; do not rewrite the file.

| Line | Effect |
| --- | --- |
| `set <input> gain <dB>` | The second controller sets a value: it reads the box and writes the whole record back, with the mutes of a write. `<input>` is 0-based. |
| `set <input> pad on` / `off` | As above, for the pad. |
| `set <input> phantom on` / `off` | As above, for 48 V. |
| `reboot` | The box boots: every input +5 dB, pad in, 48 V off; the next boot number if it has one. |
| `away` / `back` | The box stops answering (its inputs read "does not answer") or answers again. |
| `bad range` | Reads report a gain of 80 dB, out of the offer. |
| `bad step` | Reads report the gain plus 0.5 dB, between two offered values. |
| `bad nan` | Reads report a gain that is not a number. |
| `bad offer` | Input 1 announces an offer whose gain step is not a number. |
| `bad off` | Reads report the box's values again, and input 1 its true offer. |
| `boxes <N>` | The driver also gives N extra boxes of one input each, whose device IDs are new for each process (`SIM-<process ID>-<index>`): a faulty driver. An extra box reads +20 dB, pad out, 48 V off, and takes no write. |
| `too-long` | The driver sends one message of 65 537 bytes, more than the limit. |
| `silent` | The driver sends nothing more; the process stays. |
| `stop` | The driver exits at once, with status 0. |

Bad values go to the host only: a write while they are on builds on the
box's own record.

**The stay file** `test-stay-on-close` in the program's working
directory. The program looks for it once, at start. With it, the program
does not exit when its input closes, so only a kill ends it: a test that
the host stops and reaps every process. The host runs the program from a
run copy of the package, so a test puts the file in the package folder,
and each start copies it.

**The write log** `writes` in the state directory. The driver appends one
line for each write that the box takes from it: the process ID, the Unix
time in ms, the input, the gain in dB, the pad and 48 V (1 or 0), for
example `4711 1763300000123 0 30 0 1`. The box itself starts at its first
state with each process: it keeps no state across a start of the driver.

## 4. The tests (guide section 7)

`tests/rules.rs` and `tests/program.rs` are the cases of the guide.
`tests/host.rs` and `tests/host_remote.rs` install the program as
packages of a test's data directory and run it under the real host and a
remote client: confirmation by `done`, the order and the pad's settle
time (also for a value that replaces one that waits), phantom,
ownership, a stop and its back-off, a start that the host abandons, the
run copy and a changed package, silence, limits (also the 64 boxes
across restarts), bad offers and values, a move to a spare, and several
backends in one host. Only this crate's tests get the program's path from Cargo
(`CARGO_BIN_EXE_preamp-driver-example`), so they live here.

```sh
nix develop -c cargo test -p preamp-driver-example
```
