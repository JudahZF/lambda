//! Where a rack runs (plan section 08): the host's answer to the compiler's runtime query.
//!
//! [`VmView::choose`] is a pure function, so a candidate show that admission refuses
//! leaves nothing behind. It reads:
//!
//! - the [`Table`]: the runtime of each rack of the last built plan. This is the sticky
//!   runtime of a rack;
//! - the [`VmView`]: the VM's report, catalogue and generation, and the open VM lanes.
//!   The supervisor keeps it;
//! - the [`Pass`]: who compiles.

use std::collections::HashMap;

use lambda_engine::rack::{NoRuntime, RackKey, RackRuntime, RuntimeKind};
use lambda_model::{PluginPlatform, PluginRef, Width};
use lambda_protocol::VmReport;

use super::catalog::{self, Entry};

/// The runtime of each rack of the last plan that the engine built.
pub(super) type Table = HashMap<RackKey, RackRuntime>;

/// Who compiles the show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Pass {
    /// An operator's edit. A rack without a runtime stays so: a promotion must not refuse
    /// an edit that has nothing to do with it.
    #[default]
    Operator,
    /// A host-started recompile. A rack without a runtime goes to the VM again when the
    /// reason has gone (a promotion).
    Promote,
    /// The second try of a host-started recompile that admission refused: the required
    /// changes only. They never add load.
    Hold,
}

/// One open VM lane in [`VmView::lanes`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct VmLane {
    pub(super) key: RackKey,
    pub(super) width: Width,
    pub(super) epoch: u64,
    pub(super) dead: bool,
}

/// What the control thread knows of the VM.
#[derive(Debug, Default)]
pub(super) struct VmView {
    /// The VM's state, ports and update, as the host report gives them. `None`: the host has
    /// no VM.
    pub(super) report: Option<VmReport>,
    /// The plug-ins installed in the VM.
    pub(super) entries: Vec<Entry>,
    /// Counts the starts and the stops of the VM.
    pub(super) generation: u64,
    /// Counts, in one generation, the times a VM rack without a lane can try again: a port
    /// died or came free.
    pub(super) serial: u32,
    /// The open VM lanes, by supervisor rack ID so a closing lane never removes a
    /// replacement lane of the same key and epoch.
    pub(super) lanes: HashMap<u64, VmLane>,
}

impl VmView {
    /// The epoch of a VM lane that opens now.
    fn fresh(&self) -> u64 {
        (self.generation << 32) | u64::from(self.serial)
    }

    /// The runtime of the rack `key` with `plugins`.
    ///
    /// A new rack runs in the VM if every plug-in is a Windows plug-in in the VM catalogue
    /// (decision 14.4), else on Linux, as before the VM. A rack keeps the runtime that
    /// `table` has for it, with these changes for a rack of the VM:
    ///
    /// - A lane that is open on a live port stays. A rack without such a lane gets the
    ///   epoch of now, so it opens a lane again after a VM start, a dead port or a free
    ///   port.
    /// - A dead port moves the rack to a free port, else gives runtime none until the
    ///   next VM generation.
    /// - More VM racks than live ports: the racks without a lane get runtime none.
    /// - A D: image of another release gives runtime none.
    /// - A rack with runtime none goes to the VM again only in [`Pass::Promote`].
    pub(super) fn choose(
        &self,
        table: &Table,
        pass: Pass,
        key: &RackKey,
        width: Width,
        plugins: &[PluginRef],
    ) -> RackRuntime {
        let stored = table.get(key).copied();
        let Some(report) = &self.report else {
            return RackRuntime::LINUX;
        };
        let in_vm = !plugins.is_empty()
            && plugins.iter().all(|plugin| {
                plugin.platform == PluginPlatform::Windows
                    && catalog::find(&self.entries, plugin).is_some()
            });
        let none = |reason| RackRuntime {
            kind: RuntimeKind::None(reason),
            epoch: self.generation,
        };
        let vm = |epoch| RackRuntime {
            kind: RuntimeKind::Vm,
            epoch,
        };
        let live = usize::from(report.ports).saturating_sub(report.dead_ports.len());
        match stored.map(|runtime| (runtime.kind, runtime.epoch)) {
            Some((RuntimeKind::Linux, _)) => RackRuntime::LINUX,
            None if !in_vm => RackRuntime::LINUX,
            _ if report.update_needed => none(NoRuntime::VmUpdate),
            Some((RuntimeKind::Vm, epoch)) => {
                let mut found = false;
                let mut alive = false;
                for lane in (self.lanes.values())
                    .filter(|lane| lane.key == *key && lane.width == width && lane.epoch == epoch)
                {
                    found = true;
                    if !lane.dead {
                        alive = true;
                        break;
                    }
                }
                if alive {
                    vm(epoch)
                } else if found {
                    let held = self.lanes.values().filter(|lane| !lane.dead).count();
                    if pass != Pass::Hold && live > held {
                        vm(self.fresh())
                    } else {
                        none(NoRuntime::DeadPort)
                    }
                } else {
                    let racks = (table.values())
                        .filter(|runtime| runtime.kind == RuntimeKind::Vm)
                        .count();
                    if racks > live {
                        none(NoRuntime::NotAdmitted)
                    } else {
                        vm(self.fresh())
                    }
                }
            }
            Some((RuntimeKind::None(NoRuntime::DeadPort), epoch)) if epoch == self.generation => {
                none(NoRuntime::DeadPort)
            }
            Some((RuntimeKind::None(_), _)) if !in_vm => none(NoRuntime::NotInstalled),
            Some((RuntimeKind::None(_), _)) => match (pass, stored) {
                (Pass::Operator, Some(stored)) => stored,
                (Pass::Hold, _) => none(NoRuntime::NotAdmitted),
                _ => vm(self.fresh()),
            },
            None => vm(self.fresh()),
        }
    }
}

