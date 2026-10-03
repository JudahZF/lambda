# Lambda: architecture

This document is the design contract for the Lambda workspace. The product
decisions are in [the PC engine plan](../plans/2026-10-03-lambda-pc-engine-plan.html)
and [the product plan](../plans/2026-09-25-lambda-mixer-product-plan.html).
This document says how the code implements them. Keep it true: when the code
changes a rule here, change the rule in the same commit.

## 1. Crates

| Crate | Depends on | Purpose |
| --- | --- | --- |
| `lambda-dsp` | nothing in the workspace | Kernels for the base strip operations and every FX kind. The FX catalogue: kinds and parameter descriptors. No threads, no I/O, no allocation after `prepare`. |
| `lambda-model` | `lambda-dsp` (catalogue only) | The versioned show model: stable IDs, channels, buses, inserts, FX instances, patch, cue bus, scenes, recall safes, MIDI and OSC maps, templates. Validation, edits and migrations. No I/O. |
| `lambda-protocol` | `lambda-model` | Control messages, their CBOR encoding, capabilities, admission results, revisions. No transport. The CDDL schema is `spec/protocol.cddl`. |
| `lambda-engine` | `lambda-dsp`, `lambda-model`, `lambda-protocol` | The CPU engine: control thread, plan compiler, cost model and admission, DSP worker pool (`exec`), scenes, show store. Block in, block out. No OS audio, no sockets, no async runtime. |
| `lambda-host` | engine, protocol, `quanta-audio-io`, Tunnel | Clock domain selection, audio backends, Tunnel endpoints, MIDI, OSC, WebSocket server, pairing, storage paths. The async runtime lives here only. |
| `lambda-ui` | `lambda-model`, `lambda-protocol` | The egui UI. Talks to an engine through an engine link only. |
| `apps/lambda` | `lambda-ui`, `lambda-host` | Desktop app: UI and engine in one process. |
| `apps/lambda-engine` | `lambda-host` | Headless engine binary (`lambda-engine`). |
| `tools/lambda-vectors` | `lambda-dsp` | Renders the DSP reference vectors for the Qubit tests. |

External: `quanta-audio-io` (sibling repo; AUHAL on macOS, the JACK API on
Linux) and Tunnel (`tunnel-host`, `tunnel-device`, `tunnel-types`, pinned git
revision).

## 2. Build

Build inside the Nix dev shell. It pins Rust 1.95 and provides JACK, ALSA,
pkg-config and the GUI libraries. On Linux it sets `RUSTFLAGS` to select the
shell's libc for linking ALSA, so no manual linker workaround is needed:

```sh
nix develop -c cargo test --workspace
nix develop -c cargo clippy --workspace --all-targets
```

The workspace forbids `unsafe` code. A crate that needs FFI (only
`quanta-audio-io`) allows it in one module, and each `unsafe` block states
why it is sound.

## 3. Units and numbers

- Audio samples are `f32`, nominal full scale ±1.0. Coefficients are computed
  in `f64` and stored as `f32` unless a kernel's spec says otherwise.
- Gains in the model and in parameters are in dB. `f32::NEG_INFINITY` dB is
  off. Kernels convert to linear gain.
- Times in parameters are in milliseconds; frequencies in hertz.
- System rates are 48 000 and 96 000 Hz. A block has 1 to `MAX_BLOCK_FRAMES`
  (1024) frames.
- Buffers are planar (one slice per channel). A strip, bus or FX instance is
  mono or stereo. An FX instance has the width of the strip it is inserted
  on: input width equals output width.
- Kernels keep their state free of subnormal numbers.

## 4. Real-time rules

These apply to the I/O callback, every DSP worker and every kernel `process`
call. They match Tunnel `docs/architecture.md` section 10.

1. No allocation and no free. Every buffer exists before the first block.
2. No lock that another thread can hold, no file or log I/O, no blocking
   system call. The only waits are for the next block and at a layer barrier.
3. Hand-offs between threads are wait-free single-producer single-consumer
   rings (`rtrb`) or atomics.
4. Objects that leave the real-time side (old plans, old buffers) go back to
   the control thread through a ring and are freed there.
5. Tests run the real-time side under an allocation-checking allocator.

## 5. DSP execution

- The engine adds one block of latency. The I/O callback copies input block
  N in and output block N−1 out, then wakes the lead worker.
