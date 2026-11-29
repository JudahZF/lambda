# Preamp drivers: the author's guide and the contract

A preamp driver lets Lambda control the preamps of a family of stage boxes
with no change to Lambda. This document tells you how to write, package,
install and test a driver. It is also the contract between a driver and the
host. The schema of every message and of the manifest is
[`spec/preamp-driver.cddl`](../spec/preamp-driver.cddl). The crate for
driver authors is [`crates/lambda-preamp-driver`](../crates/lambda-preamp-driver).
The worked case in this repository is
[`tools/preamp-driver-example`](../tools/preamp-driver-example/README.md).
The design is in plan `2026-11-16-lambda-preamp-driver-packages`
([plans](../plans/2026-11-16-lambda-preamp-driver-packages-plan.html)), and
the host side is in [architecture section 8.10](architecture.md#810-remote-preamps).

## 1. What a driver is

- A driver is a program in a folder (a package). The host starts it and
  talks to it over its standard input and output.
- A driver only translates. It finds its boxes, reads an input, and writes
  one value when the host tells it to. It reports what it read.
- The host keeps every safety rule: who owns an input, when phantom power
  may switch, the order of changes, range checks and retries.
- A driver is native code with the rights of the engine's user, as a VST
  plug-in is. There is no sandbox. The operator turns a driver on in
  Setup, and the switch holds only for the exact files of the package.
- A driver is not part of the engine. When it fails, the engine and the
  audio do not stop; the host starts the driver again.

## 2. A worked example: from the first line to an installed driver

This example is a driver for the "Acme SB8", an imaginary stage box. The
SB8 has 8 inputs and a text protocol on a TCP port. Each command is one
line, and the box answers each with one line:

| Command | Answer |
| --- | --- |
| `SERIAL?` | The serial number, for example `SB8-0042`. It never changes. |
| `NAME?` | The name that the user gave the box, for example `Stage left`. |
| `BOOT?` | A number that goes up by 1 each time the box starts. |
| `GET <input>` | `<gain dB> <pad 0/1> <48 V 0/1>`, for example `30 0 1`. |
| `SET <input> <gain dB> <pad 0/1> <48 V 0/1>` | `OK`. The box writes the whole record. |

Gain is 0 to 60 dB in 3 dB steps. A pad change takes 50 ms to settle. A
48 V change mutes the input for 1.5 s. During a mute, `GET` gives the old
record.

### 2.1 The crate

Make a new binary crate. In this repository, put it under `tools/` and add
it to the workspace members. Outside this repository, depend on the crate
by git, at a fixed commit:

```toml
[package]
name = "acme-sb8-driver"
version = "0.1.0"
edition = "2024"

[dependencies]
lambda-preamp-driver = { git = "ssh://git@origin.cursor.com/judahzf/lamda.git", rev = "<commit>" }
```

The crate depends on no other Lambda crate. It gives you the message
types, the [`Driver`] trait, [`run`] for `main`, and a test harness.

### 2.2 The trait

A driver implements three functions of the [`Driver`] trait: `devices`,
`read` and `write`. Three more have defaults: `read_all` (not supported),
`boot` (no boot number) and `clock` (real time). The crate calls them from
one thread. It owns the
order of reads and writes, the checks before a write and every message
(section 3).

```rust
//! A preamp driver for the Acme SB8: 8 inputs, a text protocol on TCP.

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::ExitCode;
use std::time::Duration;

use lambda_preamp_driver::{Device, Driver, Found, GainSpan, HostHello, Input, Offer, Value, Values};

/// The package name, as in `driver.json`.
const NAME: &str = "acme-sb8";
const INPUTS: u16 = 8;
/// The longest wait for the box. Keep reads fast (section 3.2).
const TIMEOUT: Duration = Duration::from_millis(200);

/// The TCP link to one box.
struct Link {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
}

impl Link {
    fn open(address: SocketAddr) -> Result<Self, String> {
        let stream = TcpStream::connect_timeout(&address, TIMEOUT).map_err(|e| e.to_string())?;
        stream.set_read_timeout(Some(TIMEOUT)).map_err(|e| e.to_string())?;
        stream.set_write_timeout(Some(TIMEOUT)).map_err(|e| e.to_string())?;
        let writer = stream.try_clone().map_err(|e| e.to_string())?;
        Ok(Self { reader: BufReader::new(stream), writer })
    }

    /// Sends one command and reads one answer.
    fn ask(&mut self, command: &str) -> Result<String, String> {
        writeln!(self.writer, "{command}").map_err(|e| e.to_string())?;
        let mut line = String::new();
        match self.reader.read_line(&mut line) {
            Ok(0) => Err("the box closed the link".into()),
            Ok(_) => Ok(line.trim().to_owned()),
            Err(error) => Err(error.to_string()),
        }
    }
}

pub struct AcmeDriver {
    address: SocketAddr,
    link: Option<Link>,
}

impl AcmeDriver {
    /// Makes the driver from the host's hello: the setting `address`.
    pub fn from_hello(hello: &HostHello) -> Result<Self, String> {
        let text = hello.setting("address").unwrap_or("");
        let address = text.parse().map_err(|_| format!("address {text:?} is not IP:port"))?;
        Ok(Self { address, link: None })
    }

    /// Asks the box. A link that fails is opened again on the next ask.
    fn ask(&mut self, command: &str) -> Result<String, String> {
        let mut link = match self.link.take() {
            Some(link) => link,
            None => Link::open(self.address)?,
        };
        let answer = link.ask(command)?;
        self.link = Some(link);
        Ok(answer)
    }
}

/// `<gain> <pad> <48 V>`, as `GET` answers.
fn parse(answer: &str) -> Result<Values, String> {
    let words: Vec<&str> = answer.split_whitespace().collect();
    let [gain, pad, phantom] = words.as_slice() else {
        return Err(format!("the box answered {answer:?}"));
    };
    Ok(Values {
        gain_db: gain.parse().map_err(|_| format!("gain {gain:?}"))?,
        pad: *pad == "1",
        phantom: *phantom == "1",
        high_pass_hz: None,
    })
}

impl Driver for AcmeDriver {
    fn devices(&mut self) -> Vec<Found> {
        // The serial number is the identity. The name is for display only.
        let Ok(serial) = self.ask("SERIAL?") else {
            return Vec::new();
        };
        let name = self.ask("NAME?").unwrap_or_else(|_| serial.clone());
        let offer = Offer {
            gain: vec![GainSpan { min: 0.0, max: 60.0, step: 3.0 }],
            pad: true,
            phantom: true,
            high_pass: None,
            pad_settle_ms: 50,
        };
        let inputs = (0..INPUTS)
            .map(|number| Input { number, name: format!("Mic {}", number + 1), offer: offer.clone() })
            .collect();
        vec![Found {
            device: Device { id: serial, name, inputs },
            // A 48 V change mutes for 1.5 s: the longest mute of the box.
            longest_mute: Duration::from_millis(1500),
        }]
    }

    fn read(&mut self, _device: &str, input: u16) -> Result<Values, String> {
        parse(&self.ask(&format!("GET {input}"))?)
    }

    fn write(&mut self, _device: &str, input: u16, value: Value, read: &Values) -> Result<(), String> {
        // The SB8 writes the whole record: every other field as the read gave it.
        let record = read.with(value);
        let command = format!(
            "SET {input} {} {} {}",
            record.gain_db,
            u8::from(record.pad),
            u8::from(record.phantom)
        );
        // "OK" is an echo, not a state. The crate reads the input again.
        match self.ask(&command)?.as_str() {
            "OK" => Ok(()),
            answer => Err(format!("the box answered {answer:?}")),
        }
    }

    fn boot(&mut self, _device: &str) -> Option<u64> {
        self.ask("BOOT?").ok()?.parse().ok()
    }
}
```

This driver knows one box: the one at its `address` setting. A driver for
many boxes finds them (for example by discovery on the network) and uses
the `device` argument of `read` and `write` to pick one.

What each function must do:

- `devices` gives every box that the driver finds now, with its inputs and
  what each input offers ([`Offer`]). The crate asks about once a second.
  A box that was found once stays known: when `devices` no longer gives
  it, its reads fail and its inputs read "does not answer". `longest_mute`
  is the longest time that the box mutes an input after a write.
- `read` reads one input from the box. It returns an error when the box
  does not answer; the crate then reports the input as "does not answer".
- `read_all` is optional. Implement it for a box that answers one request
  with all its inputs (a DT's "get all", section 9): it returns
  `Some(Ok(...))` with the number and the values of each input, or
  `Some(Err(...))` when the box does not answer. The crate then reads a
  box in one request for its periodic reads, not in one request for each
  input. It still reads with `read` just before a write, and it reads with
  `read` an input that the answer leaves out. The default returns `None`:
  the crate reads input by input. The SB8 has no such command, so this
  driver keeps the default.
- `write` writes one value. `read` is what `Driver::read` gave for this
  input just before. A box that writes a whole record sends
  `read.with(value)`. Do not retry: the host does.
- `boot` gives the box's boot number, read from the box, or `None` when the
  box has none.

### 2.3 `main`

```rust
fn main() -> ExitCode {
    lambda_preamp_driver::run(NAME, env!("CARGO_PKG_VERSION"), AcmeDriver::from_hello)
}
```

[`run`] serves the host until the driver's standard input closes. It reads
the host's hello, answers with the driver's hello, then calls your `make`
function (here `AcmeDriver::from_hello`) with the hello: the settings and
the state directory. When `make` returns an error, `run` writes it to
standard error and the program exits with a failure. The engine's log then
has the line `preamp driver acme-sb8: acme-sb8: the driver could not
start: <your text>`. Setup shows the driver as stopped ("the driver
exited …"), and the host starts it again after its back-off (section 6).

When the host's hello does not list the crate's protocol number (1), `run`
answers with the driver's hello, writes `acme-sb8: the host supports
protocols [...], and this driver speaks protocol 1` to standard error and
exits with a failure. It does this before it calls `make`, so the driver
writes to no box.

### 2.4 The manifest

Put `driver.json` beside the program in the package folder:

```json
{
  "name": "acme-sb8",
  "title": "Acme SB8",
  "version": "0.1.0",
  "protocol": 1,
  "platform": "linux-x86_64",
  "run": "bin/acme-sb8-driver",
  "settings": [
    { "key": "address", "title": "Box address (IP:port)" }
  ]
}
```

Section 4 gives every field.

### 2.5 Build

```sh
cargo build --release -p acme-sb8-driver
```

The program must run on the engine's machine as it is, from a copy of its
folder:

- A program for one platform only. The manifest names it (section 4).
- On NixOS a program that a normal Linux build makes does not run: it
  looks for its dynamic loader and libraries in places that NixOS does not
  have. Build it static (for example for the target
  `x86_64-unknown-linux-musl`), or build it with Nix so that its store
  paths are on the machine.
- The host runs the program from a run copy of the package (section 6),
  and the copy is its working directory. The program may load the other
  files of its package by a path relative to its working directory or to
  its own program file. The host refuses a link that leaves the folder.
  It copies a link as it is, so use relative links: an absolute link in
  the copy names the original folder, which is outside the copy, and the
  start fails.

### 2.6 Install

A package is a folder `<data directory>/preamp-drivers/<name>/`. The folder
name is the package name and must equal `name` in the manifest. The data
directory is `~/.local/share/lambda` on Linux and
`~/Library/Application Support/uk.co.Quanta-Systems.Lambda` on macOS;
`LAMBDA_DATA_DIR` or `--data-dir` changes it. On the NixOS appliance it is
`/var/lib/lambda`, and the `lambda` user must be able to read the folder
and run the program.

```sh
DATA=~/.local/share/lambda
mkdir -p "$DATA/preamp-drivers/acme-sb8/bin"
cp driver.json "$DATA/preamp-drivers/acme-sb8/"
cp target/release/acme-sb8-driver "$DATA/preamp-drivers/acme-sb8/bin/"
```

The host lists the packages again every 2 s. You do not restart the
engine. To remove a driver, delete its folder.

### 2.7 Turn it on in Setup

On the Setup screen, "Preamp drivers" (in the Audio section) lists each
installed package:

1. The row shows the title, the name and the version (`Acme SB8`,
   `acme-sb8 0.1.0`) and the state `Off`.
2. Under it is one text field for each setting of the manifest, labelled
   with its title: `Box address (IP:port)`. Type the value and press Enter.
   The host stores it (`HostChange::DriverSetting`).
3. Click "Turn on", then "Confirm turn on" (`HostChange::DriverOn`). The
   first click arms this driver in its state now. If its state changes
   before the second click, the arm goes, and you click "Turn on" again.
4. The host takes the hash of the package files as they are now, on a
   worker thread. Meanwhile the state is `Starting`. Then the driver
   starts, and the state goes to `Running`.

If the hash fails (section 4), the driver stays off and reads `Stopped`,
with "it was not turned on: <reason>". It has "Turn on" again, not
"Start again". A driver whose package cannot run
here reads "Cannot run", with the reason, and its "Turn on" is off. A driver that is on and stopped reads `Stopped`,
with the reason, and has "Start again".

### 2.8 Link a preamp to its engine input

A driver does not know where the box's audio enters the engine. The
operator tells the show:

1. Setup, Audio, "Audio and I/O", "Preamps" lists each input of the box:
   `Acme SB8 · Stage left · Mic 1`.
2. Turn "Owner" on for the inputs that this engine controls
   (`HostChange::PreampOwner`). Without an owner the host changes nothing.
3. Click "Add to show". The show gets a preamp with the box's true values,
   so nothing moves.
4. The preamp reads "Feeds  Not linked" and "Link it to the input that
   carries its audio." Open the picker and click the engine input that
   carries Mic 1, for example `In 1` (`Edit::SetPreampLink`). An input can
   be in one link only.

A driver that knows the network's routing gives each input a route: the
local audio device and the channel that carry its audio. While that device
is the show's clock device, the host does steps 2 to 4 itself: it adds the
preamp with the box's true values, links it to that channel's engine input
and makes this engine its owner. It acts when a route is new or changes,
so an operator may undo the link or the ownership. It leaves an input that
another preamp links already.

The channel strip of that input now has the preamp part: gain, pad, 48 V.
The owner pushes the show's gain and pad to the box. Phantom power changes
only with the held press of the operator. "Move to…" moves a preamp to
another input, for example of a spare box (section 6).

## 3. The rules for a driver

### 3.1 What the crate does for you

If you use [`run`], the crate makes these rules true. You cannot turn them
off. Each rule has its reason.

| Rule | Why |
| --- | --- |
| The crate writes to a box only as the answer to a Set, and only the value in that Set. | A driver that "syncs" a box at start, or the driver of the engine that follows, would change levels with no operator action. |
| No write before the first `InControl` that is true. Each `InControl`, also a repeated one, voids every Set that is not written yet. | The engine that follows must not write. A Set must not outlive a change of role or of ownership. |
| The host's hello must list protocol 1. If it does not, the crate answers with the driver's hello, writes the reason to standard error and exits with a failure, before it calls `make`. | A driver that does not share the host's protocol writes to no box. |
| The crate reads standard input on its own thread. That thread applies each message at the moment that it decodes it, under one lock: the role, the void of an `InControl`, a new Set with its arrival time, and the replacement of an older Set. A Set that is not written is void 2 s after it arrived (`SET_LIFE`). | A busy driver cannot make an old Set look new, and the check before a write sees every message that the crate has read. |
| A newer Set for the same input and kind of value replaces one that waits. | "48 V on" that waits, then "48 V off", must leave the box off. |
| The Sets of one input go one after the other. After a write, the next write for that input waits for a read that shows the written value, or for more than the box's longest mute (plus 250 ms, `MUTE_MARGIN`) after the write. The 2 s life does not end this wait. | Two whole-record writes that overlap undo each other: "48 V off", then a gain write built from a read that still shows 48 V on. A box can show the old record until its mute ends. |
| After the driver starts, no write to a box until more than its longest mute (plus 250 ms) has passed. | A driver that starts again does not know that a write of the old process still mutes. It would read the old record and write 48 V back. |
| Each write comes after a read of the input with `Driver::read`, made just before it. The check before the write (in control, not voided, not replaced, not expired) and the write itself hold the same lock as the input thread. The limit that remains: a message that is still in the pipe (sent by the host, not read yet) is not in the check. | A write builds on the box's own record. A role change or a newer Set that the crate has read stops the write, also one that arrived during the read. |
| Each input of a state carries `done`: the newest Set number for that input such that every Set for it up to that number is over. A Set is over when it was written and a read then showed its value (or its turn ended after the box's longest mute), or when it was dropped: replaced, expired or voided. `done` is taken at the same moment as the read of the values. The crate reads the input of an expired Set again at once. | During a mute a box still shows its old record, so a state that happens to show the wanted value does not prove that the Set landed. The host confirms a value only from a state whose `done` reaches its Set (section 6). |
| A state comes only from `Driver::read` or `Driver::read_all`, sent at once after each write, and the crate does not wait for the box to settle. | The host counts a value as set only from a state. A driver that waited would get the value again, because the host retries after 1 s. The offer gives the pad's settle time, and the host waits for it. |
| A Device message when a box is found or changes. A state of each input within 1 s of its announcement and then about every second (`POLL_EVERY`). These periodic reads use `Driver::read_all` when the driver has it. "Does not answer" when a read fails. | The host shows an input as Offline after 10 s with no state, so a driver that hangs cannot show old values as live. |
| The empty state about every second while the driver knows no box. | A driver that sends nothing for 10 s is stopped. A driver that waits for its box is not silent. |
| A Set for an input that the driver did not announce is dropped, with a line on standard error. A box that breaks a limit (section 5.4) is left out, with a line on standard error. | The host sends Sets only for announced inputs. |

### 3.2 What you must do

The crate cannot check these. A driver that breaks one can harm equipment
or hearing.

| Rule | Why |
| --- | --- |
| `read` and `read_all` read the box. They never answer from the driver's own copy of a Set, from a cache, or from the echo of a write. | The host counts a value as set only from a state. Many boxes echo a write before it is in effect. |
| For a box that writes a whole record, `write` sends `read.with(value)`: every other field exactly as the read just before gave it. | A stale copy would switch 48 V on again after someone switched it off at the box. Two controllers that write in the same instant can still collide: a box that writes a whole record cannot arbitrate. |
| The device ID comes from the hardware: a serial number or a MAC address. It does not change when the box is renamed. The name is for display. | The show names a box by its device ID. With the name as the ID, a rename orphans every preamp of the box, and two boxes that swap names swap their values. |
| A boot number comes from the box. A box without one gives `None`. Never count the driver's own starts. | The host switches phantom power again by itself only after a box boots, and only with a boot number. A driver that starts again is not a box that booted. |
| `longest_mute` is longer than any mute of the box after a write. | The crate holds the next write of an input, and every write after a start, for that time. A time that is too short lets a write build on an old record. |
| `pad_settle_ms` in the offer is the time that a pad change takes to settle. | The host waits that time after a pad change before it sends a change that raises the level. |
| Each `read` and `write` returns in well under a second, also when the box is gone: use timeouts. All reads of one pass end well within 5 s. | The crate reads every input once a second from one thread. A slow pass delays every state, and the host shows the inputs Offline after 10 s. |
| Exit within 1 s when standard input closes. [`run`] does this when your functions return. | The host closes the input to stop a driver, waits 1 s, then kills it. |
| Do not write into the package folder or into the working directory. Use the state directory of the hello (`HostHello::state_dir`). The working directory is the run copy of the package, so a relative path writes into the copy. | The host removes the run copy at the next start, so a file written there is lost. A file that changes in the package folder changes its hash: the driver is off at its next start until the operator turns it on again. |
| Write diagnostics to standard error, one line each. Never write to standard output. | Standard output carries the messages. Standard error goes to the engine's log, with the driver's name, a line at most 512 bytes. |

## 4. The package and the manifest

A package is a folder of `<data directory>/preamp-drivers/`. It holds
`driver.json` (a regular file of at most 64 KiB) and the program. All its
files together are at most 128 MiB. The host lists at most 64 packages,
by name. A worker thread lists the packages, reads their manifests and
makes their hashes, so the control loop does not scan, read or hash a
package.

| Field | Content |
| --- | --- |
| `name` | The identity: 1 to 32 bytes of lower-case letters, digits and hyphens. It must equal the folder name. The show names a driver by it. |
| `title` | The display name: 1 to 128 bytes. |
| `version` | 1 to 128 bytes, for display. |
| `protocol` | The protocol number of the driver: `1`. |
| `platform` | `linux-x86_64`, `linux-aarch64`, `macos-aarch64` or `macos-x86_64`: the platform of the program. A package holds native code for one platform. |
| `run` | The program, a relative path inside the folder, for example `bin/acme-sb8-driver`. An absolute path, `..` or a link that leaves the folder is refused. |
| `settings` | Optional. At most 16 text settings, each `{ "key": ..., "title": ... }`. The key has 1 to 128 bytes and comes once. The title (at most 128 bytes) labels its field in Setup. |

The host ignores a key that it does not know.

**Settings.** A setting is a text value that the driver needs before it can
find its boxes, for example an address or a network interface. The host
stores the values (`HostChange::DriverSetting`, at most 128 bytes each).
The hello gives every setting of the manifest, in its order; a setting
with no stored value comes as empty text. A new value starts a running
driver again. The host keeps a stored value whose key the manifest no
longer lists; Setup shows it labelled with its key.

**The hash.** When the operator turns a driver on (`HostChange::DriverOn`),
the host takes the SHA-256 of the package: every entry of the folder in the
order of its relative path, a file as its path and its contents, a link as
its path and the path that it names. The worker makes the hash; the
driver reads `Starting` until it is done. The host then stores the hash in
the `drivers` file of the data directory.

**The run copy.** At each start, also a start after a fault, the host
removes the older run copy and copies the package to a new folder under
`<data directory>/preamp-driver-run/<name>/`. It hashes the copy, compares
that hash with the hash that the operator approved, and runs the program
of the copy. So what runs is exactly what was hashed, also when an update
replaces the program between the hash and the start. The copy guards
against a package that changes under a running system. It does not guard
against another program with the engine's rights, which can change the
copy too.

**What turns a driver off, or keeps it off:**

- The operator turns it off, or the folder goes.
- A file of the package changes, comes or goes: at the next start the
  driver is off with the state `Changed`, until the operator turns it on
  again. This is also true when the files later return to how they were.
- The package cannot run here (state `Unusable`, with the reason): the
  manifest does not read or breaks a rule (also a `driver.json` that is
  not a regular file or is larger than 64 KiB), it names another platform,
  or its protocol is not 1.
- The hash fails: a link leaves the folder, an entry is not a file, a link
  or a folder, a file changes while the host reads it, the package has
  more than 10 000 files, or its files are larger than 128 MiB together.
  When the operator turns the driver on, it stays off and reads `Stopped`
  with "it was not turned on: <reason>". At a start, the start fails with
  the reason, as a driver that stopped, and the back-off follows.

## 5. The messages

### 5.1 Framing

Each message is a 4-byte big-endian length, then that many bytes of one
CBOR map: `{ 0 => kind, 1 => body }`. A message is at most 65 536 bytes
(64 KiB) after the length. A longer message, or bytes that are not one
CBOR map with a kind, lose the framing: the reader stops. The host stops
the driver with the reason; the crate ends the driver with a failure.

### 5.2 Messages

Kinds 0 to 2 go from the host to the driver, kinds 3 to 5 from the driver
to the host. The CDDL rule of each body is in
[`spec/preamp-driver.cddl`](../spec/preamp-driver.cddl).

| Kind | Name | From | Body (key: content) | Crate type |
| --- | --- | --- | --- | --- |
| 0 | Hello | host | 0: the protocol numbers that the host supports (`[1]`). 1: the settings, `[key, value]` pairs, in the manifest's order. 2: the state directory, `<data directory>/preamp-driver-state/<name>/`. | `HostHello` |
| 1 | InControl | host | 0: true on the engine in control, false on the engine that follows. | `HostMessage::InControl` |
| 2 | Set | host | 0: the device ID. 1: the input. 2: the value: `[0, gain dB]`, `[1, pad]`, `[2, 48 V]` or `[3, high-pass Hz]` (`[3]`: off). 3: the Set's number, which rises with each Set that the host sends to the driver (absent: a host that does not number). | `Set`, `Value` |
| 3 | Hello | driver | 0: the protocol number of the driver (1). 1: the name. 2: the version. | `DriverHello` |
| 4 | Device | driver | 0: the device ID (1 to 128 bytes, from the hardware). 1: the display name. 2: the inputs, at most 128. Each input: 0: its 0-based number; 1: its display name; 2: its offer; 3: its route, where its audio enters this machine (0: the local audio device, the Core Audio UID or JACK server name; 1: its 0-based input channel), absent if the driver does not know. | `Device`, `Input`, `Route` |
| 5 | State | driver | 0: the device ID. 1: one or more inputs, each 0: the number, 1: its values (absent: it does not answer), 2: `done`, the newest Set number for the input that is over (0: no numbered Set arrived; absent: a driver that does not number). 2: the box's boot number (absent: it has none). The empty state has no key 0, an empty list and no key 2. | `State`, `InputState` |

An offer (`Offer`): 0: the gain spans, ascending, at most 8, each `[min,
max, step]` in dB (`min == max` is one value; empty: no gain control); 1:
a pad; 2: phantom power; 3: the high-pass range `[min Hz, max Hz]`
(absent: no filter); 4: the settle time of a pad change in ms (absent: 0).

Values (`Values`): 0: the gain in dB; 1: the pad in; 2: phantom power on;
3: the high-pass frequency in Hz (absent: off; a null counts as absent).

The order of a session:

1. The host starts the program and sends Hello, then InControl with its
   role.
2. The driver answers with its Hello. The host stops a driver whose hello
   gives a protocol other than 1. The name in the driver's hello goes to
   the log only: the package name is the identity.
3. The driver sends a Device for each box, and States.
4. The host sends a Set only for an input that this engine owns, and only
   on the engine in control. It sends InControl again when the role
   changes, and with the role as it is when the owned inputs of this
   driver change.
5. The host closes the driver's standard input to stop it.

### 5.3 Compatibility

- Both sides ignore a message kind and a map key that they do not know. A
  later addition does not break an installed driver. The CDDL says this
  with `* uint => any` in each map.
- A message of a known kind whose body does not match the schema is
  dropped. The framing holds. The host counts it in the driver's
  `dropped`; the crate writes a line to standard error.
- The protocol number changes only for a change that is not an addition.
  This host supports protocol 1 only. A package whose manifest gives
  another number cannot run here ("the driver speaks protocol N, and this
  host supports 1"). A driver of this crate that gets a host hello without
  its protocol number ends before it makes the driver (section 2.3).
- The Set's number (key 3) and an input's `done` (key 2) are an addition
  to protocol 1. A driver built with a crate from before them sends no
  `done`. Its states never confirm a value that the host set: the value
  stays "not confirmed" and is sent again with the back-off, and an
  operator's phantom action lapses after 10 s, with the difference shown.
  Build such a driver again with the current crate.

### 5.4 Limits

| Limit | Value | What happens above it |
| --- | --- | --- |
| One message | 64 KiB | The reader stops; the driver stops with the reason. |
| Boxes of one driver | 64 in total, across its restarts | More are left out and counted. A start forgets the boxes that the show does not name, so a driver that gives new device IDs at each start does not fill the list. |
| Inputs of one box | 128 | More are left out and counted. |
| Gain spans of one offer | 8 | The host refuses the offer. |
| Gain values of one offer | 512 | The host refuses the offer. |
| Device ID | 1 to 128 bytes | The host drops the Device. |
| A name, a version | 128 bytes | The host cuts it. The crate leaves out a box with a longer name. |
| Settings | 16, each value 128 bytes | The manifest, or the change, is refused. |
| Packages | 64 | The host looks at no more than 1024 entries of `preamp-drivers/` and lists the first 64 folders by name. |
| `driver.json` | A regular file, 64 KiB | The package cannot run here (`Unusable`). |
| Files of one package | 10 000 | The hash fails. |
| Size of one package | 128 MiB, all files together | The hash fails; the package is not copied and does not start. |
| Messages that wait for the driver | 1024 | A driver that does not read its input stops. |

Between two control passes the host keeps the newest state of each input.
A flood of states loses no final value, and its memory is bounded by the
announced inputs.

## 6. What the host does with a driver

**Start.** On each control pass, for each package that is on, usable and
unchanged, the host starts the driver on a thread of its own: it makes the
run copy and checks its hash (section 4), checks the program, makes the
state directory, and starts the program of the copy with the copy as its
working directory and three pipes. Then it sends Hello and InControl.
While it waits for the driver's hello, the state is `Starting`; then it is
`Running`. A start forgets the driver's boxes that the show does not name.

**Stop.** To stop a driver (turned off, removed, changed, a new setting, a
fault), the host closes its standard input, waits 1 s on a thread of its
own, then kills and reaps it. The control loop never waits for a driver.
A started process is always stopped and reaped, also when the host
abandons its start (the driver is turned off or gets a new setting while
it starts). When the host ends, it stops every driver and waits for them.

**Silence.** An input with no state for 10 s reads Offline. A driver that
sends no message for 10 s is stopped, as one that stopped. A Set that
waited in its pipe dies with it.

**A driver that stops.** Its inputs read Offline, and the host voids what
waited (an operator's 48 V press that is not confirmed ends). Its preamps
stay in the show. Its boxes stay known; its next start forgets those that
the show does not name. The host starts it again after 1 s, then 2 s, 4 s and up to 30 s; a process that ran for a minute starts
the back-off at 1 s again. After 5 starts in a minute it stays `Stopped`,
with the reason, until the operator clicks "Start again"
(`HostRequest::StartDriver`), which starts it with a fresh count.

**An offer.** The host checks each offer before use: finite numbers, limits
in order, ascending spans, a step above 0 unless the span is one value, at
most 8 spans and 512 gain values. An input with a bad offer takes no value
and is left out of the report's preamps. The driver report lists it with
the fault, and Setup shows it with the fault and no "Add to show".

**A state.** The host drops and counts a state of an input that the driver
did not announce, and values that are outside the offer (with 0.05 dB and
0.5 Hz of slack). Every number in a state must be finite, whatever the
offer: also a gain of an input that offers no gain control. A gain that is
in range but is not an offered value is kept, shown as the box reports it,
and counted (`off_offer`).

**Values.** For an input that this engine owns, the engine in control sends
the show's gain, pad and high-pass, as the nearest offered values. Each Set
carries the next number of this driver; the numbers keep rising when the
driver starts again. A value counts as set only from a state that shows it
and whose `done` is at least the number of the host's newest Set of that
kind for that input. Until then the host sends it again after 1 s, 2 s,
4 s, then every 8 s, and the UI shows it as not confirmed. When `done`
reaches the number but the state shows another value, the Set was dropped
(expired, voided or replaced) or the box did something else: the host
sends the value again at once, at most every 100 ms (`RESEND_FLOOR`). The
reason for the numbers: during its mute a box still shows its old record,
so a state that happens to show the wanted value does not prove that the
Set landed. A state without `done` never confirms a value that the host
set (section 5.3).

**The order.** When several values differ, the change that lowers the
level goes first (gain down, pad in); the change that raises it waits
until the box confirms that one and, after a pad change, for
`pad_settle_ms`. A new value that replaces a Set that is still open counts
against the box's value and against that Set, which can still land: it
raises the level if it raises it against either. While a Set that lowers
the level is open, every change that raises it waits. A raising Set that
waits in the driver while a lowering change must go first is cancelled
with the box's own value.

**Phantom power.** The host switches 48 V only for the operator's own
phantom edit (a held press), and after a box boots (a new boot number) back
to the 48 V on that this engine had confirmed on it. It never switches 48 V
for a show load, a scene, a new driver, a driver that starts again, a move
to a spare box, or a box without a boot number. Phantom on waits until
gain, pad and high-pass are confirmed; phantom off goes at once. The
operator's action is bound to the input that the preamp has when the edit
commits. If the preamp moves or its link changes before the action is
confirmed, the action ends, and the report shows the difference. An
action that the box does not confirm lapses after 10 s.

**Moves.** "Move to…" takes this host's owner entry with the preamp. The
moves of one transaction apply as one mapping, so two preamps that swap
inputs each keep their own ownership. A move sends gain, pad and
high-pass to the new input, never 48 V.

**What the host never does for a driver.** It applies no gain
compensation: a gain change by another controller shows as the box's true
gain, and the engine adds no offset. It does not sync a box at start. It
gives a driver no part of the show but the values of its own inputs.

**The host report.** Each installed package is in the host report (key 61)
with its state: `Off`, `Changed`, `Unusable` with the reason, `Starting`
(also while the hash of a `DriverOn` is made), `Running` or `Stopped` with
the reason (also "it was not turned on: <reason>" when that hash failed).
It also has the dropped count, the
gains off the offer, the starts, the refused offers and the manifest's
settings. [remote-control.md](remote-control.md#host-report) gives the
fields.

## 7. How to test a driver

`lambda_preamp_driver::harness` plays the host. A `Session` sends the
hello, `InControl` and Sets, and collects the Devices and States that the
driver sends. `Session::set` numbers each Set from 1, as a host does, and
returns the number, so a test can check the `done` of a state. It runs the driver in the test process over pipes
(`Session::in_process`) or as a program (`Session::spawn`). Times are
driver time of the session's [`Clock`]: with `Clock::scaled(10)`, the 2 s
life of a Set passes in 200 ms. A driver whose `clock` gives the same
scale runs at the same speed.

This test runs the Acme driver as a program against a fake box in the test
thread. Put it in `tests/` of the driver's crate:

```rust
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;

use lambda_preamp_driver::harness::Session;
use lambda_preamp_driver::{Clock, DriverMessage, State, Value};

/// A fake SB8 on loopback. Returns its address.
fn fake_box() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    thread::spawn(move || {
        // Each input's record, as GET answers it: gain, pad, 48 V.
        let mut records = vec!["20 0 0".to_owned(); 8];
        for stream in listener.incoming().flatten() {
            let mut writer = stream.try_clone().unwrap();
            for line in BufReader::new(stream).lines().map_while(Result::ok) {
                let words: Vec<&str> = line.split_whitespace().collect();
                let answer = match words.as_slice() {
                    ["SERIAL?"] => "SB8-0042".to_owned(),
                    ["NAME?"] => "Stage left".to_owned(),
                    ["BOOT?"] => "7".to_owned(),
                    ["GET", input] => records[input.parse::<usize>().unwrap()].clone(),
                    ["SET", input, gain, pad, phantom] => {
                        records[input.parse::<usize>().unwrap()] = format!("{gain} {pad} {phantom}");
                        "OK".to_owned()
                    }
                    _ => "ERROR".to_owned(),
                };
                writeln!(writer, "{answer}").unwrap();
            }
        }
    });
    address
}

/// A gain Set is written to the box, and a state read from the box shows it.
#[test]
fn a_gain_set_reaches_the_box_and_reads_back() {
    let address = fake_box();
    let program = env!("CARGO_BIN_EXE_acme-sb8-driver");
    let mut session = Session::spawn(&mut Command::new(program), Clock::REAL).unwrap();
    session.hello(&[("address", address.as_str())], Path::new("")).unwrap();
    session.in_control(true).unwrap();
    // No write before the box's longest mute (1.5 s) plus 250 ms has passed.
    session.collect(Duration::from_secs(2));
    session.set("SB8-0042", 0, Value::Gain(30.0)).unwrap();
    let shows_30 = |message: &DriverMessage| match message {
        DriverMessage::State(State { inputs, .. }) => inputs
            .iter()
            .any(|state| state.input == 0 && state.values.is_some_and(|v| v.show(Value::Gain(30.0)))),
        _ => false,
    };
    assert!(session.next_where(Duration::from_secs(2), shows_30).is_some());
    session.close().unwrap();
}
```

Test each rule of section 3 against a box that behaves as yours does: its
echo, its mutes, its whole-record writes and a second controller. The
example driver's simulated box (`SimBox`) does this for a box in the shape
of a DT. Its cases in `tools/preamp-driver-example/tests/rules.rs` run the
driver in the test process at 10 times real time. Copy them:

- A 48 V that a second controller switched off stays off through a gain
  Set (the whole record comes from the read).
- "48 V off, then gain" for one input leaves 48 V off (one write at a time;
  the turn holds until a read shows the value).
- "48 V off" written late in its 2 s, then gain, leaves 48 V off (the 2 s
  life does not end the turn).
- The state after an echo shows the read value: the old record during the
  mute, the new one after it.
- A Set that is older than 2 s at the check before the write is dropped (a
  slow read makes it old).
- No write before `InControl`; an `InControl` voids the Sets that wait.
- An `InControl` false that arrives during the read stops the write.
- "48 V on" that waits, then "48 V off", leaves the box off (a newer Set
  replaces one that waits).
- A driver with no box sends the empty state at once and at least every
  5 s.
- A driver that starts again inside a mute writes nothing until the mute
  has passed.
- Every announced input gets a state within 1 s, and again within 5 s.
- A state's `done` counts a Set only after a read shows its value (not
  during the 2 s mute of 48 V on), or after the Set was dropped (expired
  or voided).
- A poll of the 16 inputs of a box with `read_all` is one call of
  `read_all`; without it, the crate reads each input alone.
- A driver whose `make` fails ends with "the driver could not start".
- A host hello without protocol 1 gets the driver's hello, and the driver
  ends before it makes the driver.

`tools/preamp-driver-example/tests/program.rs` runs the program as the
host does (`Session::spawn`): the manifest reads and names the program and
its settings, and the switches of the control file work. The host tests
`tests/host.rs` and `tests/host_remote.rs` install the example as a
package of a test's data directory and run it under the real host; they
are in the example's crate because only its own tests get the program's
path from Cargo.

## 8. What version 1 does not do

- **No gain compensation behind a driver.** A gain change by another
  controller shows as the box's true gain; the engine applies no offset.
  The host cannot tell such a change from a box that came back with other
  values, and a driver has no view of the sample clock. Two consoles that
  share a box hear each other's gain changes.
- **No inputs that move together.** A box whose two inputs share one gain
  is out of scope.
- **No controls beyond gain, pad, phantom power and high-pass.** No
  firmware update, no box set-up.
- **No check that two drivers claim one box.** Only the link catches it:
  two driver preamps cannot link to one engine input. A Phonon preamp and
  a driver preamp on one engine input are not caught.
- **No sandbox, no signed packages, no store, no install command.** A
  driver has the engine's rights. Install a driver only from a source that
  you trust.
- **Text settings only.** No other kind of setting.
- **No view into the pipe.** The check before a write sees every message
  that the crate has read. A message that the host sent and that is still
  in the pipe is not in it.
- **No guard against a local attacker.** The run copy guards against a
  package that changes under a running system, not against another
  program with the engine's rights.
- **Linux only, in practice.** The crate and the host use the standard
  library only, but nothing of this was built or run on macOS.

## 9. Case study: an Allen & Heath DT

`tools/ah-dt-driver` is the DT driver. It follows this section, over the
codecs of `crates/ah-dt-preamp`. It sends A&H ConMon packets over UDP, in
the layout of a capture of DT Preamp Control and a DT168, or talks to a
simulated DT. It has not yet controlled a real DT. It takes the DT's IP
address as a setting; finding a DT by its Dante device name is not done. A DT is the first real box for
which this contract was written, and the example driver simulates a box of
its shape. What is known
of the DT comes from notes made by disassembly of its firmware and of
Allen & Heath's DT Preamp Control app. Nobody has tried them on a box. If
a DT does not behave as the notes say, the contract may need a change that
is not an addition.

How a DT maps to the contract, from those notes:

- **Finding boxes and the device ID.** A DT is a Dante device, and a
  message goes to it by its Dante device name. Anyone can change that name
  in Dante Controller. So the device ID must come from the hardware (for
  example the MAC address that Dante discovery gives), and the name is the
  display name. A renamed DT gets a new Device message with the new name
  and the same ID. The manifest needs a setting for the Dante interface.
- **One write for gain, pad and 48 V.** A DT sets an input with one
  command that holds the gain word and a flag for each of pad and 48 V. So
  `write` sends `read.with(value)`, built on a read made just before.
- **The echo.** A DT answers a set with an echo of the set. The echo is not
  a state. `read` uses the DT's read command for the input; the crate
  sends the state from it.
- **Get all.** A DT's "get all" answers for all 16 inputs in one reply.
  Implement `read_all` with it, so that each periodic read of a DT is one
  request, not 16. `read` still reads one input before each write.
- **The mutes.** A pad change mutes the input for 100 ms and a 48 V change
  for 2 s. During a mute a read may show the old record. So
  `longest_mute` is 2 s, and the offer has `pad_settle_ms: 100`. The crate
  holds the next write of the input, and every write after a start, for
  2.25 s.
- **Gain.** A DT applies whole dB only, from +5 to +60 dB: one gain span
  `{ min: 5, max: 60, step: 1 }`. The host sends only offered values.
- **No boot number.** A DT has no boot counter, so `boot` gives `None`. The
  host then never switches 48 V again by itself; after a DT reboots, the
  operator applies 48 V with a held press. Gain and pad follow the show as
  for any box.
- **Its own state.** A DT keeps its values across a power cycle. The host
  does not sync it at start: the owner sends gain and pad where they differ
  from the show, and 48 V stays as the box has it.
- **A second controller.** DT Preamp Control, or a dLive or Avantis through
  its Dante card, can set the same DT. Their changes show as the DT's true
  values. On an input that this engine owns, the owner sends the show's
  gain and pad back, so make only one controller the owner of an input. A
  DT cannot arbitrate: two whole-record writes in the same instant can
  undo each other.
- **Routes.** On macOS `tools/ah-dt-driver` reads the Dante routing over
  ARC every 10 s: which receive channels of this machine's Dante Virtual
  Soundcard carry the DT's transmit channels. It gives each such input a
  route to `AUDINATE-DVS-UID`, so the host links and owns it when DVS is
  the show's clock device.
- **Retries.** DT Preamp Control retries a set many times. A Lambda driver
  does not retry: the host does, and shows "not confirmed".

The simulated box of `tools/preamp-driver-example` has this shape: 16
inputs, gain +5 to +60 dB in whole dB, one write for gain, pad and 48 V, a
read of all inputs in one request, an echo, mutes of 100 ms and 2 s that show the old record, its own state, no
boot number unless a setting gives one, and a second controller.

[`Driver`]: ../crates/lambda-preamp-driver/src/driver.rs
[`run`]: ../crates/lambda-preamp-driver/src/driver.rs
[`Offer`]: ../crates/lambda-preamp-driver/src/message.rs
[`Clock`]: ../crates/lambda-preamp-driver/src/clock.rs
