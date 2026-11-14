//! Lambda CPU engine: control thread, plan compiler, admission, DSP worker
//! pool. Block in, block out. No OS audio, no sockets, no async runtime.
//! `docs/architecture.md` sections 4 and 5 are the contract.
//!
//! # Threads
//!
//! [`start`] gives the host an [`Engine`] with three parts:
//!
//! - [`EngineControl`] lives on the control thread. It owns the running
//!   [`Show`](lambda_model::Show), compiles plans, admits them, keeps the
//!   revision and the delta history, runs scene ramps, and reads meters and
//!   telemetry. It may allocate and do file I/O (through [`store`]).
//! - [`IoSide`](runtime::IoSide) lives in the host's I/O callback (JACK,
//!   AUHAL or the Tunnel network thread). It only copies samples.
//! - [`Lead`](runtime::Lead) is the DSP lead worker. The host runs it on a
//!   real-time thread; it owns the [`exec::Pool`] and its helper threads.
//!
//! The control side and the real-time side share no lock. They talk through
//! `rtrb` rings and atomics only ([`runtime`]).
//!
//! # One block
//!
//! 1. The I/O callback calls [`IoSide::process`](runtime::IoSide::process)
//!    with block N of input. It copies the input into the input ring and
//!    copies block N−1 out of the output ring. If block N−1 is not ready, it
//!    writes silence and counts an underrun. Then it wakes the lead.
//! 2. The lead takes block N from the input ring. It installs every new
//!    [`Plan`](plan::Plan) from the plan ring, in order: it moves the FX and
//!    strip state of surviving objects from the old plan into the new one,
//!    and sends the old plan back on the return ring.
//! 3. The lead applies the queued [`ParamRecord`](plan::ParamRecord)s to
//!    the plan, copies the input block into the plan, and runs the plan on
//!    the pool: layer 0 is channel batches, then one layer per bus depth,
//!    then the cue bus and the output tasks, in parallel. Each output task
//!    writes its own buffer.
//! 4. After the pool run, the lead builds the output block from the output
//!    task buffers and the cue bus, in output patch order (`Plan::output`),
//!    and copies it into the output ring.
//!    The I/O callback plays it at block N+1.
//!
//! So the engine adds one block of latency. Each output alignment group
//! plays at one block plus its longest compensated path (or its fixed
//! latency); the declared latency is the largest of them.
//!
//! # One transaction
//!
//! 1. A client sends a transaction with a base revision. The control thread
//!    checks that no structural commit came after the base, then applies
//!    the edits to a copy of the show ([`Show::apply`](lambda_model::Show::apply)).
//! 2. The compiler lays out the new show ([`plan::Layout`]): layers, tasks,
//!    the parameter slot index, the cost items of each task. This allocates
//!    no DSP state.
//! 3. Admission ([`cost::admit`]) checks the hard caps and the DSP budget
//!    and picks the fewest workers that fit. If the show does not fit, the
//!    client gets `Rejected` and the running plan continues.
//! 4. The compiler builds the plan ([`plan::Plan::build`]): every buffer and
//!    every enabled FX kernel, and the carry-over map from the previous plan.
//! 5. The control thread sends the plan on the plan ring, commits the show,
//!    increments the revision, records the change as a delta and sends it
//!    to every subscribed client. The store autosaves 1 s later.
//! 6. The lead installs the plan at its next block start (step 2 above).
//!    The old plan comes back on the return ring and the control thread
//!    drops it.
//!
//! A parameter set needs no admission: the control thread applies it to the
//! show, resolves it to a plan slot and pushes a record into the parameter
//! ring. Long ramps run on the control thread as a series of targets.
//!
//! Channel direct outputs read the pre-insert, pre-fader or post-fader
//! signal at channel width, without pan, with output latency compensation.
//! Only channels with a pre-insert output keep an extra tap buffer.
//!
//! [`EngineConfig::fx`] selects the kernels. Other FX instances stay in the
//! show with editable settings, but pass audio through bit-exactly, with no
//! latency, kernel cost or gain reduction.
//!
//! Plug-ins run in racks ([`rack`]) only with [`EngineConfig::racks`]: the
//! host's lanes and admission rules. A rack is pipelined by one block; the
//! pool wakes its workers after its layer
//! ([`Program::layer_done`](exec::Program::layer_done)).
//!
//! # Modules and owners
//!
//! | Module | Owner role |
//! | --- | --- |
//! | [`plan`] | compiler |
//! | [`runtime`] | runtime |
//! | [`cost`] | cost |
//! | [`control`], [`start`] and [`EngineConfig`] | control |
//! | [`store`], [`offline`] | store-offline |
//! | [`exec`] | finished |
//! | [`rack`] | rack |

pub mod control;
pub mod cost;
mod engine;
pub mod exec;
pub mod offline;
pub mod plan;
pub mod rack;
pub mod runtime;
pub mod store;

pub use control::EngineControl;
pub use engine::{DEFAULT_HISTORY, Engine, EngineConfig, FxKinds, StartError, start, start_strict};
