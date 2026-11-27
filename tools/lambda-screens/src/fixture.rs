//! A realistic show for the pictures: 40 named and coloured channels with
//! inserts and sends, main, 8 mixes, FX returns, DCAs, mute groups, a
//! gang, a NOM automix group with a chair, 30 scenes and a cue list, a
//! recorder with files, a preamp, meters frozen at one instant and a
//! paired-client list.

use lambda_model::{
    AutomixGroup, AutomixGroupId, AutomixMember, AutomixMode, Bus, BusId, BusPreset, BusProfile,
    BusSend, Channel, ChannelId, ClockSource, Colour, CueList, CueListId, Dca, DcaId, FxId,
    FxInstance, FxKind, Gang, GangId, InputPatch, IoChannel, LinkSet, ListCue, ListCueId,
    LoudnessTap, MeterTap, MuteGroup, MuteGroupId, OutputPatch, OutputSource, Preamp, PreampId,
    PreampTarget, PreampValues, Ramp, RecallScope, SampleRate, SceneId, Show, ShowId, Solo,
    SourceSide, StripRef, Tap, Width,
};
use lambda_protocol::{
    AutosaveEntry, ClockReport, FxMeter, FxMeters, FxReduction, GainSpan, HostReport, InputReport,
    LoudnessMeter, LoudnessSupport, MeterFrame, PairedClient, PairedId, PreampOffer, PreampReport,
    RecorderState, Recording, RecordingFile, SampleFormat, ShowRecovery, StripMeters,
    SurfaceSettings, SurfaceUnit,
};
use lambda_ui::FakeLink;
use uuid::Uuid;

/// The IDs that the pictures name.
pub struct Ids {
    pub lead: ChannelId,
    pub snare: ChannelId,
    pub kick: ChannelId,
    pub mon: BusId,
    pub dca: DcaId,
    pub gang: GangId,
    pub list: CueListId,
    pub automix: AutomixGroupId,
}

const fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

const DRUMS: Colour = Colour {
    r: 0xE0,
    g: 0x4F,
    b: 0x4F,
};
const BASS: Colour = Colour {
    r: 0xE8,
    g: 0x9B,
    b: 0x2E,
};
const GUITARS: Colour = Colour {
    r: 0xD9,
    g: 0xC2,
    b: 0x3A,
};
const KEYS: Colour = Colour {
    r: 0x4C,
    g: 0xB8,
    b: 0x6A,
};
const VOCALS: Colour = Colour {
    r: 0x4C,
    g: 0x8D,
    b: 0xE8,
};
const SPEECH: Colour = Colour {
    r: 0x9B,
    g: 0x6B,
    b: 0xE0,
};
const PLAYBACK: Colour = Colour {
    r: 0x8A,
    g: 0x8A,
    b: 0x8A,
};

