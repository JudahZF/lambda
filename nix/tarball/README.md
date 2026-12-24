# Lambda engine @version@ for Linux

`bin/lambda-engine` is the headless Lambda engine. This README sets it up as a
systemd service on a Linux distribution that is not NixOS. On NixOS, use the
module in the Lambda flake (`nixosModules.default`).

On x86-64, `bin/lambda-engine-v3` is the same engine for a CPU with AVX2.
`lambda-engine` finds it in its own directory and runs it by itself: keep the
two files together, and start `lambda-engine` only.

## Requirements

- glibc @glibc@ or later. The tarball build finds this version from the
  binary's symbols.
- `libjack.so.0`, from JACK 2 or from PipeWire's JACK library
  (`pipewire-jack`). Use the library of the JACK server that runs. The
  engine opens it at run time.
- A JACK server. JACK owns the rate (48 or 96 kHz) and the block size. For
  the lowest latency, set a period of 32 frames, for example
  `jackd -R -P90 -dalsa -dhw:0 -r48000 -p32 -n2`.
- Real-time priority: the unit sets `LimitRTPRIO=95`. A kernel with
  `preempt=full threadirqs` on its command line misses fewer blocks.

The binary links these libraries from your distribution:

@libraries@

## Install

```sh
sudo mkdir -p /opt/lambda-engine
sudo tar -xzf lambda-engine-*.tar.gz --strip-components=1 -C /opt/lambda-engine
sudo useradd --system --home-dir /var/lib/lambda --groups audio lambda
sudo cp /opt/lambda-engine/lambda-engine.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now lambda-engine
```

The directory is relocatable: if you put it in another place, change
`ExecStart` in the unit.

The unit expects a system JACK server, `jack.service`, that runs as the
`jackaudio` user with `JACK_PROMISCUOUS_SERVER=jackaudio`. Add the `lambda`
user to the `jackaudio` group. If JACK runs in another way, change the unit
so that the `lambda` user can reach the server. Without a JACK server, the
engine runs without audio and connects when the server starts.

## Service

- The engine tells systemd when it is ready (`Type=notify`), and sends
  watchdog keep-alives while its control loop runs. If the loop stops for
  `WatchdogSec` (20 s), systemd restarts the engine.
- The data directory is `/var/lib/lambda`. It holds the settings, the shows,
  the cost tables, the TLS identity and the client tokens. To keep show data
  when the root partition is full, mount a partition there.
- Open TCP 5190 (control) and UDP 5353 (DNS-SD) in the firewall. For AES67,
  the unit gives the engine `CAP_NET_BIND_SERVICE` for PTP (UDP 319 and 320).
- Logs: `journalctl -u lambda-engine`. Logs never contain pairing codes.

## Pair a remote UI

As root or as the `lambda` user, on the console or over SSH:

```sh
sudo /opt/lambda-engine/bin/lambda-engine pair --data-dir /var/lib/lambda
```

It prints a six-digit code. On the remote UI, connect to the engine and enter
the code within five minutes. Five wrong codes lock pairing until the engine
restarts (`sudo systemctl restart lambda-engine`).
