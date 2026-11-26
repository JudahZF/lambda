//! The signal generator, talkback and the cue bus settings
//! (`spec/dsp/generator.md`, `spec/dsp/base.md`): the Talk button and the
//! entries of the cue column, their popovers, the Monitor popover of this
//! client's cue bus, and the states of all three and of solo in place in
//! the top bar (`docs/ui-design.md` §4 and §4.4).
//!
//! Talk: a press turns talkback on. A press held for [`HOLD`] or more is
//! momentary, and the release turns talkback off; a shorter press (a tap or
//! a click) latches it, and Talk then reads "Talk (latched)". A press on a
//! latched Talk releases it. So a latch needs no modifier key on a touch
//! screen. The engine turns talkback off when this client goes, so a lost
//! link never leaves it open.

use egui::{Id, Rect, Ui, Vec2};
use lambda_model::{
    CueId, CueParam, Edit, GeneratorKind, GeneratorParam, IoChannel, ParamRef, ParamValue, Show,
    Signal, Solo, StripRef, TalkbackParam, range,
};

use crate::app::{Cx, Overlay};
use crate::mirror::Mirror;
use crate::scale::{Curve, DelayUnit, DelayView, Format, Scale};
use crate::screens::patch::{active_backend, pick_starts, port_label, port_names};
use crate::theme::widgets::{
    action, galley, inline_slider, list_row, note, popover_title, section, slider, state, toggle,
    toggle_at,
};
use crate::theme::{DOT, Role, Token, space};
use lambda_protocol::ProtectionLimit;

/// The popovers' bus list and input list are this tall at most.
const LIST_HEIGHT: f32 = 200.0;

/// The frequency presets of the generator, in Hz.
const PRESETS: [(f32, &str); 4] = [
    (100.0, "100 Hz"),
    (440.0, "440 Hz"),
    (1_000.0, "1 kHz"),
    (10_000.0, "10 kHz"),
];

/// How long a press on Talk is held, in seconds, before its release turns
/// talkback off: a shorter press latches.
pub const HOLD: f64 = 0.5;

/// How the press that is down on Talk acts on its release.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Press {
    /// The press turned talkback on at this time: a release before
    /// [`HOLD`] latches it, a later one turns it off.
    Talk(f64),
    /// The press released a latch: the release does nothing.
    Stay,
}

/// The generator's frequency scale.
const FREQ: Scale = Scale {
    min: *range::GENERATOR_HZ.start(),
    max: *range::GENERATOR_HZ.end(),
    curve: Curve::Log,
    format: Format::Hz,
};

/// The generator's level scale.
const LEVEL: Scale = Scale {
    min: *range::GENERATOR_DB.start(),
    max: *range::GENERATOR_DB.end(),
    curve: Curve::Linear,
    format: Format::Db,
};

/// The kind in words, as the top bar and the popover say it.
const fn kind_name(kind: GeneratorKind) -> &'static str {
    match kind {
        GeneratorKind::Sine => "Sine",
        GeneratorKind::White => "White noise",
        GeneratorKind::Pink => "Pink noise",
    }
}

/// The generator's state in words: `Generator on · Sine 1.00 kHz · -20 dBFS`.
pub fn generator_words(show: &Show) -> String {
    let generator = &show.generator;
    let what = match generator.kind {
        GeneratorKind::Sine => format!("Sine {}", FREQ.label(generator.freq_hz)),
        kind => kind_name(kind).to_owned(),
    };
    format!("Generator on · {what} · {:.0} dBFS", generator.level_db)
}

