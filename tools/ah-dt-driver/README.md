# ah-dt-driver

A Lambda preamp driver for Allen & Heath DT expanders (DT168, DT164-W):
gain, the −20 dB pad and +48 V. It uses the codecs of
[`crates/ah-dt-preamp`](../../crates/ah-dt-preamp/README.md). Their DT
bodies and the ConMon packet match a capture of DT Preamp Control and a
DT168 byte for byte. This driver itself has not yet controlled a real DT.

## Settings

| Key | Value |
| --- | --- |
| `transport` | `conmon`: a real DT over the network. `sim` or empty: a simulated DT168 |
| `address` | The DT's IPv4 address (Dante Controller, Device View). Needed for `conmon` |
| `name` | The display name, for example the Dante device name. Empty: "DT at" the address |
| `local-mac` | The MAC address of this machine's Dante interface, put in each request as DT Preamp Control does. Empty: zeros |

On macOS the driver also reads the Dante routing every 10 s over ARC (the
DT's transmit channels and labels, and the receive subscriptions of this
machine's Dante Virtual Soundcard, found by mDNS). Each DT input that a DVS
receive channel carries gets a route to `AUDINATE-DVS-UID`. While DVS is
the show's clock device, Lambda then adds, links and owns that input by
itself. `ah-dt-driver dante [DT name]` prints what it reads.

With `conmon` the driver sends requests to UDP port 8700 of the DT and takes
replies on UDP port 8702, which it shares with Dante Virtual Soundcard and
Dante Controller, and from the group 224.0.0.231. It finds the DT while the
DT answers a version request each second; the device ID is the DT's MAC
address from its replies.

[docs/preamp-drivers.md](../../docs/preamp-drivers.md) section 9 maps the DT
to the driver contract. The simulated DT does not simulate the mutes.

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

Turn the driver `ah-dt` on, make this engine the owner of an input, and
add and link its preamp, as in
[docs/preamp-drivers.md](../../docs/preamp-drivers.md) sections 2.7 and 2.8.
For a real DT, set `transport` to `conmon`, the address, the name and this
machine's MAC first. Leave them all empty for the simulated DT (`DT168-Sim`,
each input at +28 dB): the gain, pad and 48 V go to it and read back.
