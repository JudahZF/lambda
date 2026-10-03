# Lambda

Lambda owns the mixer product and its operator UI/control experience. The repository was spelled `lamda` until 3 October 2026; its remote keeps that name until it is renamed. Qubit hosts the **Lambda Mixer execution role**; it is the hardware platform for this deployment.

Start with the [mixer product plan and saved context](plans/2026-09-25-lambda-mixer-product-plan.html). It records accepted requirements, replaced proposals, ownership and outstanding integration work.

Lambda has two engines with one model and one control protocol. The Qubit role runs on FPGA hardware. The PC engine runs on macOS and Linux CPUs. The [PC engine plan](plans/2026-10-03-lambda-pc-engine-plan.html) also records the Lambda-wide decisions from the 3 October design review: channel base, buses, scenes, cue bus, control transport and Tunnel endpoints.

- [Qubit role contract](../qubit/plans/roles/2026-09-25-lambda-mixer.html): engine responsibilities and lifecycle.
- [Qubit execution and sizing plan](../qubit/plans/2026-09-24-qubit-2-mixer-plan.html): the maintained hardware capacity source.
- [Quanta product split](../plans/2026-10-02-quanta-product-split.html): Lambda also owns the scope of the retired Live Audio FX and Distributed Matrix roles: effects racks and, later, bus placement across several Qubits.
- [Record-capacity study](../qubit/plans/2026-09-25-qubit-record-capacity-study.html): analysis behind the adopted 576-input/576-output quota per S module.

The Rust workspace implements the PC engine and desktop operator UI. Strip counts
are admitted against the active device, measured DSP cost and structural limits;
they are not fixed prototype defaults or Qubit capacity guarantees. FX instances
are allocated separately from channel and bus insert positions.

- [Architecture and build contract](docs/architecture.md)
- [Remote control, pairing and DNS-SD](docs/remote-control.md)
- [OSC addresses and control mapping](docs/osc.md)

`apps/lambda` is the desktop app (UI plus local engine). `apps/lambda-engine` is
the headless engine. Both use the platform data directory for Quanta Systems /
Lambda; `LAMBDA_DATA_DIR` overrides it. Use separate data directories and ports
for independent engines on one machine. The directory contains shows, measured
calibration tables, settings, Tunnel identity, TLS identity and client credentials.

With a Qubit engine, the UI runs on a separate device. The Qubit 2 target is Z7020, 96 kHz, 294.912 MHz, 128×128 network audio over Tunnel and no local audio I/O. AES67 devices connect through the Qubit IO role. Qubit 1/Z7010 is for reduced testing. The FPGA handoff-to-handoff latency target is below 1 ms, excluding network buffering. Hardware figures are planning estimates pending RTL and timing validation.

The repository is a Cargo workspace (`crates/`, `apps/`, `tools/`). Build inside
the Nix dev shell, which pins Rust 1.95 and provides JACK, ALSA and GUI libraries.
The Linux shell also selects its own libc for linking ALSA.

```sh
nix develop -c cargo build --workspace
nix develop -c cargo test --workspace
nix develop -c cargo run -p lambda
nix develop -c cargo run -p lambda-engine-bin -- serve
nix develop -c cargo run -p lambda-engine-bin -- midi
```

`serve --midi-input NAME` selects MIDI inputs (repeat for several inputs).
`serve --tunnel-interface IPv4/PREFIX` configures Tunnel path A; repeat once for
path B. Tunnel requires adoption into a Tunnel system. Explicit `--port`, `--name`,
MIDI and Tunnel options persist in the data directory settings. Pairing codes are
shown in the desktop window or an interactive `lambda-engine serve` terminal,
never in noninteractive service logs.

Tunnel dependencies are pinned. `quanta-audio-io` is currently a sibling path
dependency: clone it beside Lambda. Pinning it awaits a published remote revision.
macOS native I/O and real-network Tunnel operation still need target validation.

Hardware calculations stay in Qubit. From `../qubit`, run `python3 plans/calculations/render_qubit_mixer_plan.py` to regenerate its JSON and current HTML plans. Do not maintain another independent capacity table in Lambda.
