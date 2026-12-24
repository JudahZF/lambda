//! Engine start: the top-level types that the host uses (owner: control).

use std::sync::Arc;

use lambda_dsp::FxKind;
use lambda_model::{ModelError, PluginPlatform, Show, ShowId};
use lambda_protocol::{Backend, EngineId, Reason};

use crate::control::EngineControl;
use crate::cost::{self, CostModel, Policy};
use crate::exec::{self, PoolConfig, RealTime, WorkerHooks};
use crate::plan::{Layout, Plan, PlanConfig, PlanId, admit_batched};
use crate::rack::RackConfig;
use crate::runtime::{self, IoSide, Lead};
use crate::store::ShowStore;

/// The default length of the delta history, in deltas.
pub const DEFAULT_HISTORY: usize = 1024;

/// The FX kinds this engine runs. Other kinds remain pass-through placeholders.
///
/// It also holds the plug-in platforms that run when [`FxKind::Plugin`]
/// runs: a plug-in of another platform is a placeholder too, and makes no
/// rack. Every platform runs by default. And it says if the automix groups
/// run (`spec/dsp/automix.md`): the automixer is no FX kind, but an engine
/// that does not run it keeps its groups as placeholders in the same way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FxKinds {
    kinds: u32,
    /// One bit per [`PluginPlatform`] that does not run.
    skipped: u8,
    /// True if the automix groups run.
    automix: bool,
}

impl FxKinds {
    /// No kernels enabled.
    pub const NONE: Self = Self {
        kinds: 0,
        skipped: 0,
        automix: false,
    };
    /// Every kernel in the catalogue and the automix enabled.
    pub const ALL: Self = {
        let mut kinds = 0;
        let mut i = 0;
        while i < FxKind::ALL.len() {
            kinds |= 1 << FxKind::ALL[i] as u32;
            i += 1;
        }
        Self {
            kinds,
            skipped: 0,
            automix: true,
        }
    };

    /// True when this kind runs a kernel.
    pub const fn contains(self, kind: FxKind) -> bool {
        self.kinds & (1 << kind as u32) != 0
    }

    /// Enables or disables one kind.
    #[must_use]
    pub const fn with(self, kind: FxKind, enabled: bool) -> Self {
        let bit = 1 << kind as u32;
        Self {
            kinds: if enabled {
                self.kinds | bit
            } else {
                self.kinds & !bit
            },
            skipped: self.skipped,
            automix: self.automix,
        }
    }

    /// True when plug-ins of `platform` run in racks.
    pub const fn runs_plugins(self, platform: PluginPlatform) -> bool {
        self.contains(FxKind::Plugin) && self.skipped & (1 << platform as u8) == 0
    }

    /// Runs the plug-ins of `platform` in racks, or keeps them as
    /// placeholders.
    #[must_use]
    pub const fn with_platform(self, platform: PluginPlatform, enabled: bool) -> Self {
        let bit = 1 << platform as u8;
        Self {
            kinds: self.kinds,
            skipped: if enabled {
                self.skipped & !bit
            } else {
                self.skipped | bit
            },
            automix: self.automix,
        }
    }

    /// True when the automix groups run.
    pub const fn runs_automix(self) -> bool {
        self.automix
    }

    /// Runs the automix groups, or keeps them as placeholders: every member
    /// passes at unity gain.
    #[must_use]
    pub const fn with_automix(self, enabled: bool) -> Self {
        Self {
            automix: enabled,
            ..self
        }
    }
}

impl Default for FxKinds {
    fn default() -> Self {
        Self::ALL
    }
}

impl FromIterator<FxKind> for FxKinds {
    fn from_iter<T: IntoIterator<Item = FxKind>>(kinds: T) -> Self {
        kinds
            .into_iter()
            .fold(Self::NONE, |set, kind| set.with(kind, true))
    }
}

/// How to start an engine. The host fills it from the active backend and
/// its settings.
#[derive(Debug)]
pub struct EngineConfig {
    /// The stable engine ID.
    pub engine: EngineId,
    /// The device rate, block size and I/O channel counts. Fixed for the
    /// life of the engine: the host restarts the engine when they change.
    pub plan: PlanConfig,
    /// Enabled kernels. The default runs every catalogue kind.
    /// [`FxKind::Plugin`] runs only with [`EngineConfig::racks`].
    pub fx: FxKinds,
    /// True if the engine runs AES67 shows. False models an engine without
    /// AES67, such as the Qubit role: an AES67 show does not run there, and
    /// admission says why ([`lambda_protocol::Limit::Aes67`]).
    pub aes67: bool,
    /// The pool size, worker choice and DSP budget.
    pub policy: Policy,
    /// Real-time priority for the pool helpers, or `None` (offline).
    pub realtime: Option<RealTime>,
    /// A calibrated cost model for `plan.rate`, `plan.block` and this hardware.
    /// The host loads a matching stored table or calls [`cost::calibrate`] at
    /// first start and after a rate, block size or hardware change.
    /// [`CostModel::estimate`] is for tests, not live admission.
    pub costs: CostModel,
    /// The I/O backends, for the capabilities.
    pub backends: Vec<Backend>,
    /// The show store, or `None` for no autosave and no show library.
    pub store: Option<ShowStore>,
    /// The length of the delta history, in deltas.
    pub history: usize,
    /// How the engine runs plug-in racks: the host side and the admission
    /// rules. `None`: plug-ins are placeholders (pass-through, settings
    /// kept), as on the Qubit role.
    pub racks: Option<RackConfig>,
}

