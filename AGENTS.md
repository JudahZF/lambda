# Lambda project context

The mixer feature belongs to **Lambda**. This repository/package is currently spelled `lamda`. The PC engine plan schedules a rename to `lambda` in phase P0; keep the `lamda` path until that rename is done. Qubit runs the Lambda Mixer execution role. A PC engine for macOS and Linux is planned as the second Lambda engine.

Read `README.md`, `plans/2026-09-25-lambda-mixer-product-plan.html` and `plans/2026-10-03-lambda-pc-engine-plan.html` before mixer design work. The sibling `../qubit/plans/roles/2026-09-25-lambda-mixer.html` defines the role boundary. Hardware capacities and reproducible sizing belong in Qubit's execution plan and `plans/calculations/`, linked from the README.

The existing fixed strip counts and processing-stage UI are prototype choices, not admitted engine capacity. Preserve the distinction between an insert position and an allocated FX instance. The PC engine plan sets the direction for capability discovery, the graph schema, the engine protocol and UI migration. Their implementation is still open work.

Since the 2 October product split (`../plans/2026-10-02-quanta-product-split.html`), Lambda owns all mixing and effects, including later send/return racks and multi-Qubit federation. Network audio uses Tunnel (`../tunnel`); do not design audio transport here. UI-to-engine control uses Lambda's own WebSocket + CBOR protocol (PC engine plan, section 06).

Current accepted decisions are recorded in the product plan. Earlier Qubit 4/12-slot console proposals and the 384-record quota do not override them. Keep product requirements here and hardware-specific budgets in Qubit when updating documentation.
