//! The signal generator and talkback (`spec/dsp/generator.md`): the Talk
//! button and the entries of the cue column, their two popovers, and their
//! states in the top bar (`docs/ui-design.md` §4.4).
//!
//! Talk is momentary: a press turns talkback on and the release turns it
//! off. A Shift-click latches it; a click on a latched Talk releases it.
//! The engine turns talkback off when this client goes, so a lost link
//! never leaves it open.

use egui::{Id, Rect, Ui, Vec2};
use lambda_model::{
    Edit, GeneratorKind, GeneratorParam, IoChannel, ParamRef, ParamValue, Show, Signal,
    TalkbackParam, range,
};

use crate::app::{Cx, Overlay};
use crate::scale::{Curve, Format, Scale};
use crate::screens::patch::{active_backend, port_label, port_names};
use crate::theme::widgets::{
    action, inline_slider, list_row, note, popover_title, section, state, toggle, toggle_at,
};
use crate::theme::{ROW, Token, space};

/// The popovers' bus list and input list are this tall at most.
const LIST_HEIGHT: f32 = 200.0;

/// The frequency presets of the generator, in Hz.
const PRESETS: [(f32, &str); 4] = [
    (100.0, "100 Hz"),
    (440.0, "440 Hz"),
    (1_000.0, "1 kHz"),
    (10_000.0, "10 kHz"),
];

/// How the press that is down on Talk acts on its release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Press {
    /// The release turns talkback off: a momentary talk.
    Hold,
    /// The release does nothing: a latch, or the release of a latch.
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

/// Talk on the cue column, in `rect`: on while the pointer holds it, or
/// latched with Shift. It needs an input and a destination bus.
pub fn talk(ui: &Ui, cx: &mut Cx<'_>, show: &Show, rect: Rect) {
    let id = Id::new("cue-talk");
    let talkback = &show.talkback;
    let ready = talkback.input.is_some() && !talkback.buses.is_empty();
    let response = toggle_at(
        ui,
        rect,
        id,
        "Talk",
        cx.online && ready,
        talkback.on,
        Token::Warn,
    )
    .on_hover_text(if ready {
        "Hold to talk. Shift-click latches it"
    } else {
        "Pick an input and buses in Talkback…"
    });
    let down = response.is_pointer_button_down_on();
    let press = ui.data(|data| data.get_temp::<Press>(id));
    let set = |cx: &mut Cx<'_>, on: bool| {
        cx.set(
            ParamRef::Talkback(TalkbackParam::On),
            ParamValue::Switch(on),
        );
    };
    match (press, down) {
        (None, true) => {
            let shift = ui.input(|input| input.modifiers.shift);
            set(cx, !talkback.on);
            let press = if talkback.on || shift {
                Press::Stay
            } else {
                Press::Hold
            };
            ui.data_mut(|data| data.insert_temp(id, press));
        }
        (Some(press), false) => {
            if press == Press::Hold {
                set(cx, false);
            }
            ui.data_mut(|data| data.remove::<Press>(id));
        }
        _ => {}
    }
}

/// "Talkback…" and "Generator…" side by side in `rect`: each opens its
/// popover under it.
pub fn entries(ui: &Ui, cx: &mut Cx<'_>, rect: Rect) {
    let half = Vec2::new((rect.width() - space::S4) / 2.0, ROW);
    let entries = [
        (
            Rect::from_min_size(rect.min, half),
            "Talkback…",
            Signal::Talkback,
        ),
        (
            Rect::from_min_size(rect.min + Vec2::new(half.x + space::S4, 0.0), half),
            "Generator…",
            Signal::Generator,
        ),
    ];
    for (place, label, signal) in entries {
        let id = Id::new(("cue-signal", label));
        if toggle_at(ui, place, id, label, cx.online, false, Token::Text).clicked() {
            cx.view.overlay = Some((Overlay::Signal(signal), place.left_bottom()));
        }
    }
}

/// The top bar's states: "Generator on" while the generator plays and
/// "Talkback on" while talkback is on, each with Turn off, on every screen.
pub fn states(left: &mut Ui, cx: &mut Cx<'_>) {
    let Some(show) = cx.mirror.show() else {
        return;
    };
    let lines = [
        (
            show.generator.on,
            generator_words(show),
            ParamRef::Generator(GeneratorParam::On),
        ),
        (
            show.talkback.on,
            "Talkback on".to_owned(),
            ParamRef::Talkback(TalkbackParam::On),
        ),
    ];
    for (on, words, target) in lines {
        if !on {
            continue;
        }
        left.add_space(space::S12);
        state(left, Token::Warn, &words, Token::Warn);
        if action(left, "Turn off", cx.online, false).clicked() {
            cx.set(target, ParamValue::Switch(false));
        }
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
    let label = |input: IoChannel| port_label("In", input, 1, names);
    let detail = talkback.input.map_or_else(|| "No input".to_owned(), label);
    popover_title(ui, "Talkback", &detail);
    section(ui, "Input");
    let count = active_backend(show, cx.mirror.capabilities()).map_or(0, |b| b.inputs);
    egui::ScrollArea::vertical()
        .id_salt("talkback-inputs")
        .max_height(LIST_HEIGHT)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let rows = std::iter::once(None).chain((0..count).map(|n| Some(IoChannel(n))));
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
    ui.horizontal(|ui| {
        for kind in GeneratorKind::ALL {
            let picked = generator.kind == kind;
            if toggle(ui, kind_name(kind), cx.online, picked, Token::Accent, None).clicked() {
                cx.set(
                    ParamRef::Generator(GeneratorParam::Kind),
                    ParamValue::Number(f32::from(kind.code())),
                );
            }
        }
    });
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