/// Talk on the cue column, in `rect`: on while a press holds it, latched
/// by a tap ("Talk (latched)"). It needs an input and a destination bus.
pub fn talk(ui: &Ui, cx: &mut Cx<'_>, show: &Show, rect: Rect) {
    let id = Id::new("cue-talk");
    let talkback = &show.talkback;
    let ready = talkback.input.is_some() && !talkback.buses.is_empty();
    let press = ui.data(|data| data.get_temp::<Press>(id));
    // On with no press of this client down: a latch (or another client's).
    let label = if talkback.on && press.is_none() {
        "Talk (latched)"
    } else {
        "Talk"
    };
    let response = toggle_at(
        ui,
        rect,
        id,
        label,
        cx.online && ready,
        talkback.on,
        Token::Warn,
    )
    .on_hover_text(if !ready {
        "Pick an input and buses in Talkback…"
    } else if talkback.on && press.is_none() {
        "Latched. Tap to turn talkback off"
    } else {
        "Hold to talk. A tap latches it"
    });
    let down = response.is_pointer_button_down_on();
    let set = |cx: &mut Cx<'_>, on: bool| {
        cx.set(
            ParamRef::Talkback(TalkbackParam::On),
            ParamValue::Switch(on),
        );
    };
    match (press, down) {
        (None, true) => {
            set(cx, !talkback.on);
            let press = if talkback.on {
                Press::Stay
            } else {
                Press::Talk(cx.now)
            };
            ui.data_mut(|data| data.insert_temp(id, press));
        }
        (Some(press), false) => {
            if let Press::Talk(since) = press
                && cx.now - since >= HOLD
            {
                set(cx, false);
            }
            ui.data_mut(|data| data.remove::<Press>(id));
        }
        _ => {}
    }
}

/// "Talkback…" over "Generator…", each as wide and high as `first`, the
/// first in `first`: each opens its popover under it. Returns the bottom of
/// the second.
pub fn entries(ui: &Ui, cx: &mut Cx<'_>, first: Rect) -> f32 {
    let second = first.translate(Vec2::new(0.0, first.height() + space::S4));
    for (place, label, signal) in [
        (first, "Talkback…", Signal::Talkback),
        (second, "Generator…", Signal::Generator),
    ] {
        let id = Id::new(("cue-signal", label));
        if toggle_at(ui, place, id, label, cx.online, false, Token::Text).clicked() {
            cx.view.overlay = Some((Overlay::Signal(signal), place.left_bottom()));
        }
    }
    second.bottom()
}

/// Solo in place of `cue` in words, while it is armed: `Cue A: solo in
/// place armed`, or while it acts `Cue A: solo in place · 5 channels muted`.
/// `None` while it is not armed.
pub fn sip_words(show: &Show, cue: CueId) -> Option<String> {
    if !show.cue_bus(cue).solo_in_place {
        return None;
    }
    let name = cue.name();
    if !show.solo_in_place(cue) {
        return Some(format!("{name}: solo in place armed"));
    }
    let muted = (show.channels.iter())
        .filter(|ch| !ch.solo_safe && show.solo(cue, StripRef::Channel(ch.id)) == Solo::Off)
        .count();
    let channels = if muted == 1 { "channel" } else { "channels" };
    Some(format!("{name}: solo in place · {muted} {channels} muted"))
}

/// A safety state that is on, for the top bar: its words, its short words,
/// its colour and its one action.
struct Safety {
    words: String,
    short: String,
    token: Token,
    act: Act,
}

/// The one action of a safety state.
#[derive(Clone, Copy)]
enum Act {
    /// Disarm solo in place on this cue bus.
    Disarm(CueId),
    /// Turn the generator or talkback off.
    TurnOff(ParamRef),
    /// End the virtual soundcheck.
    ReturnToLive,
    /// Open the Recorder screen: the player or the take that the
    /// protected pair cannot protect.
    Recorder,
}

impl Act {
    const fn label(self) -> &'static str {
        match self {
            Self::Disarm(_) => "Disarm",
            Self::TurnOff(_) => "Turn off",
            Self::ReturnToLive => "Return to live",
            Self::Recorder => "Recorder",
        }
    }

    fn run(self, cx: &mut Cx<'_>) {
        match self {
            Self::Disarm(cue) => cx.set(
                ParamRef::cue_param(cue, CueParam::SoloInPlace),
                ParamValue::Switch(false),
            ),
            Self::TurnOff(target) => cx.set(target, ParamValue::Switch(false)),
            Self::ReturnToLive => (cx.commands).push(crate::app::Command::Request(
                lambda_protocol::Request::Soundcheck(false, Vec::new()),
            )),
            Self::Recorder => cx.view.screen = crate::app::Screen::Recorder,
        }
    }
}