#[cfg(test)]
mod tests {
    use lambda_model::{ChannelId, FxId, StripRef};
    use lambda_protocol::VmState;
    use sp_supervisor::BundleFingerprint;

    use super::*;

    fn plugin(class_id: &str, platform: PluginPlatform) -> PluginRef {
        PluginRef {
            class_id: class_id.into(),
            name: class_id.into(),
            vendor: "Test".into(),
            version: "1".into(),
            platform,
        }
    }

    /// A VM of generation 3 with `ports` ports and `plugins` installed.
    fn vm_view(ports: u16, plugins: &[PluginRef]) -> VmView {
        VmView {
            report: Some(VmReport {
                state: VmState::Ready,
                ports,
                dead_ports: Vec::new(),
                update_needed: false,
                installing: false,
            }),
            entries: plugins
                .iter()
                .map(|plugin| Entry {
                    plugin: plugin.clone(),
                    bundle: format!("C:\\VST3\\{}.vst3", plugin.name).into(),
                    fingerprint: BundleFingerprint {
                        algorithm: "test".into(),
                        digest: "0".into(),
                    },
                    inputs: 2,
                    outputs: 2,
                    events: false,
                    vm: true,
                    editor: false,
                    params: Vec::new(),
                })
                .collect(),
            generation: 3,
            serial: 0,
            lanes: HashMap::new(),
        }
    }

    fn key() -> RackKey {
        RackKey {
            strip: StripRef::Channel(ChannelId::generate()),
            fx: vec![FxId::generate()],
        }
    }

    const fn vm(epoch: u64) -> RackRuntime {
        RackRuntime {
            kind: RuntimeKind::Vm,
            epoch,
        }
    }

    const fn none(reason: NoRuntime, epoch: u64) -> RackRuntime {
        RackRuntime {
            kind: RuntimeKind::None(reason),
            epoch,
        }
    }

    const GEN3: u64 = 3 << 32;

    #[test]
    fn a_new_rack_runs_in_the_vm_only_if_every_plugin_is_in_the_vm_catalogue() {
        let ilok = plugin("A1", PluginPlatform::Windows);
        let other = plugin("B2", PluginPlatform::Windows);
        let native = plugin("C3", PluginPlatform::Native);
        let view = vm_view(2, std::slice::from_ref(&ilok));
        let table = Table::new();
        let choose = |plugins: &[PluginRef]| {
            view.choose(&table, Pass::Operator, &key(), Width::Stereo, plugins)
        };

        assert_eq!(choose(std::slice::from_ref(&ilok)), vm(GEN3));
        assert_eq!(choose(&[ilok.clone(), other]), RackRuntime::LINUX);
        assert_eq!(choose(&[ilok.clone(), native]), RackRuntime::LINUX);
        assert_eq!(
            VmView::default().choose(&table, Pass::Operator, &key(), Width::Stereo, &[ilok]),
            RackRuntime::LINUX,
            "a host without a VM"
        );
    }

