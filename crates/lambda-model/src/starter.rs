//! Starter shows: the content of a new show, and the Standard channel
//! template.

use lambda_catalogue::{FxKind, Width};
use minicbor::{Decode, Encode};

use crate::edit::{Edit, InsertSlot};
use crate::error::ModelError;
use crate::fx::{FxInstance, ParamValues};
use crate::id::{BusId, ChannelId, FxId, StripRef, TemplateId};
use crate::loudness::{LoudnessTap, MeterTap};
use crate::patch::{InputPatch, IoChannel, OutputPatch, OutputSource};
use crate::scene::RecallScope;
use crate::strip::{Bus, BusPreset, BusProfile, BusSend, Channel, SourceSide};
use crate::template::{ChannelTemplate, TemplateFx};

/// The name of the Standard channel template. Clients find the template
/// of a starter show by this name.
pub const STANDARD_TEMPLATE: &str = "Standard";

/// The content of a new show. CDDL `starter`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum Starter {
    /// The Standard template only.
    #[n(0)]
    Empty,
    /// A stereo main bus on outputs 1 and 2, metered after its fader.
    #[n(1)]
    MainOnly,
    /// Main, one mono channel per input (at most 16) with a send to main
    /// and its fader off, four monitor auxes, and a reverb and a delay
    /// return into main. Main is metered after its fader.
    #[n(2)]
    FrontOfHouse,
    /// One mono channel per input (at most 16), and one mono monitor aux
    /// per output (at most 8). No main bus.
    #[n(3)]
    Monitors,
}

impl Starter {
    /// Every starter, in the order that the UI offers them.
    pub const ALL: [Self; 4] = [
        Self::Empty,
        Self::MainOnly,
        Self::FrontOfHouse,
        Self::Monitors,
    ];

    /// The edits that fill an empty show with this starter, for a backend
    /// with `inputs` input and `outputs` output channels. Every starter
    /// sets the recall safes to [`RecallScope::new_show_safes`]. A count of 0
    /// means "not known". Every object gets a new ID. Objects that the
    /// backend has no I/O channel for stay unpatched.
    ///
    /// # Errors
    ///
    /// [`ModelError::TemplateTooLong`] if the Standard template does not
    /// fit a channel. It always fits, so the edits always apply to an
    /// empty show.
    pub fn edits(self, inputs: u16, outputs: u16) -> Result<Vec<Edit>, ModelError> {
        let template = standard_template(TemplateId::generate());
        let mut buses = Vec::new();
        let mut channels = Vec::new();
        let mut inserts = Vec::new();
        let mut patches = Vec::new();
        let main = matches!(self, Self::MainOnly | Self::FrontOfHouse).then(|| {
            let main = Bus::new(
                BusId::generate(),
                BusPreset::Main,
                Width::Stereo,
                BusProfile::In64,
            );
            if outputs >= 2 {
                patches.push(Edit::PatchOutput(OutputPatch {
                    source: OutputSource::Bus(main.id),
                    output: IoChannel(0),
                    group: None,
                }));
            }
            let id = main.id;
            buses.push(main);
            id
        });
        let main_send = main.map(|bus| BusSend::new(bus, BusPreset::Main.default_tap()));
        if matches!(self, Self::FrontOfHouse | Self::Monitors) {
            let count = if inputs == 0 { 8 } else { inputs.min(16) };
            for index in 0..count {
                let mut channel = Channel::new(
                    ChannelId::generate(),
                    format!("Ch {}", index + 1),
                    Width::Mono,
                );
                // Faders start down: a microphone beside the loudspeakers
                // must not sound before the operator raises its fader.
                channel.fader_db = f32::NEG_INFINITY;
                channel.sends.extend(main_send);
                if index < inputs {
                    patches.push(Edit::PatchInput(InputPatch {
                        channel: channel.id,
                        side: SourceSide::A,
                        input: IoChannel(index),
                    }));
                }
                channels.extend(template.edits(channel, u32::from(index), FxId::generate)?);
            }
        }
        let auxes = match self {
            Self::Empty | Self::MainOnly => 0,
            Self::FrontOfHouse => 4,
            Self::Monitors if outputs == 0 => 4,
            Self::Monitors => outputs.min(8),
        };
        for index in 0..auxes {
            let mut aux = Bus::new(
                BusId::generate(),
                BusPreset::Aux,
                Width::Mono,
                BusProfile::In64,
            );
            aux.name = format!("Mon {}", index + 1);
            if self == Self::Monitors && index < outputs {
                patches.push(Edit::PatchOutput(OutputPatch {
                    source: OutputSource::Bus(aux.id),
                    output: IoChannel(index),
                    group: None,
                }));
            }
            buses.push(aux);
        }
        if self == Self::FrontOfHouse {
            for (name, kind) in [("Reverb", FxKind::Reverb), ("Delay", FxKind::Delay)] {
                let (bus, insert) = fx_return(name, kind, main_send);
                inserts.push(insert);
                buses.push(bus);
            }
        }
        let buses = (0u32..)
            .zip(buses)
            .map(|(at, bus)| Edit::AddBus { bus, at });
        let metered = main.map(meter_main);
        let safes = Edit::SetSafes(RecallScope::new_show_safes());
        Ok([Edit::PutTemplate(template), safes]
            .into_iter()
            .chain(buses)
            .chain(channels)
            .chain(inserts)
            .chain(patches)
            .chain(metered)
            .collect())
    }
}

/// A stereo FX return bus named `name` with a fully wet `kind` in its first
/// insert and `send` to the main bus, and the edit that makes the FX.
fn fx_return(name: &str, kind: FxKind, send: Option<BusSend>) -> (Bus, Edit) {
    let mut bus = Bus::new(
        BusId::generate(),
        BusPreset::FxReturn,
        Width::Stereo,
        BusProfile::In64,
    );
    name.clone_into(&mut bus.name);
    bus.sends.extend(send);
    let mut fx = FxInstance::new(FxId::generate(), kind, Width::Stereo);
    if let Some(mix) = kind.params().iter().find(|p| p.key == "mix_percent") {
        fx.params.0.insert(mix.id, 100.0);
    }
    let insert = Edit::CreateFx {
        fx,
        slot: InsertSlot {
            strip: StripRef::Bus(bus.id),
            index: 0,
        },
    };
    (bus, insert)
}

/// The edit that meters the main bus `bus` after its fader: loudness, true
/// peak and correlation for the whole show.
fn meter_main(bus: BusId) -> Edit {
    Edit::SetLoudnessTap {
        tap: LoudnessTap {
            strip: StripRef::Bus(bus),
            tap: MeterTap::PostFader,
        },
        on: true,
    }
}

/// The Standard channel template: HP/LP (bypassed), gate (bypassed), 4-band
/// EQ (in, flat) and compressor (bypassed), each at its catalogue
/// defaults. A channel made with it passes audio unchanged, apart from
/// what a flat EQ does.
pub fn standard_template(id: TemplateId) -> ChannelTemplate {
    let fx = |kind, bypass| {
        Some(TemplateFx {
            kind,
            params: ParamValues::default(),
            bypass,
            disabled: false,
            uncompensated: false,
        })
    };
    ChannelTemplate {
        id,
        name: STANDARD_TEMPLATE.into(),
        inserts: vec![
            fx(FxKind::HpLp, true),
            fx(FxKind::Gate, true),
            fx(FxKind::Eq4, false),
            fx(FxKind::Compressor, true),
        ],
    }
}