/// The safety states that are on, in this order: solo in place (each cue
/// bus), the generator, talkback (held or latched), the virtual
/// soundcheck, and what the protected pair cannot protect (its playback
/// or take).
fn safety(mirror: &Mirror) -> Vec<Safety> {
    let mut found = Vec::new();
    let Some(show) = mirror.show() else {
        return found;
    };
    let limits = (mirror.host())
        .and_then(|(report, _)| report.redundancy.as_ref())
        .map_or(&[][..], |redundancy| &redundancy.limits);
    for cue in CueId::ALL {
        if let Some(words) = sip_words(show, cue) {
            let token = if show.solo_in_place(cue) {
                Token::Fault
            } else {
                Token::Warn
            };
            found.push(Safety {
                words,
                short: format!("SIP {}", cue.name()),
                token,
                act: Act::Disarm(cue),
            });
        }
    }
    if show.generator.on {
        found.push(Safety {
            words: generator_words(show),
            short: "Generator on".to_owned(),
            token: Token::Warn,
            act: Act::TurnOff(ParamRef::Generator(GeneratorParam::On)),
        });
    }
    if show.talkback.on {
        found.push(Safety {
            words: "Talkback on".to_owned(),
            short: "Talkback on".to_owned(),
            token: Token::Warn,
            act: Act::TurnOff(ParamRef::Talkback(TalkbackParam::On)),
        });
    }
    if show.soundcheck.is_on() {
        found.push(Safety {
            words: format!("Virtual soundcheck: {}", super::soundcheck::on_words(show)),
            short: "Soundcheck".to_owned(),
            token: Token::Warn,
            act: Act::ReturnToLive,
        });
    }
    // What the pair cannot protect comes after the states that change
    // what plays now.
    for limit in limits {
        let short = match limit {
            ProtectionLimit::Playback { .. } => "Playback unprotected",
            ProtectionLimit::Recording(_) => "Take unprotected",
        };
        found.push(Safety {
            words: limit.words(),
            short: short.to_owned(),
            token: Token::Warn,
            act: Act::Recorder,
        });
    }
    found
}

/// True while a safety state is on.
pub fn any_safety(mirror: &Mirror) -> bool {
    !safety(mirror).is_empty()
}

/// How the safety states show in the top bar: each with its full words
/// and its action; each with short words and its action; or one "N
/// warnings" switch that opens the list of every state with its action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SafetyLook {
    /// Full words.
    Full,
    /// Short words.
    Short,
    /// One "N warnings" switch.
    Warnings,
}

/// The width of the safety states in each [`SafetyLook`], or `None` when
/// none is on.
pub fn safety_widths(ui: &Ui, mirror: &Mirror) -> Option<[(SafetyLook, f32); 3]> {
    let items = safety(mirror);
    if items.is_empty() {
        return None;
    }
    let total = |short: bool| -> f32 {
        (items.iter())
            .map(|item| {
                let words = if short { &item.short } else { &item.words };
                safety_width(ui, words, item.act.label())
            })
            .sum()
    };
    Some([
        (SafetyLook::Full, total(false)),
        (SafetyLook::Short, total(true)),
        (SafetyLook::Warnings, warnings_width(ui, items.len())),
    ])
}

/// "N warnings", or "1 warning".
fn warnings_label(count: usize) -> String {
    if count == 1 {
        "1 warning".to_owned()
    } else {
        format!("{count} warnings")
    }
}

/// The width of the "N warnings" switch, with the gap after it.
fn warnings_width(ui: &Ui, count: usize) -> f32 {
    crate::theme::widgets::toggle_width(ui, &warnings_label(count)) + space::S12
}

/// The width of one safety state with its action and the gaps after
/// them, in `ui`: as [`safety_row`] lays them out.
fn safety_width(ui: &Ui, words: &str, label: &str) -> f32 {
    let text = galley(ui, words, Role::Body, Token::Text, f32::INFINITY)
        .size()
        .x;
    let action = crate::theme::widgets::action_width(ui, label);
    DOT + space::S6 + text + space::S6 + action + space::S12
}