    /// The sticky rules: a rack keeps its kind, a VM rack keeps the lane that it has, and
    /// a VM rack without a lane opens one again when the VM or a port changed.
    #[test]
    fn a_rack_keeps_its_runtime_and_a_vm_rack_without_a_lane_tries_again() {
        let ilok = plugin("A1", PluginPlatform::Windows);
        let rack = std::slice::from_ref(&ilok);
        let mut view = vm_view(2, rack);
        let key = key();
        let stored = |runtime| Table::from([(key.clone(), runtime)]);
        let pass = Pass::Operator;

        // A Linux rack stays on Linux when its plug-ins appear in the VM.
        let linux = stored(RackRuntime::LINUX);
        assert_eq!(
            view.choose(&linux, pass, &key, Width::Stereo, rack),
            RackRuntime::LINUX
        );

        // Its lane is open: the rack keeps it, also after another rack's port event.
        let table = stored(vm(GEN3));
        view.lanes.insert(
            1,
            VmLane {
                key: key.clone(),
                width: Width::Mono,
                epoch: GEN3,
                dead: false,
            },
        );
        view.serial = 1;
        assert_eq!(view.choose(&table, pass, &key, Width::Mono, rack), vm(GEN3));

        // A format change opens a second lane under the same key and epoch; closing the
        // old lane must leave the replacement registered.
        view.lanes.insert(
            2,
            VmLane {
                key: key.clone(),
                width: Width::Stereo,
                epoch: GEN3,
                dead: false,
            },
        );
        view.lanes.remove(&1);
        assert_eq!(
            view.choose(&table, pass, &key, Width::Stereo, rack),
            vm(GEN3)
        );

        // An alive mono lane must not mask a dead stereo replacement under the same
        // key and epoch.
        view.lanes.insert(
            3,
            VmLane {
                key: key.clone(),
                width: Width::Mono,
                epoch: GEN3,
                dead: false,
            },
        );
        view.lanes.get_mut(&2).unwrap().dead = true;
        view.report.as_mut().unwrap().dead_ports = vec![1];
        assert_eq!(
            view.choose(&table, Pass::Promote, &key, Width::Stereo, rack),
            none(NoRuntime::DeadPort, 3)
        );
        view.report.as_mut().unwrap().dead_ports.clear();

        // No lane (the open found no free port): the same epoch until a port comes free.
        view.lanes.clear();
        view.serial = 0;
        assert_eq!(
            view.choose(&table, pass, &key, Width::Stereo, rack),
            vm(GEN3)
        );
        view.serial = 1;
        assert_eq!(
            view.choose(&table, pass, &key, Width::Stereo, rack),
            vm(GEN3 | 1)
        );

        // A new VM generation: a new lane for every VM rack.
        view.generation = 4;
        assert_eq!(
            view.choose(&table, pass, &key, Width::Stereo, rack),
            vm((4 << 32) | 1)
        );

        // A D: image of another release needs a VM restart.
        view.report.as_mut().unwrap().update_needed = true;
        assert_eq!(
            view.choose(&table, pass, &key, Width::Stereo, rack),
            none(NoRuntime::VmUpdate, 4)
        );
    }

    /// Defect: the retry of a refused recompile gave the same answers, so it was refused
    /// again. Only [`Pass::Promote`] takes a rack from runtime none to the VM; the retry
    /// and an operator's edit keep it none.
    #[test]
    fn only_a_promotion_takes_a_rack_from_none_to_the_vm() {
        let ilok = plugin("A1", PluginPlatform::Windows);
        let rack = std::slice::from_ref(&ilok);
        let view = vm_view(2, rack);
        let key = key();
        let held = none(NoRuntime::NotAdmitted, 3);
        let table = Table::from([(key.clone(), held)]);

        assert_eq!(
            view.choose(&table, Pass::Promote, &key, Width::Stereo, rack),
            vm(GEN3)
        );
        assert_eq!(
            view.choose(&table, Pass::Hold, &key, Width::Stereo, rack),
            held
        );
        assert_eq!(
            view.choose(&table, Pass::Operator, &key, Width::Stereo, rack),
            held
        );

        // Uninstalled from the VM: none, with that reason.
        let empty = vm_view(2, &[]);
        assert_eq!(
            empty.choose(&table, Pass::Promote, &key, Width::Stereo, rack),
            none(NoRuntime::NotInstalled, 3)
        );
    }

