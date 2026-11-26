//! An in-process fake of the plug-in workers, for deterministic tests and
//! offline renders (owner: rack).
//!
//! [`FakeRacks`] is a [`RackHost`]. Each rack it opens gets a [`FakeRack`]
//! control and a lane whose "worker" runs inside [`RackLane::wake`], on the
//! thread that wakes it. So a render is deterministic for any worker count.
//! Each fake plug-in is a gain: parameter [`FAKE_GAIN`] at value `v` gives
//! `2v` (0.5 is unity; the default). The rack delays its output by the
//! latency it reports ([`FakeRack::set_latency`]).
//!
//! A test can make a rack's worker crash ([`FakeRack::crash`]: the next
//! read or publish faults), hang ([`FakeRack::hang`]: the next read is
//! late), take a time for each block ([`FakeRack::set_time`]: a slow worker;
//! a time over the rack's window is a miss), or change its latency, and
//! then replace the worker ([`FakeRack::replace`]). It can also set where a
//! rack runs ([`FakeRacks::set_runtime`]) and the live VM ports
//! ([`FakeRacks::set_vm_ports`]); by default every rack runs on Linux and
//! there is no VM.
//!
//! A slot that is off ([`RackLane::switch`]) passes audio with no gain. A
//! switch applies at once, or after a number of blocks
//! ([`FakeRack::set_switch_wait`]: a slow `DeactivateSlot`). As the host's
//! supervisor, the fake follows the newest request on its own clock: a
//! request that waits applies after its blocks also when the engine stops
//! asking (each `switch` and `publish` call is one block). A test can make
//! the host refuse switches for now ([`FakeRack::set_switch_unavailable`]:
//! a scan, or a supervisor that gave up).
//!
//! Every fake plug-in has an editor. It opens at once; a new worker closes
//! it, as a real window dies with its worker. A test turns a knob in it
//! with [`FakeRack::window_edit`]. The display text of the gain is its
//! value in two decimals.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use atomic_refcell::AtomicRefCell;
use lambda_dsp::Width;
use lambda_model::{FxId, PluginParamId, PluginPlatform, PluginRef};
use lambda_protocol::{EditorState, ParamText, PluginLive, PluginParam};

use super::{
    PluginNews, Publish, RackHost, RackKey, RackLane, RackRuntime, RackSpec, Read, Switch,
};
use crate::plan::Planar;

/// The gain parameter of every fake plug-in.
pub const FAKE_GAIN: PluginParamId = PluginParamId(1);

/// The most latency that a fake rack can report, in frames.
pub const MAX_FAKE_LATENCY: u32 = 4096;

/// The fake plug-ins: a native and a Windows gain.
pub fn fake_catalog() -> Vec<PluginRef> {
    [
        ("FA4E0000000000000000000000000001", PluginPlatform::Native),
        ("FA4E0000000000000000000000000002", PluginPlatform::Windows),
    ]
    .map(|(class_id, platform)| PluginRef {
        class_id: class_id.to_owned(),
        name: "Fake gain".to_owned(),
        vendor: "Lambda tests".to_owned(),
        version: "1.0.0".to_owned(),
        platform,
    })
    .to_vec()
}

/// A fake plug-in host. Clones share the same racks, so a test keeps a
/// clone to drive the racks that the engine opened.
#[derive(Clone, Debug, Default)]
pub struct FakeRacks {
    shared: Arc<Mutex<Shared>>,
}

#[derive(Debug, Default)]
struct Shared {
    racks: Vec<Arc<FakeRack>>,
    states: Vec<(FxId, Vec<u8>)>,
    values: Vec<(FxId, PluginParamId, f32)>,
    /// The runtime of the racks that hold each plug-in.
    runtimes: Vec<(FxId, RackRuntime)>,
    vm_ports: usize,
    /// The racks of the last built plan ([`RackHost::planned`]).
    planned: Vec<(RackKey, RackRuntime)>,
}

impl FakeRacks {
    /// A host with no racks.
    pub fn new() -> Self {
        Self::default()
    }