/// The safety states of the top bar in `look`: each with its mark and its
/// one action (Disarm, Turn off, Return to live, Recorder), whole; or one
/// "N warnings" switch that opens the list with every state and its
/// action. The top bar chooses the look from [`safety_widths`], so a
/// safety action is never cut or off screen (`docs/ui-design.md` §2.2).
pub fn safety_row(ui: &mut Ui, cx: &mut Cx<'_>, look: SafetyLook) {
    let items = safety(cx.mirror);
    if items.is_empty() {
        return;
    }
    let short = match look {
        SafetyLook::Full => Some(false),
        SafetyLook::Short => Some(true),
        SafetyLook::Warnings => None,
    };
    let mut run = None;
    if let Some(short) = short {
        for item in &items {
            let words = if short { &item.short } else { &item.words };
            state(ui, item.token, words, item.token);
            let response =
                action(ui, item.act.label(), cx.online, false).on_hover_text(item.words.as_str());
            if response.clicked() {
                run = Some(item.act);
            }
            ui.add_space(space::S6);
        }
    } else {
        let label = warnings_label(items.len());
        let response = toggle(ui, &label, true, true, Token::Fault, None)
            .on_hover_text("Safety states that are on. Open the list");
        // One row per state: its words in short form, its action in one
        // column at a fixed place; the full words on hover.
        egui::Popup::menu(&response).show(|ui| {
            egui::Grid::new("safety-list")
                .num_columns(2)
                .spacing(Vec2::new(space::S12, space::S6))
                .show(ui, |ui| {
                    for item in &items {
                        state(ui, item.token, &item.short, item.token);
                        if action(ui, item.act.label(), cx.online, false)
                            .on_hover_text(item.words.as_str())
                            .clicked()
                        {
                            run = Some(item.act);
                        }
                        ui.end_row();
                    }
                });
        });
    }
    if let Some(act) = run {
        act.run(cx);
    }
}

/// The popover of `signal`. Returns false to close it.
pub fn popover(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, signal: Signal) -> bool {
    match signal {
        Signal::Talkback => talkback(ui, cx, show),
        Signal::Generator => generator(ui, cx, show),
    }
    ui.add_space(space::S8);
    !action(ui, "Close  Esc", true, false).clicked()
}

/// Talkback: the input, the level, the destination buses and dim.
fn talkback(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let talkback = &show.talkback;
    let (names, _) = port_names(show, cx.mirror.capabilities());
    let label = |input: IoChannel| port_label(crate::screens::patch::Port::In, input, 1, names);
    let detail = talkback.input.map_or_else(|| "No input".to_owned(), label);
    popover_title(ui, "Talkback", &detail);
    section(ui, "Input");
    let count = active_backend(show, cx.mirror.capabilities()).map_or(0, |b| b.inputs);
    egui::ScrollArea::vertical()
        .id_salt("talkback-inputs")
        .max_height(LIST_HEIGHT)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            // The clock's inputs, then the player's tracks.
            let players = cx.mirror.recorder().map_or(0, |state| state.players);
            let rows = std::iter::once(None)
                .chain((0..count).map(|n| Some(IoChannel(n))))
                .chain(pick_starts(0, players, lambda_model::Width::Mono).map(Some));
            for input in rows {
                let text = input.map_or_else(|| "None".to_owned(), label);
                let picked = talkback.input == input;
                if list_row(ui, &text, "", picked, cx.online).clicked() && !picked {
                    cx.transact(vec![Edit::SetTalkbackInput(input)]);
                }
            }
        });
    if count == 0 {
        note(ui, "The clock source has no inputs.", Token::Dim);
    }
    section(ui, "Level");
    let level = inline_slider(
        ui,
        Id::new("talkback-level"),
        "Talkback level",
        talkback.level_db,
        Scale::FADER,
        0.0,
        cx.online,
    );
    if let Some(db) = level {
        cx.set(
            ParamRef::Talkback(TalkbackParam::Level),
            ParamValue::Number(db),
        );
    }
    buses(ui, cx, show, Signal::Talkback);
    ui.add_space(space::S8);
    let dim = talkback.dim_cue;
    if toggle(
        ui,
        "Dim cue bus while talking",
        cx.online,
        dim,
        Token::Warn,
        None,
    )
    .clicked()
    {
        cx.transact(vec![Edit::SetTalkbackDim(!dim)]);
    }
}