    /// Defect: a rack whose port died came back as "dead port" after a VM restart, for
    /// ever. A dead port moves the rack to a free port, else the rack has runtime none
    /// until the next VM generation, and then it runs in the VM again.
    #[test]
    fn a_dead_port_moves_the_rack_or_holds_it_until_the_next_vm_generation() {
        let ilok = plugin("A1", PluginPlatform::Windows);
        let rack = std::slice::from_ref(&ilok);
        let mut view = vm_view(2, rack);
        let (key, other) = (key(), key());
        let mut table = Table::from([(key.clone(), vm(GEN3)), (other.clone(), vm(GEN3))]);
        view.lanes.insert(
            1,
            VmLane {
                key: other.clone(),
                width: Width::Stereo,
                epoch: GEN3,
                dead: false,
            },
        );

        // Port 0 dies under `key`: the supervisor marks the lane and counts the event.
        view.lanes.insert(
            2,
            VmLane {
                key: key.clone(),
                width: Width::Stereo,
                epoch: GEN3,
                dead: true,
            },
        );
        view.report.as_mut().unwrap().dead_ports = vec![0];
        view.serial = 1;
        let dead = none(NoRuntime::DeadPort, 3);
        assert_eq!(
            view.choose(&table, Pass::Promote, &key, Width::Stereo, rack),
            dead
        );
        assert_eq!(
            view.choose(&table, Pass::Promote, &other, Width::Stereo, rack),
            vm(GEN3)
        );

        // With a third, free port the rack moves: a new epoch, so a new lane.
        view.report.as_mut().unwrap().ports = 3;
        assert_eq!(
            view.choose(&table, Pass::Promote, &key, Width::Stereo, rack),
            vm(GEN3 | 1)
        );
        assert_eq!(
            view.choose(&table, Pass::Hold, &key, Width::Stereo, rack),
            dead
        );
        view.report.as_mut().unwrap().ports = 2;

        // The plan with the rack at none runs; its dead lane closed.
        table.insert(key.clone(), dead);
        view.lanes.remove(&2);
        assert_eq!(
            view.choose(&table, Pass::Promote, &key, Width::Stereo, rack),
            dead
        );

        // The operator restarts the VM: every port lives again.
        view.generation = 5;
        view.lanes.clear();
        view.report.as_mut().unwrap().dead_ports.clear();
        assert_eq!(
            view.choose(&table, Pass::Promote, &key, Width::Stereo, rack),
            vm((5 << 32) | 1)
        );
    }

    /// A port that died without a rack on it leaves more VM racks than live ports. The
    /// racks without a lane give way, so the next operator edit is not refused for ports.
    #[test]
    fn with_more_vm_racks_than_live_ports_the_racks_without_a_lane_get_none() {
        let ilok = plugin("A1", PluginPlatform::Windows);
        let rack = std::slice::from_ref(&ilok);
        let mut view = vm_view(2, rack);
        let (with_lane, without) = (key(), key());
        let table = Table::from([(with_lane.clone(), vm(GEN3)), (without.clone(), vm(GEN3))]);
        view.lanes.insert(
            1,
            VmLane {
                key: with_lane.clone(),
                width: Width::Stereo,
                epoch: GEN3,
                dead: false,
            },
        );
        view.report.as_mut().unwrap().dead_ports = vec![1];

        assert_eq!(
            view.choose(&table, Pass::Operator, &without, Width::Stereo, rack),
            none(NoRuntime::NotAdmitted, 3)
        );
        assert_eq!(
            view.choose(&table, Pass::Operator, &with_lane, Width::Stereo, rack),
            vm(GEN3)
        );
    }
}