    fn shared(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The latest rack that holds `fx`.
    pub fn rack(&self, fx: FxId) -> Option<Arc<FakeRack>> {
        let shared = self.shared();
        shared
            .racks
            .iter()
            .rev()
            .find(|rack| rack.ids.contains(&fx))
            .cloned()
    }

    /// The racks opened so far.
    pub fn opened(&self) -> usize {
        self.shared().racks.len()
    }

    /// Every state that the engine sent ([`RackHost::set_state`]), in order.
    pub fn states(&self) -> Vec<(FxId, Vec<u8>)> {
        self.shared().states.clone()
    }

    /// Every value that the engine sent ([`RackHost::set_value`]), in
    /// order.
    pub fn values(&self) -> Vec<(FxId, PluginParamId, f32)> {
        self.shared().values.clone()
    }

    /// From now on, a rack that holds `fx` runs on `runtime`. The latest
    /// call for a plug-in of the rack wins.
    pub fn set_runtime(&self, fx: FxId, runtime: RackRuntime) {
        let mut shared = self.shared();
        shared.runtimes.retain(|(id, _)| *id != fx);
        shared.runtimes.push((fx, runtime));
    }

    /// The racks of the last plan that the engine built
    /// ([`RackHost::planned`]).
    pub fn planned(&self) -> Vec<(RackKey, RackRuntime)> {
        self.shared().planned.clone()
    }

    /// From now on, the host has `ports` live VM ports.
    pub fn set_vm_ports(&self, ports: usize) {
        self.shared().vm_ports = ports;
    }
}

impl RackHost for FakeRacks {
    fn catalog(&mut self) -> Vec<PluginRef> {
        fake_catalog()
    }

    fn params(&mut self, _fx: FxId, plugin: &PluginRef) -> Option<Vec<PluginParam>> {
        fake_catalog().contains(plugin).then(|| {
            vec![PluginParam {
                id: FAKE_GAIN,
                name: "Gain".to_owned(),
                unit: String::new(),
                default: 0.5,
                steps: 0,
                read_only: false,
                hidden: false,
                list: false,
                bypass: false,
            }]
        })
    }

    fn open(&mut self, rack: &RackSpec) -> Box<dyn RackLane> {
        let gains = rack
            .plugins
            .iter()
            .map(|fx| {
                let value = (fx.plugin.as_deref())
                    .and_then(|data| data.values.0.get(&FAKE_GAIN).copied())
                    .unwrap_or(0.5);
                AtomicU32::new((2.0 * value).to_bits())
            })
            .collect();
        let states = rack
            .plugins
            .iter()
            .map(|fx| {
                fx.plugin
                    .as_deref()
                    .map(|data| data.state.to_vec())
                    .unwrap_or_default()
            })
            .collect();
        let off = (0..u8::BITS)
            .zip(&rack.plugins)
            .filter(|(_, fx)| fx.disabled)
            .fold(0_u8, |off, (bit, _)| off | 1 << bit);
        let control = Arc::new(FakeRack {
            ids: rack.plugins.iter().map(|fx| fx.id).collect(),
            runtime: rack.runtime,
            width: rack.width,
            editors: rack
                .plugins
                .iter()
                .map(|_| AtomicBool::new(false))
                .collect(),
            texts: rack.plugins.iter().map(|_| AtomicU64::new(1)).collect(),
            news: Mutex::new(PluginNews::default()),
            gains,
            states: Mutex::new(states),
            latency: AtomicU32::new(0),
            time_ns: AtomicU64::new(0),
            crashed: AtomicBool::new(false),
            hung: AtomicBool::new(false),
            workers: AtomicU64::new(1),
            published: AtomicU64::new(0),
            off: AtomicU32::new(u32::from(off)),
            switch_wait: AtomicU32::new(0),
            switch_unavailable: AtomicBool::new(false),
            switches: AtomicU64::new(0),
        });
        self.shared().racks.push(Arc::clone(&control));
        let channels = rack.width.channels();
        let frames = rack.block.frames();
        let ring = usize::try_from(MAX_FAKE_LATENCY).unwrap_or(usize::MAX) + frames;
        Box::new(FakeLane {
            control,
            window: rack.window,
            worker: 0,
            work: AtomicRefCell::new(Work {
                input: Planar::new(channels, frames),
                output: Planar::new(channels, frames),
                rings: Planar::new(channels, ring),
                write: 0,
                bypass: 0,
                slot: Slot::Idle,
                latency: 0,
                time: Duration::ZERO,
            }),
            switching: None,
        })
    }

    fn set_value(&mut self, fx: FxId, param: PluginParamId, value: f32) {
        if param == FAKE_GAIN
            && let Some(rack) = self.rack(fx)
        {
            rack.set_gain(fx, value);
        }
        self.shared().values.push((fx, param, value));
    }

    fn set_state(&mut self, fx: FxId, state: &[u8]) {
        if let Some(rack) = self.rack(fx)
            && let Some(position) = rack.ids.iter().position(|id| *id == fx)
        {
            rack.lock_states()[position] = state.to_vec();
        }
        self.shared().states.push((fx, state.to_vec()));
    }