/// The generator: kind, frequency with presets, level, the destination
/// buses and On.
fn generator(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let generator = &show.generator;
    popover_title(ui, "Generator", if generator.on { "On" } else { "Off" });
    section(ui, "Kind");
    let labels = GeneratorKind::ALL.map(kind_name);
    let at = GeneratorKind::ALL
        .iter()
        .position(|kind| *kind == generator.kind);
    if let Some(index) = crate::theme::widgets::choice(ui, &labels, at, cx.online) {
        cx.set(
            ParamRef::Generator(GeneratorParam::Kind),
            ParamValue::Number(f32::from(GeneratorKind::ALL[index].code())),
        );
    }
    section(ui, "Frequency");
    let frequency = ParamRef::Generator(GeneratorParam::Frequency);
    let moved = inline_slider(
        ui,
        Id::new("generator-frequency"),
        "Generator frequency",
        generator.freq_hz,
        FREQ,
        lambda_dsp::generator::DEFAULT_FREQ_HZ,
        cx.online,
    );
    if let Some(hz) = moved {
        cx.set(frequency, ParamValue::Number(hz));
    }
    ui.horizontal(|ui| {
        for (hz, label) in PRESETS {
            let picked = generator.freq_hz.to_bits() == hz.to_bits();
            if action(ui, label, cx.online, picked).clicked() {
                cx.set(frequency, ParamValue::Number(hz));
            }
        }
    });
    if generator.kind != GeneratorKind::Sine {
        note(ui, "The frequency acts on the sine.", Token::Dim);
    }
    section(ui, "Level");
    let level = inline_slider(
        ui,
        Id::new("generator-level"),
        "Generator level",
        generator.level_db,
        LEVEL,
        lambda_dsp::generator::DEFAULT_LEVEL_DB,
        cx.online,
    );
    if let Some(db) = level {
        cx.set(
            ParamRef::Generator(GeneratorParam::Level),
            ParamValue::Number(db),
        );
    }
    note(
        ui,
        "dBFS: the peak of the sine, the RMS of the noise. At −18 no kind reaches full scale.",
        Token::Dim,
    );
    buses(ui, cx, show, Signal::Generator);
    ui.add_space(space::S8);
    let ready = !generator.buses.is_empty();
    let enabled = cx.online && (ready || generator.on);
    if toggle(ui, "On", enabled, generator.on, Token::Warn, None).clicked() {
        cx.set(
            ParamRef::Generator(GeneratorParam::On),
            ParamValue::Switch(!generator.on),
        );
    }
    if !ready {
        note(ui, "Pick a bus first.", Token::Dim);
    }
}

/// The destination buses of `signal`, as switches. A click sends the one
/// edit.
fn buses(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, signal: Signal) {
    section(ui, "Buses");
    if show.buses.is_empty() {
        note(ui, "The show has no bus.", Token::Dim);
        return;
    }
    let destinations = show.signal_buses(signal);
    egui::ScrollArea::vertical()
        .id_salt(("signal-buses", signal == Signal::Generator))
        .max_height(LIST_HEIGHT)
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for bus in &show.buses {
                    let on = destinations.contains(&bus.id);
                    if toggle(ui, &bus.name, cx.online, on, Token::Accent, None).clicked() {
                        cx.transact(vec![Edit::SetSignalBus {
                            signal,
                            bus: bus.id,
                            on: !on,
                        }]);
                    }
                }
            });
        });
}

/// In touch mode, the cue column's settings that are set once, which the
/// column leaves out so that its level fader keeps a usable height: "One
/// solo", Mono, Clear clips, the source when no strip is soloed, and the
/// Talkback and Generator popovers.
fn column_settings(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let cue = cx.view.cue;
    let bus = show.cue_bus(cue);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
        let exclusive = bus.solo_mode == lambda_model::SoloMode::Exclusive;
        if toggle(ui, "One solo", cx.online, exclusive, Token::Info, None)
            .on_hover_text("On: a new solo clears the other solos. Off: solos add up")
            .clicked()
        {
            crate::screens::mixer::toggle_solo_mode(cx, show);
        }
        if toggle(ui, "Mono", cx.online, bus.mono, Token::Warn, None).clicked() {
            let target = ParamRef::cue_param(cue, CueParam::Mono);
            cx.set(target, ParamValue::Switch(!bus.mono));
        }
        let latched = crate::screens::meters::any_latched(cx, show);
        if toggle(ui, "Clear clips", latched, false, Token::Text, None).clicked() {
            cx.view.meters.clips.clear_all(cx.now);
        }
    });
    let idle = match bus.idle {
        lambda_model::CueSource::Silent => "Silent".to_owned(),
        lambda_model::CueSource::Bus(id) => show
            .bus(id)
            .map_or_else(|_| "Missing".to_owned(), |bus| bus.name.clone()),
    };
    let response = list_row(ui, "When no solo", &idle, false, cx.online);
    if response.clicked() {
        cx.view.overlay = Some((Overlay::CueSource, response.rect.left_bottom()));
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S4;
        for (label, signal) in [
            ("Talkback…", Signal::Talkback),
            ("Generator…", Signal::Generator),
        ] {
            let response = toggle(ui, label, cx.online, false, Token::Text, None);
            if response.clicked() {
                cx.view.overlay = Some((Overlay::Signal(signal), response.rect.left_bottom()));
            }
        }
    });
}