/// The channels: name, colour, stereo, inserts.
const CHANNELS: [(&str, Colour, bool, &[FxKind]); 40] = [
    (
        "Kick In",
        DRUMS,
        false,
        &[FxKind::Gate, FxKind::Eq4, FxKind::Compressor],
    ),
    ("Kick Out", DRUMS, false, &[FxKind::Eq4]),
    (
        "Snare Top",
        DRUMS,
        false,
        &[FxKind::Gate, FxKind::Eq4, FxKind::Compressor],
    ),
    ("Snare Bot", DRUMS, false, &[FxKind::Eq4]),
    ("Hi-hat", DRUMS, false, &[FxKind::HpLp]),
    ("Rack Tom", DRUMS, false, &[FxKind::Gate, FxKind::Eq4]),
    ("Floor Tom", DRUMS, false, &[FxKind::Gate, FxKind::Eq4]),
    ("OH", DRUMS, true, &[FxKind::HpLp, FxKind::Eq4]),
    ("Ride", DRUMS, false, &[FxKind::HpLp]),
    ("Bass DI", BASS, false, &[FxKind::Eq4, FxKind::Compressor]),
    ("Bass Mic", BASS, false, &[FxKind::Eq4]),
    ("Gtr 1", GUITARS, false, &[FxKind::HpLp, FxKind::Eq4]),
    ("Gtr 2", GUITARS, false, &[FxKind::HpLp, FxKind::Eq4]),
    (
        "Acoustic",
        GUITARS,
        false,
        &[FxKind::HpLp, FxKind::Eq4, FxKind::Compressor],
    ),
    ("Keys", KEYS, true, &[FxKind::Eq4]),
    ("Synth", KEYS, true, &[FxKind::Eq4]),
    ("Organ", KEYS, true, &[FxKind::Eq4]),
    ("Piano", KEYS, true, &[FxKind::Eq4, FxKind::Compressor]),
    (
        "Lead Vox",
        VOCALS,
        false,
        &[
            FxKind::HpLp,
            FxKind::Eq4,
            FxKind::Compressor,
            FxKind::DeEsser,
        ],
    ),
    (
        "BV 1",
        VOCALS,
        false,
        &[FxKind::HpLp, FxKind::Eq4, FxKind::Compressor],
    ),
    (
        "BV 2",
        VOCALS,
        false,
        &[FxKind::HpLp, FxKind::Eq4, FxKind::Compressor],
    ),
    (
        "BV 3",
        VOCALS,
        false,
        &[FxKind::HpLp, FxKind::Eq4, FxKind::Compressor],
    ),
    ("Choir L", VOCALS, false, &[FxKind::HpLp]),
    ("Choir R", VOCALS, false, &[FxKind::HpLp]),
    (
        "Pastor",
        SPEECH,
        false,
        &[FxKind::HpLp, FxKind::Eq4, FxKind::Compressor],
    ),
    ("Host", SPEECH, false, &[FxKind::HpLp, FxKind::Eq4]),
    ("Panel 1", SPEECH, false, &[FxKind::HpLp]),
    ("Panel 2", SPEECH, false, &[FxKind::HpLp]),
    ("Panel 3", SPEECH, false, &[FxKind::HpLp]),
    ("Lectern", SPEECH, false, &[FxKind::HpLp, FxKind::Eq4]),
    ("Tracks", PLAYBACK, true, &[]),
    ("Click", PLAYBACK, false, &[]),
    ("Video", PLAYBACK, true, &[FxKind::Eq4]),
    ("Walk-in", PLAYBACK, true, &[]),
    ("Amb L", PLAYBACK, false, &[FxKind::HpLp]),
    ("Amb R", PLAYBACK, false, &[FxKind::HpLp]),
    ("Talk FOH", SPEECH, false, &[]),
    ("Talk Mon", SPEECH, false, &[]),
    ("Spare 1", PLAYBACK, false, &[]),
    ("Spare 2", PLAYBACK, false, &[]),
];

/// The faders of the first channels, in dB; the rest sit at −5 dB.
const FADERS: [f32; 12] = [
    -3.0, -6.5, -2.0, -12.0, -15.0, -8.0, -7.5, -10.0, -18.0, -4.0, -9.0, -6.0,
];

/// The scene names of the fixture.
const SCENES: [&str; 30] = [
    "Walk-in",
    "Welcome",
    "Opener",
    "Song 1",
    "Song 2",
    "Song 3",
    "Prayer",
    "Song 4",
    "Announcements",
    "Video",
    "Offering",
    "Song 5",
    "Talk",
    "Panel",
    "Q and A",
    "Song 6",
    "Song 7",
    "Reflection",
    "Song 8",
    "Response",
    "Song 9",
    "Communion",
    "Song 10",
    "Blessing",
    "Outro",
    "Walk-out",
    "Rehearsal",
    "Line check",
    "Spare A",
    "Spare B",
];