    fn save_state(&mut self, fx: FxId) -> Option<Vec<u8>> {
        let rack = self.rack(fx)?;
        let position = rack.ids.iter().position(|id| *id == fx)?;
        Some(rack.lock_states()[position].clone())
    }

    fn runtime(&mut self, key: &RackKey, _width: Width, _plugins: &[PluginRef]) -> RackRuntime {
        let shared = self.shared();
        (shared.runtimes.iter().rev())
            .find(|(fx, _)| key.fx.contains(fx))
            .map_or(RackRuntime::LINUX, |(_, runtime)| *runtime)
    }

    fn planned(&mut self, racks: &[(RackKey, RackRuntime)]) {
        self.shared().planned = racks.to_vec();
    }

    fn live_vm_ports(&mut self) -> usize {
        self.shared().vm_ports
    }

    fn editor(&mut self, fx: FxId, open: bool) -> bool {
        let Some(rack) = self.rack(fx) else {
            return false;
        };
        let Some(position) = rack.ids.iter().position(|id| *id == fx) else {
            return false;
        };
        let was_open = rack.editors[position].swap(open, Relaxed);
        if was_open && !open {
            let state = rack.lock_states()[position].clone();
            rack.lock_news().states.push((fx, state));
        }
        true
    }

    fn live(&mut self, fx: FxId, since: u64) -> Option<(PluginLive, u64)> {
        let rack = self.rack(fx)?;
        let position = rack.ids.iter().position(|id| *id == fx)?;
        let editor = if rack.editors[position].load(Relaxed) {
            EditorState::Open
        } else {
            EditorState::Closed
        };
        let mark = rack.texts[position].load(Relaxed);
        let value = f32::from_bits(rack.gains[position].load(Relaxed)) / 2.0;
        let texts = (mark > since)
            .then(|| ParamText {
                id: FAKE_GAIN,
                value,
                text: format!("{value:.2}"),
            })
            .into_iter()
            .collect();
        Some((
            PluginLive {
                editor,
                texts,
                params: true,
                touched: None,
                refused: None,
                unread: Vec::new(),
            },
            mark,
        ))
    }

    fn take_news(&mut self) -> PluginNews {
        let racks = self.shared().racks.clone();
        let mut news = PluginNews::default();
        for rack in racks {
            let mut taken = std::mem::take(&mut *rack.lock_news());
            news.values.append(&mut taken.values);
            news.states.append(&mut taken.states);
        }
        news
    }
}

/// The control of one fake rack: what its worker does next.
#[derive(Debug)]
pub struct FakeRack {
    ids: Vec<FxId>,
    runtime: RackRuntime,
    /// The width that the engine opened the rack at.
    width: Width,
    /// True while the editor of each plug-in is open.
    editors: Box<[AtomicBool]>,
    /// The display text mark of each plug-in: +1 for each gain change.
    texts: Box<[AtomicU64]>,
    /// Window edits and states that the engine did not take yet.
    news: Mutex<PluginNews>,
    /// The linear gain of each plug-in, as `f32` bits.
    gains: Box<[AtomicU32]>,
    /// The state of each plug-in, as the worker holds it.
    states: Mutex<Vec<Vec<u8>>>,
    latency: AtomicU32,
    /// The worker's time for each block, in nanoseconds; 0: it gives none.
    time_ns: AtomicU64,
    crashed: AtomicBool,
    hung: AtomicBool,
    /// The worker generation: +1 for each new worker.
    workers: AtomicU64,
    /// Requests published to this rack.
    published: AtomicU64,
    /// The slots that the worker runs off, one bit per plug-in.
    off: AtomicU32,
    /// The blocks that each switch waits before it applies.
    switch_wait: AtomicU32,
    /// True while the host answers [`Switch::Unavailable`].
    switch_unavailable: AtomicBool,
    /// Switches applied.
    switches: AtomicU64,
}

impl FakeRack {
    /// The plug-in instances of the rack, in signal order.
    pub fn ids(&self) -> &[FxId] {
        &self.ids
    }

    /// The runtime that the rack was opened with.
    pub fn runtime(&self) -> RackRuntime {
        self.runtime
    }

    /// The width that the engine opened the rack at.
    pub fn width(&self) -> Width {
        self.width
    }

    /// The worker crashes: the next read or publish faults.
    pub fn crash(&self) {
        self.crashed.store(true, Relaxed);
    }