/// The Monitor popover: every setting of this client's cue bus in one
/// place. The dim level and the PFL trim; the output delay, in ms and in
/// metres at the air temperature of the delay unit; the external input
/// (an input pair, its level and On); solo in place (armed on a deliberate
/// click, with what it does in words), the solo-safe channels, and input
/// priority. A move sets the value at once; a pick is one edit. Returns
/// false to close it.
pub fn monitor(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) -> bool {
    let cue = cx.view.cue;
    let bus = show.cue_bus(cue);
    let param = |param| ParamRef::cue_param(cue, param);
    popover_title(ui, "Monitor", cue.name());
    if crate::theme::Density::of(ui.ctx()) == crate::theme::Density::Touch {
        column_settings(ui, cx, show);
    }
    let db = |range: std::ops::RangeInclusive<f32>| Scale {
        min: *range.start(),
        max: *range.end(),
        curve: Curve::Linear,
        format: Format::Db,
    };
    section(ui, "Levels");
    let sliders = [
        (
            "Dim level",
            CueParam::DimLevel,
            bus.dim_db,
            db(range::DIM_DB),
            range::DIM_DEFAULT_DB,
        ),
        (
            "PFL trim",
            CueParam::PflTrim,
            bus.pfl_trim_db,
            db(range::PFL_TRIM_DB),
            0.0,
        ),
    ];
    for (label, target, value, scale, reset) in sliders {
        let id = Id::new(("monitor", label, cue));
        if let Some(value) = slider(ui, id, label, value, scale, reset, cx.online, None) {
            cx.set(param(target), ParamValue::Number(value));
        }
    }
    note(
        ui,
        "Dim lowers this cue bus by the dim level while Dim is on. The PFL trim lowers each \
         PFL source against the AFL sources.",
        Token::Dim,
    );
    delay(ui, cx, show);
    external(ui, cx, show);
    solo(ui, cx, show);
    ui.add_space(space::S8);
    !action(ui, "Close  Esc", true, false).clicked()
}

/// The output delay of this client's cue bus: the unit (the session's
/// delay unit, as for the channel and bus delays) and the delay, which the
/// operator can drag or type in that unit, with the delay in ms or metres
/// under it.
fn delay(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let cue = cx.view.cue;
    let delay_ms = show.cue_bus(cue).delay_ms;
    section(ui, "Output delay");
    let labels = DelayUnit::ALL.map(DelayUnit::symbol);
    let at = DelayUnit::ALL
        .iter()
        .position(|unit| *unit == cx.view.delay.unit);
    if let Some(index) = crate::theme::widgets::choice(ui, &labels, at, true) {
        cx.view.delay.unit = DelayUnit::ALL[index];
    }
    let scale = Scale::bus_delay(cx.view.delay.format(show.rate));
    let id = Id::new(("monitor-delay", cue));
    if let Some(value) = slider(ui, id, "Delay", delay_ms, scale, 0.0, cx.online, None) {
        let target = ParamRef::cue_param(cue, CueParam::Delay);
        cx.set(target, ParamValue::Number(value));
    }
    let other = if cx.view.delay.unit == DelayUnit::Ms {
        DelayUnit::Metres
    } else {
        DelayUnit::Ms
    };
    let format = DelayView {
        unit: other,
        ..cx.view.delay
    }
    .format(show.rate);
    let also = Scale::bus_delay(format).label(delay_ms);
    let temperature = cx.view.delay.temperature_c;
    note(
        ui,
        &format!(
            "That is {also} (sound at {temperature:.0} °C). It delays this cue bus's outputs, \
             so headphones or a wedge at the mix position line up with the PA."
        ),
        Token::Dim,
    );
}

