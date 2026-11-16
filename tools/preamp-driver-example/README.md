# preamp-driver-example

An example Lambda preamp driver, written with `crates/lambda-preamp-driver`.
It controls no real box. It simulates one box in the shape of an Allen &
Heath DT, so that the driver contract (plan
`2026-11-16-lambda-preamp-driver-packages`, section 03) is tested against a
box of that shape:

- device ID `SIM-DT-0001`, 16 inputs, gain +5 to +60 dB in whole dB, pad,
  48 V, no high-pass filter, a pad settle time of 100 ms;
- one write carries gain, pad and 48 V together, and its reply is an echo of
  the write;
- a pad change mutes the input for 100 ms and a 48 V change for 2 s; during
  a mute a read shows the old record;
- the box keeps its own state; it has no boot number unless the setting
  `boot-number` gives it one;
- a second controller can change the box from outside the driver.

`tests/rules.rs` runs each rule of section 03 as a harness session with the
driver in the test process. `tests/program.rs` runs the program as the host
does.

## Install as a package

The package is `driver.json` and the program at `bin/preamp-driver-example`:

```sh
nix develop -c cargo build -p preamp-driver-example
mkdir -p <data directory>/preamp-drivers/example/bin
cp tools/preamp-driver-example/driver.json <data directory>/preamp-drivers/example/
cp target/debug/preamp-driver-example <data directory>/preamp-drivers/example/bin/
```

The manifest says `linux-x86_64`.

## Test switches

The switches are for host tests. They come from two places.

**Settings** (the text settings of the manifest, in the host hello):

| Key | Value | Effect |
| --- | --- | --- |
| `time-scale` | a whole number; empty: 1 | Every time of the driver and the box runs this many times faster than real time: the 2 s life of a set, the 1 s poll, the mutes. A host test uses the same scale. |
| `boot-number` | `on`, `off`; empty: off | `on`: the box has boot number 1, and each `reboot` adds 1. |

**The control file** `control` in the driver's state directory (from the host
hello). The driver reads it about once a second (driver time) and applies each
line that is new since the last read. A driver that starts skips the lines
that are there already, so a driver that the host starts again does not
apply a `stop` of the one before. Append lines; do not rewrite the file.

| Line | Effect |
| --- | --- |
| `set <input> gain <dB>` | The second controller sets a value: it reads the box and writes the whole record back, with the mutes of a write. |
| `set <input> pad on` / `off` | As above, for the pad. |
| `set <input> phantom on` / `off` | As above, for 48 V. |
| `reboot` | The box boots: every input +5 dB, pad in, 48 V off; the next boot number if it has one. |
| `away` / `back` | The box stops answering (its inputs read "does not answer") or answers again. |
| `bad range` | Reads report a gain of 80 dB, out of the offer. |
| `bad step` | Reads report the gain plus 0.5 dB, between two offered values. |
| `bad nan` | Reads report a gain that is not a number. |
| `bad offer` | Input 1 announces an offer whose gain step is not a number. |
| `bad off` | Reads report the box's values again, and input 1 its true offer. |
| `too-long` | The driver sends one message of 65 537 bytes, more than the limit. |
| `silent` | The driver sends nothing more; the process stays. |
| `stop` | The driver exits at once, with status 0. |

Bad values go to the host only: a write while they are on builds on the
box's own record.

**The write log** `writes` in the state directory. The driver appends one
line for each write that the box takes from it: the process ID, the Unix
time in ms, the input, the gain in dB, the pad and 48 V (1 or 0), for
example `4711 1763300000123 0 30 0 1`. The box itself starts at its first
state with each process: it keeps no state across a start of the driver.