/// A started engine. The host moves each part to its thread.
pub struct Engine {
    /// The control thread's part.
    pub control: EngineControl,
    /// The I/O callback's part.
    pub io: IoSide,
    /// The DSP lead's part.
    pub lead: Lead,
}

/// An engine did not start.
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    /// The show breaks a model rule.
    #[error("the show is not valid: {0}")]
    Invalid(#[from] ModelError),
    /// The show does not fit this engine.
    #[error("the show does not fit this engine ({} reasons)", .0.len())]
    Rejected(Vec<Reason>),
    /// A DSP worker did not start.
    #[error(transparent)]
    Pool(#[from] exec::StartError),
}

/// Starts an engine, even when the saved show does not fit the active backend.
/// A saved show over its DSP budget plays with its excess visible in the
/// capabilities. Other failures keep the show on the control side and run silence.
/// [`EngineControl::unadmitted`] gives the reasons. A fitting transaction or
/// show load installs the real plan. No startup autosave replaces the saved show.
/// Control thread; allocates and makes a new run ID.
///
/// To restore the show of the last run, load it with
/// [`ShowStore::recover_running`].
/// Use [`start_strict`] when silence is not an acceptable fallback.
///
/// # Errors
///
/// The show is not valid, or a pool helper did not start.
pub fn start<H: WorkerHooks>(
    config: EngineConfig,
    show: Show,
    hooks: H,
) -> Result<Engine, StartError> {
    start_inner(config, show, hooks, false)
}

/// Starts only if `show` fits. Offline renders use this to reject missing audio.
/// Control thread; allocates.
///
/// # Errors
///
/// The show is not valid or does not fit, or a pool helper did not start.
pub fn start_strict<H: WorkerHooks>(
    config: EngineConfig,
    show: Show,
    hooks: H,
) -> Result<Engine, StartError> {
    start_inner(config, show, hooks, true)
}

fn start_inner<H: WorkerHooks>(
    mut config: EngineConfig,
    show: Show,
    hooks: H,
    strict: bool,
) -> Result<Engine, StartError> {
    show.validate()?;
    config.fx = config.fx.with(
        FxKind::Plugin,
        config.fx.contains(FxKind::Plugin) && config.racks.is_some(),
    );
    let mut layout = Layout::new(&show, config.plan, config.fx);
    if let Some(racks) = &mut config.racks {
        layout.ask_runtimes(&show, &mut *racks.host);
    }
    let clock = cost::clock_io(&config.backends, &show.clock, config.plan.io);
    let admitted = admit_batched(
        &show,
        &mut layout,
        &config.costs,
        clock,
        cost::Schedule {
            policy: config.policy,
            previous_ns: if strict { 0 } else { u64::MAX },
        },
        config.aes67,
        config.racks.as_ref().map(|racks| &racks.rules),
    );
    let (plan, admission, unadmitted) = match admitted {
        Ok(admission) => {
            let host = config.racks.as_mut().map(|racks| &mut *racks.host);
            let plan = Plan::build(PlanId(1), layout, &show, admission.workers, None, host);
            (plan, admission, None)
        }
        Err(reasons) if strict => return Err(StartError::Rejected(reasons)),
        Err(mut reasons) => {
            for reason in &mut reasons {
                if reason.limit == lambda_protocol::Limit::DspBudget {
                    reason.objects = show
                        .strips()
                        .map(|strip| strip.strip_ref().into())
                        .chain(show.fx.iter().map(|fx| lambda_model::ObjectRef::Fx(fx.id)))
                        .collect();
                }
            }
            let silent = Show::new(
                ShowId::generate(),
                "Silence",
                config.plan.rate,
                show.clock.clone(),
            );
            let layout = Layout::new(&silent, config.plan, config.fx);
            // The silence task only clears preallocated output buffers. It can
            // run even when the host's stored cost table is incompatible.
            let admission = cost::Admission {
                workers: 1,
                bound_ns: 0,
                budget_ns: u64::try_from(
                    config.plan.period().as_nanos() * u128::from(config.policy.budget.get()) / 100,
                )
                .unwrap_or(u64::MAX),
            };
            let plan = Plan::build(PlanId(1), layout, &silent, admission.workers, None, None);
            (plan, admission, Some(reasons))
        }
    };
    let plan = Arc::new(plan);
    let pool = PoolConfig {
        workers: config.policy.pool,
        realtime: config.realtime,
    };
    let (link, io, lead) = runtime::start(Arc::clone(&plan), clock, pool, hooks)?;
    let control = EngineControl::new(config, show, link, plan, admission, unadmitted, clock);
    Ok(Engine { control, io, lead })
}