/// The show, and the IDs that the pictures name.
#[allow(clippy::too_many_lines, reason = "one fixture, in order")]
pub fn show() -> (Show, Ids) {
    let mut show = Show::new(
        ShowId(id(1)),
        "Sunday 10:30",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    let main = BusId(id(0x100));
    let mixes: Vec<BusId> = (0..8).map(|n| BusId(id(0x110 + n))).collect();
    let verb = BusId(id(0x120));
    let delay = BusId(id(0x121));
    let mut buses = vec![Bus::new(
        main,
        BusPreset::Main,
        Width::Stereo,
        BusProfile::In64,
    )];
    for (n, bus) in mixes.iter().enumerate() {
        let stereo = n >= 4;
        let mut mix = Bus::new(
            *bus,
            BusPreset::Aux,
            if stereo { Width::Stereo } else { Width::Mono },
            BusProfile::In64,
        );
        mix.name = match n {
            0 => "Drums wedge".into(),
            1 => "Bass wedge".into(),
            2 => "Gtr wedge".into(),
            3 => "Pastor wedge".into(),
            4 => "IEM Vox".into(),
            5 => "IEM Keys".into(),
            6 => "IEM BV".into(),
            _ => "Stream".into(),
        };
        mix.fader_db = -2.0;
        buses.push(mix);
    }
    let mut fx = Vec::new();
    let mut next_fx = 0x1000_u128;
    let mut add_fx = |kind: FxKind, width: Width, fx: &mut Vec<FxInstance>| {
        next_fx += 1;
        let fx_id = FxId(id(next_fx));
        fx.push(FxInstance::new(fx_id, kind, width));
        fx_id
    };
    for (bus, name, kind) in [
        (verb, "Hall", FxKind::Reverb),
        (delay, "Delay", FxKind::Delay),
    ] {
        let mut ret = Bus::new(bus, BusPreset::FxReturn, Width::Stereo, BusProfile::In32);
        ret.name = name.into();
        ret.inserts[0] = Some(add_fx(kind, Width::Stereo, &mut fx));
        ret.sends = vec![BusSend::new(main, Tap::PostFader)];
        ret.fader_db = -4.0;
        buses.push(ret);
    }
    buses[0].inserts[0] = Some(add_fx(FxKind::GraphicEq, Width::Stereo, &mut fx));
    buses[0].inserts[1] = Some(add_fx(FxKind::Limiter, Width::Stereo, &mut fx));
    let mut channels = Vec::new();
    for (n, (name, colour, stereo, inserts)) in CHANNELS.iter().enumerate() {
        let width = if *stereo { Width::Stereo } else { Width::Mono };
        let mut channel = Channel::new(ChannelId(id(0x200 + n as u128)), *name, width);
        channel.colour = *colour;
        for (slot, kind) in inserts.iter().enumerate() {
            channel.inserts[slot] = Some(add_fx(*kind, width, &mut fx));
        }
        channel.fader_db = FADERS.get(n).copied().unwrap_or(-5.0);
        #[allow(clippy::cast_precision_loss, reason = "a small index")]
        let spread = ((n % 7) as f32 - 3.0) / 4.0;
        channel.pan = if *stereo { 0.0 } else { spread * 0.6 };
        channel.trim_db = 0.0;
        let mut sends = vec![BusSend::new(main, Tap::PostFader)];
        for (m, bus) in mixes.iter().enumerate() {
            if (n + m) % 3 != 0 {
                let mut send = BusSend::new(*bus, Tap::PreFader);
                #[allow(clippy::cast_precision_loss, reason = "a small index")]
                let level = -(((n * 3 + m * 5) % 30) as f32);
                send.level_db = level;
                sends.push(send);
            }
        }
        if (18..=23).contains(&n) {
            sends.push(BusSend::new(verb, Tap::PostFader));
            sends.push(BusSend::new(delay, Tap::PostFader));
        }
        if n == 2 {
            sends.push(BusSend::new(verb, Tap::PostFader));
        }
        channel.sends = sends;
        channels.push(channel);
    }
    // States to read at a glance on the first page of layer A: Kick In
    // muted by its own Mute, Rack Tom by the mute group "Toms", Hi-hat
    // soloed PFL and OH AFL on Cue A; solo in place armed on Cue B, with
    // Amb L soloed there and every channel but Ride solo-safe, so solo in
    // place mutes Ride. The talkback mics are muted too.
    channels[0].mute = true;
    channels[4].solo = Solo::Pfl;
    channels[7].solo = Solo::Afl;
    channels[34].solo_b = Solo::Pfl;
    for (n, channel) in channels.iter_mut().enumerate() {
        channel.solo_safe = n != 8 && n != 34;
    }
    channels[36].mute = true;
    channels[37].mute = true;
    show.channels = channels;
    show.buses = buses;
    show.fx = fx;
    let ids: Vec<ChannelId> = show.channels.iter().map(|ch| ch.id).collect();
    let channel = |n: usize| ids[n];
    let strip = |n: usize| StripRef::Channel(ids[n]);
    // Patch: one input per channel, main and the mixes to outputs.
    // One patch per channel and side: a stereo channel takes the pair that
    // starts at its input.
    let mut input = 0_u16;
    let mut track = 0_u16;
    let mut inputs = Vec::new();
    for ch in &show.channels {
        let sides = if ch.width == Width::Stereo { 2 } else { 1 };
        inputs.push(InputPatch {
            channel: ch.id,
            side: SourceSide::A,
            input: IoChannel(input),
        });
        input += sides;
        // Source B of the channels that the player's 32 tracks hold, for
        // the virtual soundcheck.
        if track + sides <= 32 {
            inputs.push(InputPatch {
                channel: ch.id,
                side: SourceSide::B,
                input: IoChannel(lambda_model::VIRTUAL_BASE + track),
            });
            track += sides;
        }
    }
    show.patch.inputs = inputs;
    let mut output = 0_u16;
    for bus in std::iter::once(main).chain(mixes.iter().copied()) {
        show.patch.outputs.push(OutputPatch {
            source: OutputSource::Bus(bus),
            output: IoChannel(output),
            group: None,
        });
        // Main and the in-ear mixes (the last four) are stereo.
        let stereo = bus == main || mixes[4..].contains(&bus);
        output += if stereo { 2 } else { 1 };
    }
    // Pre-insert direct outputs of the first channels on Rec 1–32: the
    // multitrack take that the recorder records.
    let mut track = 0_u16;
    for ch in &show.channels {
        let width = lambda_model::channel_count(ch.width);
        if track + width > 32 {
            break;
        }
        show.patch.outputs.push(OutputPatch {
            source: OutputSource::Direct {
                channel: ch.id,
                tap: lambda_model::DirectTap::PreInsert,
            },
            output: IoChannel(lambda_model::VIRTUAL_BASE + track),
            group: None,
        });
        track += width;
    }
    // DCAs and mute groups.
    let dca = |n: u128, name: &str, colour: Colour, members: Vec<StripRef>| {
        let mut dca = Dca::new(DcaId(id(0x300 + n)), name);
        dca.colour = colour;
        dca.members = members;
        dca
    };
    show.dcas = vec![
        dca(0, "Drums", DRUMS, (0..9).map(strip).collect()),
        dca(1, "Bass", BASS, (9..11).map(strip).collect()),
        dca(2, "Guitars", GUITARS, (11..14).map(strip).collect()),
        dca(3, "Keys", KEYS, (14..18).map(strip).collect()),
        dca(4, "Vocals", VOCALS, (18..24).map(strip).collect()),
        dca(5, "Speech", SPEECH, (24..30).map(strip).collect()),
        dca(
            6,
            "FX",
            PLAYBACK,
            vec![StripRef::Bus(verb), StripRef::Bus(delay)],
        ),
    ];
    show.dcas[4].fader_db = -1.5;
    let mut band = MuteGroup::new(MuteGroupId(id(0x380)), "Band");
    band.members = (0..24).map(strip).collect();
    let mut fx_mute = MuteGroup::new(MuteGroupId(id(0x381)), "FX");
    fx_mute.members = vec![StripRef::Bus(verb), StripRef::Bus(delay)];
    let mut speech = MuteGroup::new(MuteGroupId(id(0x382)), "Speech");
    speech.members = (24..30).map(strip).collect();
    let mut toms = MuteGroup::new(MuteGroupId(id(0x383)), "Toms");
    toms.members = vec![strip(5)];
    toms.on = true;
    show.mute_groups = vec![band, fx_mute, speech, toms];
    show.cue_b.solo_in_place = true;
    // A gang of the backing vocals.
    let gang = GangId(id(0x390));
    show.gangs.push(Gang {
        id: gang,
        name: "Toms".into(),
        colour: DRUMS,
        members: vec![channel(5), channel(6)],
        links: LinkSet::default(),
        suspended: false,
    });
    // A NOM automix group of the speech mics, the pastor in the chair.
    let automix = AutomixGroupId(id(0x3a0));
    let mut panel = AutomixGroup::new(automix, "Panel");
    panel.mode = AutomixMode::Nom;
    panel.on = true;
    panel.members = (24..30).map(|n| AutomixMember::new(channel(n))).collect();
    panel.members[0].chair = true;
    show.automix.push(panel);
    // A second group, so an automix member shows on the first page.
    let mut stage = AutomixGroup::new(AutomixGroupId(id(0x3a1)), "Stage");
    stage.on = true;
    stage.members = vec![
        AutomixMember::new(channel(10)),
        AutomixMember::new(channel(9)),
    ];
    show.automix.push(stage);
    // A preamp on Kick In.
    show.preamps.push(Preamp {
        id: PreampId(id(0x3b0)),
        target: preamp_target(),
        values: preamp_values(),
        link: Vec::new(),
    });
    // Main metered after its fader.
    show.loudness.taps.push(LoudnessTap {
        strip: StripRef::Bus(main),
        tap: MeterTap::PostFader,
    });
    // 30 scenes and a cue list.
    for (n, name) in SCENES.iter().enumerate() {
        let number = u16::try_from(n + 1).unwrap_or(u16::MAX);
        if let Ok(scene) = show.capture_scene(
            SceneId(id(0x400 + n as u128)),
            number,
            *name,
            Ramp::ZERO,
            RecallScope::everything(),
        ) {
            show.scenes.push(scene);
        }
    }
    // A lighting desk that scenes send OSC to, and the first scene's MIDI
    // and OSC sends after its recall.
    show.osc_targets.push(lambda_model::OscTarget {
        name: "Lights".into(),
        address: std::net::IpAddr::from([10, 0, 0, 20]),
        port: std::num::NonZeroU16::new(8000).unwrap_or(std::num::NonZeroU16::MIN),
    });
    let midi = lambda_model::MidiChannel::new(0)
        .zip(lambda_model::U7::new(5))
        .map(|(channel, program)| lambda_model::SceneSend::Midi {
            port: "USB MIDI 1".into(),
            channel,
            message: lambda_model::MidiSend::ProgramChange(program),
        });
    if let Some(first) = show.scenes.first_mut() {
        first.sends.extend(midi);
        first.sends.push(lambda_model::SceneSend::Osc {
            target: "Lights".into(),
            address: "/cue/1/go".into(),
            args: vec![lambda_model::OscArg::Int(1)],
        });
    }
    let list = CueListId(id(0x500));
    let cues = (0..14)
        .map(|n: usize| ListCue {
            id: ListCueId(id(0x510 + n as u128)),
            scene: show.scenes[n].id,
            number: format!("{}", n + 1),
            name: String::new(),
        })
        .collect();
    show.cue_lists.push(CueList {
        id: list,
        name: "Service".into(),
        cues,
    });
    if let Ok(pointers) = show.activate_pointers(Some(list)) {
        show.pointers = pointers;
    }
    // Soft keys of a Sunday service.
    let key = |n: u128, label: &str, action| lambda_model::SoftKey {
        id: lambda_model::SoftKeyId(id(0x600 + n)),
        label: label.into(),
        colour: None,
        action,
    };
    show.soft_keys = vec![
        key(0, "", lambda_model::SoftKeyAction::ClearSolo),
        key(
            1,
            "Drums",
            lambda_model::SoftKeyAction::Spill(show.dcas[0].id),
        ),
        key(
            2,
            "IEM Vox",
            lambda_model::SoftKeyAction::Mix(lambda_model::LayerItem::Bus(mixes[4])),
        ),
        key(3, "", lambda_model::SoftKeyAction::Lock),
    ];
    let ids = Ids {
        lead: channel(18),
        snare: channel(2),
        kick: channel(0),
        mon: mixes[4],
        dca: show.dcas[0].id,
        gang,
        list,
        automix,
    };
    // The pictures are only worth their show: say when it is not valid.
    if let Err(error) = show.validate() {
        eprintln!("the fixture show does not validate: {error:?}");
    }
    (show, ids)
}

fn preamp_target() -> PreampTarget {
    PreampTarget::Local {
        device: "stage".into(),
        input: 0,
    }
}

const fn preamp_values() -> PreampValues {
    PreampValues {
        gain_db: 38.0,
        pad: false,
        phantom: true,
        high_pass_hz: None,
    }
}

/// The fake engine with the show, its host report, recorder, clients and
/// autosaves.
pub fn engine(show: Show) -> FakeLink {
    let fake = FakeLink::new(show);
    fake.set_loudness(Some(LoudnessSupport {
        taps: 4,
        goniometer_pairs: 256,
    }));
    fake.send_host(host_report(None));
    // A plug-in's editor comes as a picture in its card.
    fake.set_editors(Some(lambda_protocol::EditorMode::Stream));
    fake.push(lambda_protocol::EngineMessage::Recorder(Box::new(
        recorder(),
    )));
    fake.set_autosaves(
        (1..=4)
            .map(|generation| AutosaveEntry {
                generation,
                name: "Sunday 10:30".into(),
                saved: 1_795_000_000 - u64::from(generation) * 300,
                hash: lambda_model::StateHash([generation; 32]),
            })
            .collect(),
    );
    let mut settings = fake.host_settings();
    settings.surface = Some(SurfaceSettings {
        units: vec![
            SurfaceUnit {
                input: "X-Touch".into(),
                output: "X-Touch".into(),
                extender: false,
            },
            SurfaceUnit {
                input: "X-Touch Ext".into(),
                output: "X-Touch Ext".into(),
                extender: true,
            },
        ],
        rec: lambda_protocol::RecButton::default(),
    });
    settings.midi_available = Some(vec!["X-Touch".into(), "X-Touch Ext".into(), "Keys".into()]);
    settings.midi_outputs_available =
        Some(vec!["X-Touch".into(), "X-Touch Ext".into(), "Lamps".into()]);
    fake.set_host_settings(settings);
    fake
}

/// The paired clients: the drummer's phone has the mix `mon`.
pub fn set_clients(fake: &FakeLink, mon: BusId) {
    fake.set_clients(vec![
        client(1, "FOH laptop", lambda_protocol::Access::Full, 1, Some(4)),
        client(
            2,
            "Drummer phone",
            lambda_protocol::Access::Mix(vec![mon]),
            1,
            Some(30),
        ),
        client(
            3,
            "Producer iPad",
            lambda_protocol::Access::View,
            0,
            Some(3_600),
        ),
    ]);
}

fn client(
    n: u64,
    name: &str,
    access: lambda_protocol::Access,
    sessions: u16,
    seen: Option<u64>,
) -> PairedClient {
    PairedClient {
        id: PairedId(n),
        name: name.into(),
        access,
        sessions,
        seen,
    }
}

/// The host report, with a show recovery or none.
/// The host report of an engine in control of a protected pair that
/// cannot protect a player track and a take.
pub fn unprotected_report() -> HostReport {
    HostReport {
        redundancy: Some(lambda_protocol::RedundancyReport {
            group: std::num::NonZeroU16::MIN,
            state: lambda_protocol::RedundancyState::InControl,
            not_ready: Vec::new(),
            side: lambda_protocol::ProtectSide::Main,
            peer: Some(Vec::new()),
            lost: None,
            limits: vec![
                lambda_protocol::ProtectionLimit::Playback {
                    first: 1,
                    last: 2,
                    feeds: "Walk-in".into(),
                    others: 0,
                },
                lambda_protocol::ProtectionLimit::Recording(Some("Sunday-0930.wav".into())),
            ],
        }),
        ..host_report(None)
    }
}

pub fn host_report(recovery: Option<ShowRecovery>) -> HostReport {
    HostReport {
        clock: ClockReport::Running,
        fault: None,
        unadmitted: Vec::new(),
        midi: InputReport::Running,
        osc: InputReport::Off,
        aes67: None,
        racks: Vec::new(),
        redundancy: None,
        devices: None,
        vm: None,
        preamps: vec![PreampReport {
            target: preamp_target(),
            name: "Stage 1".into(),
            inputs: vec![IoChannel(0)],
            offer: PreampOffer {
                gain: vec![GainSpan {
                    min: 10.0,
                    max: 60.0,
                    step: 1.0,
                }],
                pad: true,
                phantom: true,
                high_pass: None,
                pad_settle_ms: 0,
            },
            state: Some(preamp_values()),
            owner: true,
            unconfirmed: Vec::new(),
            phantom_differs: None,
        }],
        compensation: None,
        renderers: Vec::new(),
        drivers: Vec::new(),
        recovery,
        recall: None,
        surface: vec![
            lambda_protocol::SurfaceState::Connected,
            lambda_protocol::SurfaceState::NoAnswer,
        ],
        plugins: None,
    }
}

/// The rack of plug-in `fx` on the engine's machine: running, after one
/// missed block and one worker replacement.
pub fn rack(fx: FxId) -> lambda_protocol::RackReport {
    lambda_protocol::RackReport {
        fx: vec![fx],
        state: lambda_protocol::RackState::Running,
        misses: 1,
        faults: 0,
        fallbacks: 0,
        replacements: 1,
        latency: 0,
        runtime: lambda_protocol::RuntimeKind::Linux,
        window_ns: 1_333_000,
        time: Some(lambda_protocol::RackTime {
            p99_ns: 212_000,
            max_ns: 251_000,
        }),
        unmeasured: Vec::new(),
        costs: Vec::new(),
        need_ns: 0,
    }
}

/// A recovery after a damaged show file.
pub fn recovery() -> ShowRecovery {
    ShowRecovery {
        reason: "the show file did not read: checksum mismatch".into(),
        moved: vec!["shows/sunday-1030.lshow".into()],
        generation: Some(2),
        lost_scenes: Vec::new(),
    }
}

/// The recorder while it records the show.
fn recorder() -> RecorderState {
    let file = |name: &str, minutes: u64| RecordingFile {
        name: name.to_owned(),
        tracks: 32,
        rate: 48_000,
        format: SampleFormat::Int24,
        frames: 48_000 * 60 * minutes,
        bytes: 32 * 3 * 48_000 * 60 * minutes,
        lost: 0,
        kind: lambda_protocol::FileKind::Wav,
    };
    RecorderState {
        tracks: 32,
        players: 32,
        recording: Some(Recording {
            file: Some("2026-11-29 10-28.wav".into()),
            tracks: 32,
            format: SampleFormat::Int24,
            frames: 48_000 * (23 * 60 + 41),
            dropped: 0,
            levels: (0..32)
                .map(|n: u16| [0.02, 0.3, 0.6, 0.12, 0.0, 0.45, 0.8, 0.05][usize::from(n % 8)])
                .collect(),
        }),
        player: None,
        files: vec![
            file("2026-11-22 10-27.wav", 96),
            file("2026-11-22 Soundcheck.wav", 41),
            file("2026-11-15 10-29.wav", 92),
        ],
        free_bytes: Some(412_000_000_000),
        notice: None,
        gaps: Vec::new(),
    }
}

/// A drum-like level at `time` (seconds) for effect `n`: a hit every half
/// second, offset by the effect's index, that falls 32 dB in a quarter of a
/// second over a floor at -44 dBFS; every third hit 4 dB louder. In dBFS.
fn hit(time: f64, n: usize) -> f32 {
    #[allow(clippy::cast_precision_loss, reason = "a small index")]
    let at = time + n as f64 * 0.13;
    let phase = at.rem_euclid(0.5);
    #[allow(clippy::cast_possible_truncation, reason = "a level")]
    let fall = (phase / 0.25 * 32.0) as f32;
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a hit count"
    )]
    let accent = if ((at / 0.5) as u64).is_multiple_of(3) {
        4.0
    } else {
        0.0
    };
    (-6.0 + accent - fall).max(-44.0)
}