- Latency is constant. The compiler delays each path so that every bus
  receives its sources aligned, and every output plays at the declared
  latency: one block plus the longest compensated path to any output. FX
  latency is compensated; a bypassed insert keeps its latency. An operator's
  alignment delay is a deliberate offset: it is not compensated, it is not
  part of the declared latency, and changing it does not recompile.
- The compiler turns the model into a plan of **task layers**. Layer 0 holds
  channel batches (8 channels per task). Then there is one layer per bus
  depth: buses fed only by channels, then buses fed by those buses. The last
  layer has the cue bus and the output patch, as separate parallel tasks.
- Workers claim tasks in a layer with one atomic counter. A barrier ends each
  layer: a worker spins at a wait, then also yields its core
  (`SPINS_BEFORE_YIELD`), so a pool with more workers than free cores does
  not stall for a whole time slice. Between blocks, workers sleep until the
  lead wakes them.
- The pool (`lambda_engine::exec`) does not know what a task does: it runs
  any `Program` (layer sizes, worker count, `run(task)`). `Pool::install`
  swaps the program between blocks and gives the old one back to be freed
  off the real-time path.
- The host gives the lead thread real-time priority at or above the helpers
  (`exec::promote`). `WorkerHooks` runs host code on each helper thread at
  start (for example to join a macOS audio workgroup) and around each block.
- A panic in a task breaks the pool: the lead panics at once and at every
  later block. The host treats that as an engine fault.
- A task writes only buffers that it owns. A bus task gathers its own sources
  from the tap buffers of earlier layers, in a fixed order. So the output is
  bit-identical for any worker count.
- Shared buffers and FX state are borrowed through `AtomicRefCell`. The
  layer schedule guarantees that a borrow never conflicts; a conflict is a
  bug and panics in tests.
- Admission: for each layer with total cost T, largest task M and w
  workers, the bound is T/w + (1 − 1/w)·M plus one barrier (the
  list-scheduling bound, so it is safe). The sum of the bounds must be at
  most 70% of a block period. Costs come from a calibration of this machine
  at the show's rate and block size; the host calibrates at first start and
  stores the table. A live production clock never uses the built-in estimate.
  Clockless sessions use a zero-cost model and enforce structural caps only.
  When the clock opens, admission checks the measured budget; a stored show
  that does not fit plays silence and the host reports its reasons.

## 6. Identity and persistence

- Every model object has a stable 128-bit ID (UUIDv7). Names and order are
  separate from IDs.
- The show document and every protocol message are CBOR (`minicbor`, integer
  map keys, deterministic encoding). `spec/protocol.cddl` is the schema.
- The engine owns the running show and autosaves it atomically (temp file,
  fsync, rename), debounced to 1 s after a commit.

## 7. Tests

Each test must have a clear and lasting purpose: a spec requirement, a
real-time rule, or a bug that it stops from returning. Prefer a few precise
tests (frequency response at named points, static curves, time constants,
latency, determinism) to many shallow ones.

## 8. Host lifecycle

The show selects a local device or Tunnel clock. The host checks the clock about
once a second and restarts the engine when its format changes or the clock fails.
Each session has a new run ID. Clients receive a new hello and must subscribe again.
During a device outage the clockless plan keeps the last live format, if known.
Session drop flushes the show, stops the runtime and joins the DSP lead and helpers.

Tunnel is disabled until host settings contain explicit IPv4 interfaces for paths
A and optionally B (`lambda-engine serve --tunnel-interface IPv4/PREFIX`). One
Tunnel device lasts across engine sessions. The clock waits for adoption and cycles,
then uses the reported rate and cycle block size. A changed plan restarts the
session, and a full engine-attachment ring retries at a later clock check.
`Host::tunnel_control` supplies route control for the desktop Network screen.
On Linux the adapter publishes its thread ID once with a nonblocking `gettid`;
the control thread reads its SCHED_FIFO priority from procfs. Unknown or normal
priority leaves DSP workers at normal priority. A known priority uses a lower
level, never the same level. Local macOS sessions share an owned workgroup;
helper guards borrow it and release membership before the workgroup is dropped.
macOS Tunnel scheduling and native hardware I/O still need target validation.

Calibration writes are part of startup: a write failure is reported, not hidden.
Settings contain the stable engine ID and name, control port, MIDI input names and
Tunnel interfaces. Version 1 settings migrate without changing the engine ID.
`lambda-engine midi` lists input names; `serve --midi-input NAME` selects them.
The host starts MIDI and follows the show's OSC settings on its control thread.
