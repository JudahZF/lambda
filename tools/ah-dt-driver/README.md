# ah-dt-driver

A Lambda preamp driver for Allen & Heath DT expanders (DT168, DT164-W):
gain, the −20 dB pad and +48 V. It uses the codecs of
[`crates/ah-dt-preamp`](../../crates/ah-dt-preamp/README.md), which come
from disassembly of the DT firmware and of A&H's DT Preamp Control app.
They were never tried on a real DT.

## What works and what does not

| Part | State |
| --- | --- |
| DT message bodies (set, get all, version) | Encoded and decoded by `ah-dt-preamp` |
| Driver contract (docs/preamp-drivers.md section 9) | Done: one whole-record set built on the read before it, reads with "get all", 2 s longest mute, 100 ms pad settle, +5 to +60 dB in whole dB, no boot number |
| `transport` = `sim` (the default) | A simulated DT168 that decodes the request bytes and answers with reply bytes |
| `transport` = `conmon` (a real DT) | **Not built.** The driver stops at start and gives the reason. A real DT takes the bodies as A&H ConMon vendor messages, and Lambda has no ConMon sender |

The simulated DT does not simulate the mutes. `tools/preamp-driver-example`
does, for host tests.

## Build and install

The package is `driver.json` and the program at `bin/ah-dt-driver`. Set
`platform` in `driver.json` to the machine that runs it: `linux-x86_64`,
`linux-aarch64`, `macos-aarch64` or `macos-x86_64`.

```sh
DATA=/tmp/lambda-try            # or the app's data directory
cargo build --release -p ah-dt-driver
mkdir -p "$DATA/preamp-drivers/ah-dt/bin"
cp tools/ah-dt-driver/driver.json "$DATA/preamp-drivers/ah-dt/"
cp target/release/ah-dt-driver "$DATA/preamp-drivers/ah-dt/bin/"
LAMBDA_DATA_DIR="$DATA" cargo run -p lambda
```

On a Mac, edit `$DATA/preamp-drivers/ah-dt/driver.json` to
`"platform": "macos-aarch64"` (Apple silicon) before you turn it on.

## Try it in Lambda

1. Setup, "Preamp drivers": "Allen & Heath DT". Leave "Transport" empty.
   Click "Turn on", then "Confirm turn on".
2. Setup, "Audio and I/O", "Preamps" lists 16 inputs of `DT168-Sim`, each at
   +28 dB (a DT's default).
3. Turn "Owner" on for an input, add it to the show, and link it in
   "Feeds". The strip's gain, pad and 48 V go to the simulated DT and read
   back.