/// The detail meters of effect `fx` at input level `input`, through the
/// kernel's own transfer law where it has one: its output, its detector, a
/// gate's state, a limiter's detected peak and a band kind's gain changes.
/// Returns them and the gain reduction.
fn fx_meters(fx: &FxInstance, input: f32, rate: SampleRate) -> (FxMeters, f32) {
    let values = (fx.kind.params().iter()).map(|desc| (desc.id, fx.params.value(desc)));
    let transfer = lambda_dsp::Transfer::new(fx.kind, values, rate);
    let output = (transfer.as_ref())
        .and_then(|transfer| transfer.output_db(0, input))
        .unwrap_or(input);
    let reduction = (input - output).max(0.0);
    let sides = usize::from(fx.width == Width::Stereo) + 1;
    let meter = |key: &str, value: f32| {
        (fx.kind.meters().iter())
            .find(|meter| meter.key == key)
            .map(|meter| FxMeter {
                id: meter.id.0,
                value,
            })
    };
    let mut values: Vec<FxMeter> = [
        meter("detector_db", input),
        meter("open", if reduction < 3.0 { 1.0 } else { 0.0 }),
        meter("detected_peak_db", input),
    ]
    .into_iter()
    .flatten()
    .collect();
    for band in 1..=4_u8 {
        let share = 1.0 - f32::from(band) * 0.2;
        values.extend(meter(&format!("band{band}_change_db"), -reduction * share));
    }
    let meters = FxMeters {
        fx: fx.id,
        input: vec![input; sides],
        output: vec![output; sides],
        values,
        // A plug-in's editor is open.
        plugin: (fx.kind == FxKind::Plugin).then(|| lambda_protocol::PluginLive {
            editor: lambda_protocol::EditorState::Open,
            texts: Vec::new(),
            params: false,
            touched: None,
            unread: Vec::new(),
            refused: None,
        }),
    };
    (meters, reduction)
}

