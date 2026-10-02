# Lambda project context

The mixer feature belongs to **Lambda**. This repository/package is currently spelled `lamda`; preserve that path unless a rename is requested. Qubit runs the Lambda Mixer execution role.

Read `README.md` and `plans/2026-09-25-lambda-mixer-product-plan.html` before mixer design work. The sibling `../qubit/plans/roles/2026-09-25-lambda-mixer.html` defines the role boundary. Hardware capacities and reproducible sizing belong in Qubit's execution plan and `plans/calculations/`, linked from the README.

The existing fixed strip counts and processing-stage UI are prototype choices, not admitted engine capacity. Preserve the distinction between an insert position and an allocated FX instance. Capability discovery, graph schema, engine protocol and UI migration are still open work.

Since the 2 October product split (`../plans/2026-10-02-quanta-product-split.html`), Lambda owns all mixing and effects, including later send/return racks and multi-Qubit federation. Network audio uses Tunnel (`../tunnel`); do not design transport here.

Current accepted decisions are recorded in the product plan. Earlier Qubit 4/12-slot console proposals and the 384-record quota do not override them. Keep product requirements here and hardware-specific budgets in Qubit when updating documentation.
