# Lambda project context

The mixer feature belongs to **Lambda**. The repository was spelled `lamda` until 3 October 2026. Its directory and packages are now `lambda`; only the remote keeps the old name until it is renamed. Qubit runs the Lambda Mixer execution role. A PC engine for macOS and Linux is implemented as the second Lambda engine.

Read `README.md`, `plans/2026-09-25-lambda-mixer-product-plan.html` and `plans/2026-10-03-lambda-pc-engine-plan.html` before mixer design work. The sibling `../qubit/plans/roles/2026-09-25-lambda-mixer.html` defines the role boundary. Hardware capacities and reproducible sizing belong in Qubit's execution plan and `plans/calculations/`, linked from the README.

The workspace implements capability discovery, the graph model, the control protocol, the CPU engine and the operator UI. Preserve the distinction between an insert position and an allocated FX instance. Read `docs/architecture.md` for the implementation contract, `docs/remote-control.md` for pairing and DNS-SD, and `docs/osc.md` for external control. `apps/lambda` runs the desktop and local engine; `apps/lambda-engine` runs the headless engine. `LAMBDA_DATA_DIR` overrides their data directory. Tunnel I/O is connected when explicit interfaces are configured, and Lambda advertises and browses mDNS. Native macOS validation, real-network Tunnel sizing, distribution and the published quanta-audio-io dependency revision remain open.

Since the 2 October product split (`../plans/2026-10-02-quanta-product-split.html`), Lambda owns all mixing and effects, including later send/return racks and multi-Qubit federation. Network audio uses Tunnel (`../tunnel`); do not design audio transport here. UI-to-engine control uses Lambda's own WebSocket + CBOR protocol (PC engine plan, section 06).

Current accepted decisions are recorded in the product plan. Earlier Qubit 4/12-slot console proposals and the 384-record quota do not override them. Keep product requirements here and hardware-specific budgets in Qubit when updating documentation.