/// The spectra into and out of each EQ-family insert at `time`: a drum's
/// spectrum (a body near 200 Hz, a crack near 5 kHz, falling above) that
/// follows the hit ([`hit`]), and out of the insert the same through the
/// EQ's own response.
fn eq_spectra(show: &Show, time: f64) -> Vec<lambda_protocol::Spectrum> {
    use lambda_dsp::FxFamily;
    use lambda_protocol::{FxSide, SPECTRUM_BANDS, Spectrum, SpectrumTap, spectrum_band_hz};
    let mut spectra = Vec::new();
    for (n, fx) in show.fx.iter().enumerate() {
        if !matches!(fx.kind.family(), FxFamily::Eq | FxFamily::GraphicEq) {
            continue;
        }
        let level = hit(time, n);
        let values = (fx.kind.params().iter()).map(|desc| (desc.id, fx.params.value(desc)));
        let response = lambda_dsp::Response::new(fx.kind, values, show.rate);
        let into: Vec<f32> = (0..SPECTRUM_BANDS)
            .map(|band| {
                let hz = spectrum_band_hz(u8::try_from(band).unwrap_or(0));
                let octaves = |centre: f32| (hz / centre).log2();
                let body = 12.0 * (-octaves(200.0).powi(2)).exp();
                let crack = 8.0 * (-(octaves(5_000.0) / 1.5).powi(2)).exp();
                let tilt = -3.0 * octaves(1_000.0).max(-4.0);
                level - 40.0 + body + crack + tilt
            })
            .collect();
        let out: Vec<f32> = (into.iter().enumerate())
            .map(|(band, db)| {
                let hz = spectrum_band_hz(u8::try_from(band).unwrap_or(0));
                db + response.as_ref().map_or(0.0, |response| response.db(hz))
            })
            .collect();
        for (side, bands) in [(FxSide::Input, into), (FxSide::Output, out)] {
            spectra.push(Spectrum {
                tap: SpectrumTap::Fx(fx.id, side),
                bands,
                refused: None,
            });
        }
    }
    spectra
}

