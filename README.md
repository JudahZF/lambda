# Lambda

Lambda owns the mixer product and its operator UI/control experience. The repository was spelled `lamda` until 3 October 2026; its remote keeps that name until it is renamed. Qubit hosts the **Lambda Mixer execution role**; it is the hardware platform for this deployment.

Start with the [mixer product plan and saved context](plans/2026-09-25-lambda-mixer-product-plan.html). It records accepted requirements, replaced proposals, ownership and outstanding integration work.

Lambda has two engines with one model and one control protocol. The Qubit role runs on FPGA hardware. The PC engine runs on macOS and Linux CPUs. The [PC engine plan](plans/2026-10-03-lambda-pc-engine-plan.html) also records the Lambda-wide decisions from the 3 October design review: channel base, buses, scenes, cue bus, control transport and Tunnel endpoints.

- [Qubit role contract](../qubit/plans/roles/2026-09-25-lambda-mixer.html): engine responsibilities and lifecycle.
- [Qubit execution and sizing plan](../qubit/plans/2026-09-24-qubit-2-mixer-plan.html): the maintained hardware capacity source.
- [Quanta product split](../plans/2026-10-02-quanta-product-split.html): Lambda also owns the scope of the retired Live Audio FX and Distributed Matrix roles: effects racks and, later, bus placement across several Qubits.
- [Record-capacity study](../qubit/plans/2026-09-25-qubit-record-capacity-study.html): analysis behind the adopted 576-input/576-output quota per S module.

The current Rust/egui application is a UI prototype. Its 128-channel/32-bus defaults and fixed stage chains in `src/model/` are not Qubit capacity guarantees or the final engine protocol. The target uses four/eight channel inserts and four bus inserts, with active FX allocated separately. Mapping that model into the prototype remains implementation work.

With a Qubit engine, the UI runs on a separate device. The Qubit 2 target is Z7020, 96 kHz, 294.912 MHz, 128×128 network audio over Tunnel and no local audio I/O. AES67 devices connect through the Qubit IO role. Qubit 1/Z7010 is for reduced testing. The FPGA handoff-to-handoff latency target is below 1 ms, excluding network buffering. Hardware figures are planning estimates pending RTL and timing validation.

The repository is a Cargo workspace (`crates/`, `apps/`, `tools/`). Build inside the Nix dev shell, which pins Rust 1.95 and provides JACK, ALSA and the GUI libraries: `nix develop -c cargo build --workspace`. `nix develop -c cargo run -p lambda` launches the prototype UI; it is not needed to read or regenerate the plans.

Hardware calculations stay in Qubit. From `../qubit`, run `python3 plans/calculations/render_qubit_mixer_plan.py` to regenerate its JSON and current HTML plans. Do not maintain another independent capacity table in Lambda.