    /// The worker hangs: it does not finish the next request.
    pub fn hang(&self) {
        self.hung.store(true, Relaxed);
    }

    /// The plug-ins now report `frames` of latency, at most
    /// [`MAX_FAKE_LATENCY`], and delay their output by it.
    pub fn set_latency(&self, frames: u32) {
        self.latency.store(frames.min(MAX_FAKE_LATENCY), Relaxed);
    }

    /// The worker takes `time` for each block from now on, and gives it with
    /// each read: a slow worker. A time over the rack's window is a miss.
    /// `Duration::ZERO` (the default): the worker gives no time.
    pub fn set_time(&self, time: Duration) {
        let nanos = u64::try_from(time.as_nanos()).unwrap_or(u64::MAX);
        self.time_ns.store(nanos, Relaxed);
    }

    /// A new worker and bank replace the old ones, as the supervisor does.
    pub fn replace(&self) {
        self.crashed.store(false, Relaxed);
        self.hung.store(false, Relaxed);
        for editor in &self.editors {
            editor.store(false, Relaxed);
        }
        self.workers.fetch_add(1, Relaxed);
    }

    /// The operator turns the gain of plug-in `fx` to `value` in its
    /// window: the worker takes it and reports it to the engine.
    pub fn window_edit(&self, fx: FxId, value: f32) {
        self.set_gain(fx, value);
        self.lock_news().values.push((fx, FAKE_GAIN, value));
    }

    /// True while the editor of plug-in `fx` is open.
    pub fn editor_open(&self, fx: FxId) -> bool {
        (self.ids.iter().position(|id| *id == fx))
            .is_some_and(|position| self.editors[position].load(Relaxed))
    }

    fn set_gain(&self, fx: FxId, value: f32) {
        if let Some(position) = self.ids.iter().position(|id| *id == fx) {
            self.gains[position].store((2.0 * value).to_bits(), Relaxed);
            self.texts[position].fetch_add(1, Relaxed);
        }
    }

    fn lock_news(&self) -> std::sync::MutexGuard<'_, PluginNews> {
        self.news.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Changes the state that the worker holds for plug-in `fx`, as a user
    /// of its editor would.
    pub fn edit_state(&self, fx: FxId, state: &[u8]) {
        if let Some(position) = self.ids.iter().position(|id| *id == fx) {
            self.lock_states()[position] = state.to_vec();
        }
    }

    /// Requests published to this rack so far.
    pub fn published(&self) -> u64 {
        self.published.load(Relaxed)
    }

    /// The slots that the worker runs off: bit `i` for plug-in `i`.
    pub fn off(&self) -> u8 {
        u8::try_from(self.off.load(Relaxed)).unwrap_or(u8::MAX)
    }

    /// Each switch of slots waits `blocks` blocks before it applies, as a
    /// slow `DeactivateSlot` or `ActivateSlot`; `u32::MAX`: it never does.
    /// A request that waits already applies when it has waited the new
    /// count.
    pub fn set_switch_wait(&self, blocks: u32) {
        self.switch_wait.store(blocks, Relaxed);
    }

    /// While `unavailable`, the host cannot switch slots now: it answers
    /// [`Switch::Unavailable`] and a waiting request does not advance.
    pub fn set_switch_unavailable(&self, unavailable: bool) {
        self.switch_unavailable.store(unavailable, Relaxed);
    }

    /// The switches of slots that the worker applied.
    pub fn switches(&self) -> u64 {
        self.switches.load(Relaxed)
    }

    fn lock_states(&self) -> std::sync::MutexGuard<'_, Vec<Vec<u8>>> {
        self.states.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Where the live request is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    Idle,
    Requested,
    Done,
}

/// The fake worker's memory: the bank slot and the plug-ins' delay lines.
#[derive(Debug)]
struct Work {
    input: Planar,
    output: Planar,
    /// One delay ring per side.
    rings: Planar,
    write: usize,
    bypass: u8,
    slot: Slot,
    /// The latency of the last processed request.
    latency: u32,
    /// The time of the last processed request; zero: none.
    time: Duration,
}

impl Work {
    /// Runs the plug-ins on the request: delay by `latency`, then each
    /// gain that is not bypassed.
    fn process(&mut self, latency: u32, gain: f32, time: Duration) {
        let ring = self.rings.frames();
        let delay = usize::try_from(latency).unwrap_or(0);
        let mut write = self.write;
        for ((input, output), history) in (self.input.iter())
            .zip(self.output.iter_mut())
            .zip(self.rings.iter_mut())
        {
            write = self.write;
            for (sample, out) in input.iter().zip(output.iter_mut()) {
                history[write] = *sample;
                *out = history[(write + ring - delay) % ring] * gain;
                write = (write + 1) % ring;
            }
        }
        self.write = write;
        self.latency = latency;
        self.time = time;
        self.slot = Slot::Done;
    }