/// The solo settings of this client's cue bus: solo in place (armed on a
/// deliberate click, with what it does in words), input priority, and the
/// solo-safe channels in a list that scrolls.
fn solo(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let cue = cx.view.cue;
    let bus = show.cue_bus(cue);
    section(ui, "Solo");
    let armed = bus.solo_in_place;
    // One cue bus at a time holds solo in place: the other one cannot arm.
    let held = show.sip_holder().filter(|holder| *holder != cue);
    let words = sip_words(show, cue).unwrap_or_else(|| "Solo in place".to_owned());
    let label = if armed {
        words.as_str()
    } else {
        "Arm solo in place"
    };
    if toggle(
        ui,
        label,
        cx.online && held.is_none(),
        armed,
        Token::Fault,
        None,
    )
    .clicked()
    {
        cx.set(
            ParamRef::cue_param(cue, CueParam::SoloInPlace),
            ParamValue::Switch(!armed),
        );
    }
    let (text, token) = match held {
        Some(holder) => (
            format!(
                "{} holds solo in place: one cue bus at a time can. Disarm it there first.",
                holder.name()
            ),
            Token::Warn,
        ),
        None => (
            "Armed, a channel solo on this cue bus mutes every other channel that is not \
             solo-safe, for the audience too. Buses are never muted."
                .to_owned(),
            if armed { Token::Fault } else { Token::Dim },
        ),
    };
    note(ui, &text, token);
    // The switch over the list, so a long list never hides it.
    let priority = bus.input_priority;
    if toggle(
        ui,
        "Input solo overrides bus solo",
        cx.online,
        priority,
        Token::Info,
        None,
    )
    .on_hover_text("On: while a channel is soloed, bus solos wait, and return after it")
    .clicked()
    {
        cx.set(
            ParamRef::cue_param(cue, CueParam::InputPriority),
            ParamValue::Switch(!priority),
        );
    }
    solo_safe(ui, cx, show);
}

/// The external input of this client's cue bus: the input pair (or None),
/// its level and On.
fn external(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let cue = cx.view.cue;
    let bus = show.cue_bus(cue);
    section(ui, "External input");
    let (names, _) = port_names(show, cx.mirror.capabilities());
    let label = |input: IoChannel| port_label(crate::screens::patch::Port::In, input, 2, names);
    let count = active_backend(show, cx.mirror.capabilities()).map_or(0, |b| b.inputs);
    egui::ScrollArea::vertical()
        .id_salt("cue-external-inputs")
        .max_height(LIST_HEIGHT)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            // The clock's input pairs, then the player's track pairs.
            let players = cx.mirror.recorder().map_or(0, |state| state.players);
            let pairs = (0..count.saturating_sub(1))
                .map(|n| Some(IoChannel(n)))
                .chain(pick_starts(0, players, lambda_model::Width::Stereo).map(Some));
            for input in std::iter::once(None).chain(pairs) {
                let text = input.map_or_else(|| "None".to_owned(), label);
                let picked = bus.external == input;
                if list_row(ui, &text, "", picked, cx.online).clicked() && !picked {
                    cx.transact(vec![Edit::SetCueExternal { cue, input }]);
                }
            }
        });
    if count < 2 {
        note(ui, "The clock source has no input pair.", Token::Dim);
    }
    let ready = bus.external.is_some();
    let level = slider(
        ui,
        Id::new(("cue-external-level", cue)),
        "External input level",
        bus.external_db,
        Scale::FADER,
        0.0,
        cx.online && ready,
        None,
    );
    if let Some(db) = level {
        let target = ParamRef::cue_param(cue, CueParam::ExternalLevel);
        cx.set(target, ParamValue::Number(db));
    }
    let on = bus.external_on;
    if toggle(
        ui,
        "External input on",
        cx.online && (ready || on),
        on,
        Token::Warn,
        None,
    )
    .clicked()
    {
        let target = ParamRef::cue_param(cue, CueParam::ExternalOn);
        cx.set(target, ParamValue::Switch(!on));
    }
}

/// The channels as switches: a lit channel is solo-safe, so solo in place
/// never mutes it. A click sends the one edit.
fn solo_safe(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    if show.channels.is_empty() {
        return;
    }
    ui.add_space(space::S4);
    note(ui, "Solo-safe channels", Token::Dim);
    egui::ScrollArea::vertical()
        .id_salt("solo-safe")
        .max_height(LIST_HEIGHT)
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for channel in &show.channels {
                    let safe = channel.solo_safe;
                    if toggle(ui, &channel.name, cx.online, safe, Token::Accent, None).clicked() {
                        cx.transact(vec![Edit::SetSoloSafe {
                            channel: channel.id,
                            safe: !safe,
                        }]);
                    }
                }
            });
        });
}