/// The meters at one instant: a level for each strip from its index, one
/// channel near clip, main's loudness; each effect at work on a drum-like
/// signal ([`hit`]) at `time` seconds. A disabled effect sends none.
#[allow(
    clippy::too_many_lines,
    reason = "every strip, bus and effect of one frame"
)]
pub fn meters(show: &Show, time: f64) -> MeterFrame {
    let live: Vec<(FxMeters, f32)> = (show.fx.iter())
        .enumerate()
        .map(|(n, fx)| fx_meters(fx, hit(time, n), show.rate))
        .collect();
    let level = |n: usize| -> f32 {
        const SHAPE: [f32; 9] = [-8.0, -14.0, -6.0, -22.0, -30.0, -11.0, -18.0, -40.0, -9.5];
        SHAPE[n % SHAPE.len()]
    };
    let mut strips = Vec::new();
    for (n, ch) in show.channels.iter().enumerate() {
        let sides = if ch.width == Width::Stereo { 2 } else { 1 };
        let input = if n == 2 { -0.05 } else { level(n) };
        let silent = n >= 36;
        let at = |offset: f32| {
            (0..sides)
                .map(|side| {
                    if silent {
                        f32::NEG_INFINITY
                    } else {
                        #[allow(clippy::cast_precision_loss, reason = "0 or 1")]
                        let skew = side as f32 * 1.5;
                        input + offset - skew
                    }
                })
                .collect::<Vec<_>>()
        };
        // A disabled effect does not run: the engine sends no meters of it.
        let reduction = (show.fx.iter().zip(&live))
            .filter(|(fx, _)| fx.kind.reports_gain_reduction() && !fx.disabled)
            .filter(|(fx, _)| ch.inserts.contains(&Some(fx.id)))
            .map(|(fx, (_, db))| FxReduction { fx: fx.id, db: *db })
            .collect();
        let automix = (24..30)
            .contains(&n)
            .then_some(if n == 24 { 0.0 } else { 9.0 });
        strips.push(StripMeters {
            strip: StripRef::Channel(ch.id),
            input: at(0.0),
            pre_fader: at(-2.0),
            post_fader: at(ch.fader_db - 2.0),
            reduction,
            automix,
            automix_open: n == 24,
        });
    }
    for (n, bus) in show.buses.iter().enumerate() {
        let sides = bus.format.speakers().len();
        let value = if n == 0 { -6.0 } else { level(n + 3) };
        strips.push(StripMeters {
            strip: StripRef::Bus(bus.id),
            input: vec![value; sides],
            pre_fader: vec![value; sides],
            post_fader: vec![value + bus.fader_db; sides],
            reduction: Vec::new(),
            automix: None,
            automix_open: false,
        });
    }
    let main = show.buses[0].id;
    MeterFrame {
        strips,
        cue: vec![-12.0, -13.0],
        outputs: (0..20).map(|n| level(n) - 3.0).collect(),
        loudness: vec![LoudnessMeter {
            tap: LoudnessTap {
                strip: StripRef::Bus(main),
                tap: MeterTap::PostFader,
            },
            momentary: -21.0,
            short_term: -22.6,
            integrated: -23.1,
            range: 7.2,
            true_peak: vec![-2.4, -2.9],
            true_peak_max: vec![-1.1, -1.3],
            correlation: Some(0.82),
            running: true,
            dropped: 0,
        }],
        goniometer: Some(lambda_protocol::Goniometer {
            tap: LoudnessTap {
                strip: StripRef::Bus(main),
                tap: MeterTap::PostFader,
            },
            pairs: (0..64_u16)
                .flat_map(|n| {
                    let a = f32::from(n) * 0.7;
                    // Signed bytes: round(127 × x), two's complement.
                    #[allow(
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        reason = "a signed byte"
                    )]
                    let byte = |v: f32| ((v.clamp(-1.0, 1.0) * 127.0).round() as i8) as u8;
                    [byte(a.sin() * 0.55), byte(a.sin() * 0.45 + a.cos() * 0.12)]
                })
                .collect(),
        }),
        fx: (show.fx.iter().zip(live))
            .filter(|(fx, _)| !fx.disabled)
            .map(|(_, (meters, _))| meters)
            .collect(),
        spectra: eq_spectra(show, time),
    }
}