    fn reset(&mut self) {
        self.rings.fill(0.0);
        self.write = 0;
        self.slot = Slot::Idle;
    }
}

impl FakeLane {
    /// One block of the host's work on the request that waits: it applies
    /// when it has waited [`FakeRack::set_switch_wait`] blocks.
    fn advance(&mut self) {
        let control = &self.control;
        let Some((off, waited)) = self.switching else {
            return;
        };
        if control.switch_unavailable.load(Relaxed) {
            return;
        }
        if waited < control.switch_wait.load(Relaxed) {
            self.switching = Some((off, waited + 1));
            return;
        }
        self.switching = None;
        if control.off.swap(u32::from(off), Relaxed) != u32::from(off) {
            control.switches.fetch_add(1, Relaxed);
        }
    }
}

/// The lane of one fake rack.
struct FakeLane {
    control: Arc<FakeRack>,
    /// The rack's least worker window ([`RackSpec::window`]).
    window: Duration,
    /// The worker generation that this lane uses.
    worker: u64,
    work: AtomicRefCell<Work>,
    /// The newest switch request that waits, and the blocks that it has
    /// waited.
    switching: Option<(u8, u32)>,
}

impl RackLane for FakeLane {
    fn read(&mut self, output: &mut Planar) -> Read {
        if self.control.crashed.load(Relaxed) {
            return Read::Fault;
        }
        let mut work = self.work.borrow_mut();
        if work.slot != Slot::Done || work.time > self.window {
            return Read::Late;
        }
        for (to, from) in output.iter_mut().zip(work.output.iter()) {
            to.copy_from_slice(from);
        }
        work.slot = Slot::Idle;
        Read::Ready {
            latency: work.latency,
            time: (!work.time.is_zero()).then_some(work.time),
        }
    }

    fn publish(&mut self, input: &Planar, bypass: u8) -> Publish {
        if self.control.crashed.load(Relaxed) {
            return Publish::Fault;
        }
        let mut work = self.work.borrow_mut();
        if work.slot != Slot::Idle {
            return Publish::Fault;
        }
        for (to, from) in work.input.iter_mut().zip(input.iter()) {
            to.copy_from_slice(from);
        }
        work.bypass = bypass;
        work.slot = Slot::Requested;
        drop(work);
        self.control.published.fetch_add(1, Relaxed);
        self.advance();
        Publish::Sent
    }

    fn switch(&mut self, off: u8) -> Switch {
        let control = &self.control;
        if control.crashed.load(Relaxed) {
            return Switch::Fault;
        }
        match self.switching {
            Some((wanted, _)) if wanted == off => {}
            None if u32::from(off) == control.off.load(Relaxed) => return Switch::Done,
            // The newest request replaces the one that waits.
            _ => self.switching = Some((off, 0)),
        }
        if control.switch_unavailable.load(Relaxed) {
            return Switch::Unavailable;
        }
        self.advance();
        if self.switching.is_none() {
            Switch::Done
        } else {
            Switch::Waiting
        }
    }

    fn fresh_worker(&mut self) -> bool {
        let worker = self.control.workers.load(Relaxed);
        if worker == self.worker || self.control.crashed.load(Relaxed) {
            return false;
        }
        self.worker = worker;
        self.work.borrow_mut().reset();
        // A new worker starts with the slots asked last.
        if let Some((off, _)) = self.switching.take() {
            self.control.off.store(u32::from(off), Relaxed);
        }
        true
    }

    fn wake(&self) {
        let control = &self.control;
        if control.crashed.load(Relaxed) || control.hung.load(Relaxed) {
            return;
        }
        let mut work = self.work.borrow_mut();
        if work.slot != Slot::Requested {
            return;
        }
        let passes = work.bypass | control.off();
        let gain = (0..u8::BITS)
            .zip(control.gains.iter())
            .filter(|(bit, _)| passes & (1 << bit) == 0)
            .map(|(_, gain)| f32::from_bits(gain.load(Relaxed)))
            .product();
        let time = Duration::from_nanos(control.time_ns.load(Relaxed));
        work.process(control.latency.load(Relaxed), gain, time);
    }

    /// A block time over the window is a miss.
    fn set_window(&mut self, window: Duration) {
        self.window = window;
    }
}
