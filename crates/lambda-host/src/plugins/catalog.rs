//! The plug-ins that the host can load: the supported results of
//! Superposition's isolated scanner (`sp_supervisor::Scanner`), and of the
//! scans that the Windows VM's agent runs, as Lambda plug-in references.

use std::path::PathBuf;

use lambda_model::{PluginParamId, PluginPlatform, PluginRef};
use lambda_protocol::PluginParam;
use sp_supervisor::{BundleFingerprint, CachedScan};

/// One loadable plug-in class.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Entry {
    /// The Lambda reference.
    pub(super) plugin: PluginRef,
    /// The bundle.
    pub(super) bundle: PathBuf,
    /// The bundle fingerprint, for the quarantine.
    pub(super) fingerprint: BundleFingerprint,
    /// Channels of the main audio input and output buses.
    pub(super) inputs: u8,
    pub(super) outputs: u8,
    /// True if the class has an event input.
    pub(super) events: bool,
    /// True if the plug-in is installed in the Windows VM: `bundle` is a guest path.
    pub(super) vm: bool,
    /// True if the class has its own editor window.
    pub(super) editor: bool,
    /// The parameters, as the scan saw them. The scan has no hidden or list
    /// flag; the running plug-in gives them ([`super::live`]).
    pub(super) params: Vec<PluginParam>,
}

impl Entry {
    /// The bundle path as the worker sees it: through Wine's `Z:` drive for
    /// a Windows worker under Wine, as it is for a native or a VM worker.
    pub(super) fn bundle_argument(&self) -> String {
        #[cfg(target_os = "linux")]
        if self.plugin.platform == PluginPlatform::Windows && !self.vm {
            return sp_wine::WineEnvironment::windows_path(&self.bundle);
        }
        self.bundle.display().to_string()
    }
}

/// The insert-capable classes of every supported scan: a main audio input
/// and output of one or two channels. Windows classes only on Linux, which
/// runs them under Wine or in the Windows VM; `vm` marks scans from the VM.
pub(super) fn entries<'a>(scans: impl Iterator<Item = &'a CachedScan>, vm: bool) -> Vec<Entry> {
    let mut entries = Vec::new();
    for scan in scans.filter(|scan| scan.is_supported()) {
        let platform = match scan.platform {
            sp_supervisor::PluginPlatform::Native => PluginPlatform::Native,
            sp_supervisor::PluginPlatform::Windows if cfg!(target_os = "linux") => {
                PluginPlatform::Windows
            }
            sp_supervisor::PluginPlatform::Windows => continue,
        };
        for class in &scan.metadata.classes {
            let inputs = (class.buses.inputs.iter())
                .find(|bus| bus.main && !bus.event)
                .map_or(0, |bus| bus.channels);
            let outputs = (class.buses.outputs.iter())
                .find(|bus| bus.main && !bus.event)
                .map_or(0, |bus| bus.channels);
            if !(1..=2).contains(&inputs) || !(1..=2).contains(&outputs) {
                continue;
            }
            let plugin = PluginRef {
                class_id: class.identity.unique_id.clone(),
                name: class.identity.name.clone(),
                vendor: class.identity.vendor.clone(),
                version: class.version.clone(),
                platform,
            };
            if !plugin.is_valid() || entries.iter().any(|entry: &Entry| entry.plugin == plugin) {
                continue;
            }
            entries.push(Entry {
                plugin,
                bundle: scan.bundle.clone(),
                fingerprint: scan.fingerprint.clone(),
                inputs,
                outputs,
                events: class.buses.inputs.iter().any(|bus| bus.event),
                vm,
                // A VM plug-in's window opens on the VM screen, which no client shows yet.
                editor: class.editor_supported && !vm,
                params: class
                    .parameters
                    .iter()
                    .map(|param| PluginParam {
                        id: PluginParamId(param.id),
                        name: param.name.clone(),
                        unit: param.unit.clone(),
                        #[allow(clippy::cast_possible_truncation)]
                        default: param.default_normalized.unwrap_or(0.0) as f32,
                        steps: param.step_count,
                        read_only: param.read_only,
                        hidden: false,
                        list: false,
                        bypass: param.bypass,
                    })
                    .collect(),
            });
        }
    }
    entries
}

/// The entry of `plugin`: the same class ID and platform. The name, vendor
/// and version may differ (a newer build of the same class).
pub(super) fn find<'a>(entries: &'a [Entry], plugin: &PluginRef) -> Option<&'a Entry> {
    entries
        .iter()
        .find(|entry| entry.plugin == *plugin)
        .or_else(|| {
            entries.iter().find(|entry| {
                entry.plugin.class_id == plugin.class_id && entry.plugin.platform == plugin.platform
            })
        })
}
