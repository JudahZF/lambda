//! Popovers: the add-channels, add-bus, add-direct-output, AES67 send,
//! name-strips and save-template forms, the FX, send, source, input,
//! output, cue source and AES67 receive input pickers, the strip and group
//! settings, the cue monitor levels, the preset libraries ([`library`]), the
//! remove confirmation, the notice
//! reasons and the pairing request. A
//! transparent scrim under an overlay closes it on an outside click.

use egui::{Align2, Id, Pos2, Sense, Ui};
use lambda_dsp::FxFamily;
use lambda_model::{
    AES67_CHANNELS, Aes67Receive, BusFormat, BusId, BusPreset, BusProfile, BusSend, ChannelId,
    CueSource, DirectTap, Edit, FxKind, GroupRef, InputPatch, InsertSlot, IoChannel, LayerItem,
    MAX_DCAS, MAX_LAYERS, MAX_MAIN_COLUMNS, MAX_MUTE_GROUPS, MAX_STREAM_CHANNELS, MainColumn,
    OutputPatch, OutputSource, PacketTime, Show, SourceSide, StreamId, Strip, StripRef, Width,
    channel_count, format_channels,
};
use lambda_protocol::{PluginRequest, PresetFilter};

use crate::app::{Armed, Command, Cx, Overlay, PairingAction, PairingRequest, Screen};
use crate::edits;
use crate::edits::{
    NewBus, NewChannels, SendForm, add_bus, add_channels, create_fx, create_plugin,
    main_sends_note, remove_strip, return_effects, send_refusal,
};
use crate::screens::editor::{PALETTE, kind_text};
use crate::screens::library;
use crate::screens::mixer;
use crate::screens::notice::{NoticeText, object_name};
use crate::screens::patch::{
    active_backend, covers, io_label, offered_taps, packet_time_name, pick_starts, source_format,
    source_name, tap_name,
};
use crate::screens::plugin::plugin_detail;
use crate::screens::strip::{rail_colour, width_name};
use crate::screens::{inserts, signals, softkeys};
use crate::theme::widgets::Hint as _;
use crate::theme::widgets::{
    action, guard_note, list_row, modal, note, number, popover, popover_title, text, text_field,
    toggle, two_step,
};
use crate::theme::{LINE, ROW, Role, TARGET, Token, radius, space};

/// The width of a form popover.
const WIDTH: f32 = 440.0;
/// The most channels that one form adds.
const MAX_COUNT: u8 = 64;

/// What the operator did in a popover this frame.
enum Outcome {
    /// Nothing; the popover stays.
    Open,
    /// Close the popover.
    Close,
    /// Send these edits as one transaction, then close.
    Commit(Vec<Edit>),
    /// Show this overlay in place of the popover, at the same place.
    Next(Overlay),
}

/// Draws the open overlay, if any.
#[allow(clippy::too_many_lines, reason = "one short arm per overlay kind")]
pub fn show(ctx: &egui::Context, cx: &mut Cx<'_>) {
    let Some((mut overlay, pos)) = cx.view.overlay.clone() else {
        return;
    };
    let show = cx.mirror.show();
    // Only the reasons and the Screen panel need no show: a notice can
    // come before one, and the lock is this screen's.
    if show.is_none() && !matches!(overlay, Overlay::Reasons | Overlay::Screen) {
        cx.view.overlay = None;
        return;
    }
    if scrim(ctx) {
        cx.view.overlay = None;
        return;
    }
    let width = match overlay {
        Overlay::Automix(_) => super::automix::POPOVER,
        Overlay::FxPicker(_) => WIDTH * 3.0,
        _ => WIDTH,
    };
    // A row of the popover can open another overlay in its place (the
    // Monitor popover's Talkback… and Generator…): that one stays.
    let before = cx.view.overlay.clone();
    let outcome = popover(
        ctx,
        // One area per kind: a new kind sizes itself before it shows.
        Id::new(("overlay", std::mem::discriminant(&overlay))),
        pos,
        Align2::LEFT_TOP,
        width,
        |ui| match (&mut overlay, show) {
            (Overlay::Reasons, _) => reasons(ui, cx),
            (Overlay::Screen, _) => kept(super::screen::panel(ui, cx)),
            (_, None) => Outcome::Close,
            (Overlay::AddChannels(form), Some(show)) => channels_form(ui, cx, show, form),
            (Overlay::AddBus(form), Some(show)) => bus_form(ui, cx, show, form),
            (Overlay::FxPicker(slot), Some(show)) => fx_picker(ui, cx, show, *slot),
            (Overlay::PluginBrowser(slot), Some(show)) => plugin_browser(ui, cx, show, *slot),
            (Overlay::MixPicker(strip), Some(show)) => mix_picker(ui, cx, show, *strip),
            (Overlay::AddSource(bus), Some(show)) => source_picker(ui, show, *bus),
            (Overlay::RemoveStrip(strip), Some(show)) => remove(ui, show, *strip),
            (Overlay::InputPicker(channel, side), Some(show)) => {
                input_picker(ui, cx, show, *channel, *side)
            }
            (Overlay::OutputPicker(source, current), Some(show)) => {
                output_picker(ui, cx, show, *source, *current)
            }
            (Overlay::AddDirect(tap), Some(show)) => direct_form(ui, cx, show, tap),
            (Overlay::AddTie, Some(show)) => tie_form(ui, cx, show),
            (Overlay::CueSource, Some(show)) => cue_source_picker(ui, cx, show),
            (Overlay::OutputGroup(output), Some(show)) => {
                output_group_picker(ui, cx, show, *output)
            }
            (Overlay::ReceiveInput { id, session }, Some(show)) => {
                receive_input_picker(ui, cx, show, *id, session)
            }
            (Overlay::SendForm(form), Some(show)) => send_form(ui, cx, show, form),
            (Overlay::StripSettings(strip), Some(show)) => strip_settings(ui, cx, show, *strip),
            (Overlay::GroupSettings(group), Some(show)) => group_settings(ui, cx, show, *group),
            (Overlay::Monitor, Some(show)) => kept(signals::monitor(ui, cx, show)),
            (Overlay::NameStrips(form), Some(show)) => name_strips_form(ui, cx, show, form),
            (Overlay::SaveTemplate(channel, name), Some(show)) => {
                save_template(ui, cx, show, *channel, name)
            }
            (Overlay::AssignColumn { column, fill }, Some(show)) => {
                assign_column(ui, cx, show, *column, fill)
            }
            (Overlay::MainColumn { column, add }, Some(show)) => {
                main_column(ui, cx, show, *column, *add)
            }
            (Overlay::LayerSettings, Some(show)) => layer_settings(ui, cx, show),
            (Overlay::FxLibrary(slot), Some(show)) => {
                kept(library::fx_library(ui, cx, show, *slot))
            }
            (Overlay::AddFromLibrary(slot), Some(show)) => {
                kept(library::add_from_library(ui, cx, show, *slot))
            }
            (Overlay::StripLibrary(strip), Some(show)) => {
                kept(library::strip_library(ui, cx, show, *strip))
            }
            (Overlay::SoftKeys, Some(show)) => kept(softkeys::editor(ui, cx, show)),
            (Overlay::Signal(signal), Some(show)) => kept(signals::popover(ui, cx, show, *signal)),
            (Overlay::SlotMenu(slot), Some(show)) => {
                inserts::menu(ui, cx, show, *slot).map_or(Outcome::Close, Outcome::Next)
            }
            (Overlay::UpdateInScenes(pick), Some(show)) => {
                kept(inserts::update_in_scenes(ui, cx, show, pick))
            }
            (Overlay::Preamp(channel), Some(show)) => {
                kept(super::preamp::popover(ui, cx, show, *channel))
            }
            (Overlay::Automix(group), Some(show)) => {
                kept(super::automix::popover(ui, cx, show, group))
            }
            (Overlay::Gang(gang), Some(show)) => kept(super::gang::popover(ui, cx, show, *gang)),
            (Overlay::SendGroups, Some(show)) => {
                kept(super::personal::groups_popover(ui, cx, show))
            }
        },
    )
    .inner;
    match outcome {
        Outcome::Open if cx.view.overlay == before => cx.view.overlay = Some((overlay, pos)),
        Outcome::Open => {}
        Outcome::Close => cx.view.overlay = None,
        Outcome::Next(next) => cx.view.overlay = Some((next, pos)),
        Outcome::Commit(edits) => {
            if let Overlay::RemoveStrip(strip) = overlay
                && cx.view.selected == Some(strip)
            {
                cx.view.selected = None;
            }
            // An FX return with its effect goes into mix mode, so the next
            // move raises a send to it. The mix waits for the bus.
            if let Overlay::AddBus(form) = overlay
                && form.preset == BusPreset::FxReturn
                && form.effect.is_some()
                && let Some(Edit::AddBus { bus, .. }) = edits.first()
            {
                cx.view.mix = Some(StripRef::Bus(bus.id));
                cx.view.screen = Screen::Mixer;
            }
            cx.view.overlay = None;
            cx.transact(edits);
        }
    }
}

/// The outcome of a popover that says only whether it stays open.
const fn kept(open: bool) -> Outcome {
    if open { Outcome::Open } else { Outcome::Close }
}

/// A transparent full-screen layer under popovers. Returns true when the
/// operator clicks it.
fn scrim(ctx: &egui::Context) -> bool {
    egui::Area::new(Id::new("scrim"))
        .order(egui::Order::Middle)
        .fixed_pos(Pos2::ZERO)
        .fade_in(false)
        .show(ctx, |ui| {
            let rect = ctx.content_rect();
            ui.allocate_rect(rect, Sense::click()).clicked()
        })
        .inner
}

/// A dim label then a row of choices.
fn choice_row(ui: &mut Ui, label: &str, add_contents: impl FnOnce(&mut Ui)) {
    text(ui, label, Role::Label, Token::Dim);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(space::S4, space::S4);
        add_contents(ui);
    });
    ui.add_space(space::S8);
}

/// `label`, such as Add, and Cancel. Returns the outcome when one is
/// clicked.
fn buttons(
    ui: &mut Ui,
    label: &str,
    enabled: bool,
    commit: impl FnOnce() -> Option<Vec<Edit>>,
) -> Outcome {
    ui.add_space(space::S4);
    let mut outcome = Outcome::Open;
    ui.horizontal(|ui| {
        if action(ui, label, enabled, false).clicked() {
            outcome = commit().map_or(Outcome::Close, Outcome::Commit);
        }
        if action(ui, "Cancel", true, false).clicked() {
            outcome = Outcome::Close;
        }
    });
    outcome
}

fn width_choice(ui: &mut Ui, width: &mut Width) {
    choice_row(ui, "Width", |ui| {
        let at = Some(usize::from(*width == Width::Stereo));
        if let Some(index) = crate::theme::widgets::choice(ui, &["Mono", "Stereo"], at, true) {
            *width = [Width::Mono, Width::Stereo][index];
        }
    });
}

/// The bus formats that the engine runs, and a choice of one. Before the
/// capabilities come, every format.
fn format_choice(ui: &mut Ui, cx: &Cx<'_>, format: &mut BusFormat) {
    let formats = cx
        .mirror
        .capabilities()
        .map_or_else(|| BusFormat::ALL.to_vec(), |caps| caps.bus_formats.clone());
    choice_row(ui, "Format", |ui| {
        let labels: Vec<&str> = formats.iter().map(|choice| choice.name()).collect();
        let at = formats.iter().position(|choice| choice == format);
        if let Some(index) = crate::theme::widgets::choice(ui, &labels, at, true) {
            *format = formats[index];
        }
    });
}

fn channels_form(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, form: &mut NewChannels) -> Outcome {
    popover_title(
        ui,
        "Add channels",
        &format!("after {}", show.channels.len()),
    );
    choice_row(ui, "Count", |ui| {
        if action(ui, "−", form.count > 1, false).clicked() {
            form.count -= 1;
        }
        text(ui, form.count.to_string(), Role::Body, Token::Text);
        if action(ui, "+", form.count < MAX_COUNT, false).clicked() {
            form.count += 1;
        }
    });
    width_choice(ui, &mut form.width);
    templates(ui, cx, show, form);
    ui.add_space(space::S8);
    let has_main = show.buses.iter().any(|bus| bus.preset == BusPreset::Main);
    if has_main
        && toggle(
            ui,
            "Send to main",
            true,
            form.send_to_main,
            Token::Text,
            None,
        )
        .clicked()
    {
        form.send_to_main = !form.send_to_main;
    }
    if !has_main {
        form.send_to_main = false;
    }
    let inputs = active_backend(show, cx.mirror.capabilities()).map_or(0, |backend| backend.inputs);
    if toggle(
        ui,
        "Patch inputs",
        true,
        form.patch_inputs,
        Token::Text,
        None,
    )
    .hint("Patch each channel to the next input that no channel uses")
    .clicked()
    {
        form.patch_inputs = !form.patch_inputs;
    }
    ui.add_space(space::S8);
    let built = add_channels(show, form, inputs);
    if let Err(error) = &built {
        note(ui, &error.to_string(), Token::Fault);
    }
    buttons(ui, "Add", cx.online && built.is_ok(), || built.ok())
}

/// The template choice of the add-channels form: None, then each template
/// of the show with its FX count, and Remove, which asks first.
fn templates(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, form: &mut NewChannels) {
    text(ui, "Template", Role::Label, Token::Dim);
    ui.spacing_mut().item_spacing.y = 0.0;
    if list_row(ui, "None", "empty inserts", form.template.is_none(), true).clicked() {
        form.template = None;
    }
    for template in &show.templates {
        let filled = template.inserts.iter().flatten().count();
        // A template applies as it is; the engine keeps kinds it does not
        // run as placeholders.
        let idle = template
            .inserts
            .iter()
            .flatten()
            .filter(|fx| !cx.mirror.runs_fx(fx.kind))
            .count();
        let detail = match idle {
            0 => format!("{filled} FX"),
            idle => format!("{filled} FX, {idle} not running"),
        };
        let current = form.template == Some(template.id);
        let size = egui::vec2(ui.available_width(), ROW);
        let layout = egui::Layout::right_to_left(egui::Align::Center);
        ui.allocate_ui_with_layout(size, layout, |ui| {
            ui.spacing_mut().item_spacing.x = space::S4;
            if two_step(
                ui,
                &mut cx.view.armed,
                Armed::RemoveTemplate(template.id),
                "Remove",
                "Confirm",
                cx.online,
            ) {
                cx.commands
                    .push(Command::Transact(vec![Edit::RemoveTemplate(template.id)]));
                if current {
                    form.template = None;
                }
            }
            if list_row(ui, &template.name, &detail, current, true).clicked() {
                form.template = Some(template.id);
            }
        });
    }
}

fn bus_form(ui: &mut Ui, cx: &Cx<'_>, show: &Show, form: &mut NewBus) -> Outcome {
    popover_title(ui, "Add bus", &format!("after {}", show.buses.len()));
    choice_row(ui, "Preset", |ui| {
        let presets = [
            BusPreset::Main,
            BusPreset::Aux,
            BusPreset::Group,
            BusPreset::FxReturn,
            BusPreset::Matrix,
        ];
        let labels = presets.map(BusPreset::default_name);
        let at = presets.iter().position(|preset| *preset == form.preset);
        if let Some(index) = crate::theme::widgets::choice(ui, &labels, at, true) {
            form.preset = presets[index];
        }
    });
    format_choice(ui, cx, &mut form.format);
    let profiles = cx.mirror.capabilities().map_or_else(
        || BusProfile::ALL.to_vec(),
        |caps| caps.bus_profiles.clone(),
    );
    choice_row(ui, "Input connections", |ui| {
        let labels: Vec<String> = profiles
            .iter()
            .map(|profile| profile.get().to_string())
            .collect();
        let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
        let at = profiles.iter().position(|profile| *profile == form.profile);
        if let Some(index) = crate::theme::widgets::choice(ui, &labels, at, true) {
            form.profile = profiles[index];
        }
    });
    if form.preset == BusPreset::Main {
        let switch = |ui: &mut Ui, label: &str, hint: &str, on: &mut bool| {
            if toggle(ui, label, true, *on, Token::Text, None)
                .hint(hint)
                .clicked()
            {
                *on = !*on;
            }
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(space::S4, space::S4);
            switch(
                ui,
                "Send strips to it",
                "A send from every channel, group and FX return that sends to no main bus",
                &mut form.feed_main,
            );
            switch(
                ui,
                "Patch outputs",
                "Patch the bus to the first free outputs",
                &mut form.patch_output,
            );
        });
        ui.add_space(space::S8);
    }
    if form.preset == BusPreset::FxReturn {
        let effects = return_effects(|kind| cx.mirror.runs_fx(kind));
        choice_row(ui, "Effect", |ui| {
            if toggle(ui, "None", true, form.effect.is_none(), Token::Text, None).clicked() {
                form.effect = None;
            }
            for kind in effects {
                let on = form.effect == Some(kind);
                if toggle(ui, kind.name(), true, on, Token::Text, None)
                    .hint("In insert 1, fully wet; the bus takes its name")
                    .clicked()
                {
                    form.effect = Some(kind);
                }
            }
        });
    }
    if let Some(words) = main_sends_note(show, form) {
        note(ui, &words, Token::Dim);
    }
    let outputs =
        active_backend(show, cx.mirror.capabilities()).map_or(0, |backend| backend.outputs);
    buttons(ui, "Add", cx.online, || Some(add_bus(show, *form, outputs)))
}

fn fx_picker(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, slot: InsertSlot) -> Outcome {
    let strip = object_name(Some(show), &[], slot.strip.into());
    // Up to three columns of families, as many as the popover has room
    // for (the window bounds it).
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "one to three columns"
    )]
    let count = ((ui.available_width() + 1.0) / WIDTH)
        .floor()
        .clamp(1.0, 3.0) as usize;
    popover_title(ui, "Add FX", &format!("{strip}, insert {}", slot.index + 1));
    ui.spacing_mut().item_spacing.y = 0.0;
    // Only kinds that the engine runs: others would be placeholders.
    let families: Vec<(FxFamily, Vec<FxKind>)> = FxFamily::ALL
        .into_iter()
        .map(|family| {
            let kinds: Vec<FxKind> = FxKind::ALL
                .into_iter()
                .filter(|kind| kind.family() == family && cx.mirror.runs_fx(*kind))
                .collect();
            (family, kinds)
        })
        .filter(|(_, kinds)| !kinds.is_empty())
        .collect();
    // Each column takes whole families, about its share of the rows.
    let rows: usize = families.iter().map(|(_, kinds)| kinds.len() + 1).sum();
    let mut parts: Vec<&[(FxFamily, Vec<FxKind>)]> = Vec::new();
    let mut start = 0;
    for column in 1..=count {
        let mut end = start;
        let mut held: usize = parts
            .iter()
            .flat_map(|part| part.iter())
            .map(|(_, kinds)| kinds.len() + 1)
            .sum();
        // A family goes in this column while its middle is before the
        // column's share of the rows.
        while let Some((_, kinds)) = families.get(end) {
            let size = kinds.len() + 1;
            if column < count && (2 * held + size) * count > 2 * rows * column {
                break;
            }
            held += size;
            end += 1;
        }
        parts.push(&families[start..end]);
        start = end;
    }
    let mut outcome = Outcome::Open;
    ui.columns(count, |columns| {
        for (ui, part) in columns.iter_mut().zip(parts) {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (family, kinds) in part {
                ui.add_space(space::S8);
                text(ui, family.name(), Role::Label, Token::Dim);
                for kind in kinds {
                    if let Some(next) = picker_row(ui, cx, show, slot, *kind) {
                        outcome = next;
                    }
                }
            }
        }
    });
    ui.add_space(space::S8);
    ui.horizontal(|ui| {
        if action(ui, "From library…", cx.online, false)
            .hint("Add an FX with the settings of a preset")
            .clicked()
        {
            library::open(
                cx.view,
                Overlay::AddFromLibrary(slot),
                ui.min_rect().left_top(),
                PresetFilter::Fx,
                None,
                None,
            );
            outcome = Outcome::Next(Overlay::AddFromLibrary(slot));
        }
        if action(ui, "Cancel", true, false).clicked() {
            outcome = Outcome::Close;
        }
    });
    outcome
}

/// One row of the FX picker. A click creates `kind` in `slot`; a plug-in
/// opens the plug-in browser.
fn picker_row(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    slot: InsertSlot,
    kind: FxKind,
) -> Option<Outcome> {
    if kind == FxKind::Plugin {
        let surround = matches!(slot.strip, StripRef::Bus(id) if show.bus(id).is_ok_and(|bus| bus.format.is_surround()));
        let detail = match (surround, plugins_unavailable(cx)) {
            (true, _) => "Not on surround",
            (false, Some(_)) => "Do not run",
            (false, None) => "VST3",
        };
        if !list_row(ui, "Plug-in…", detail, false, cx.online && !surround).clicked() {
            return None;
        }
        // The browser asks for a fresh catalogue each time it opens.
        cx.view.plugins.catalog = None;
        return Some(Outcome::Next(Overlay::PluginBrowser(slot)));
    }
    let detail = if kind.in_qubit_baseline() {
        ""
    } else {
        "PC only"
    };
    list_row(ui, kind.name(), detail, false, cx.online)
        .clicked()
        .then(|| {
            create_fx(show, slot, kind).map_or(Outcome::Close, |edit| Outcome::Commit(vec![edit]))
        })
}

/// Why plug-ins do not run on the engine's host, from its report, or
/// `None`.
fn plugins_unavailable<'a>(cx: &'a Cx<'_>) -> Option<&'a str> {
    (cx.mirror.host()).and_then(|(report, _)| report.plugins.as_deref())
}

/// The engine's plug-in catalogue. A click creates a plug-in instance in
/// `slot`, at the strip's width.
fn plugin_browser(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, slot: InsertSlot) -> Outcome {
    let strip = object_name(Some(show), &[], slot.strip.into());
    popover_title(
        ui,
        "Add plug-in",
        &format!("{strip}, insert {}", slot.index + 1),
    );
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut outcome = Outcome::Open;
    match cx.view.plugins.catalog.clone() {
        // The host says why plug-ins do not run; Setup has the remedy.
        _ if plugins_unavailable(cx).is_some() => {
            note(
                ui,
                "Plug-ins do not run: the helper programs are missing. Setup, Engine, Plug-ins says \
                 what to do.",
                Token::Warn,
            );
        }
        None => {
            cx.view
                .plugins
                .ask(PluginRequest::Catalog, &mut cx.commands);
            text(ui, "Loading plug-ins…", Role::Body, Token::Dim);
        }
        Some(catalog) if catalog.is_empty() => {
            note(ui, "This engine has no plug-ins.", Token::Dim);
        }
        Some(catalog) => {
            for plugin in catalog {
                let detail = plugin_detail(&plugin);
                if list_row(ui, &plugin.name, &detail, false, cx.online).clicked() {
                    outcome = create_plugin(show, slot, plugin)
                        .map_or(Outcome::Close, |edit| Outcome::Commit(vec![edit]));
                }
            }
        }
    }
    ui.add_space(space::S8);
    if action(ui, "Cancel", true, false).clicked() {
        outcome = Outcome::Close;
    }
    outcome
}

/// The mix picker of the strip page's mix column: "Own fader" (no mix),
/// then each bus with what `strip` sends to it. A pick makes it the mix
/// that the column and the mixer show (`View::mix`; a group mix ends).
/// While a bus that `strip` sends to is the mix, "Remove send" (two
/// steps) removes that send.
fn mix_picker(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, strip: StripRef) -> Outcome {
    let name = object_name(Some(show), &[], strip.into());
    popover_title(ui, "Mix", &format!("for {name}"));
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut pick = None;
    let current = cx.view.mix;
    if list_row(ui, "Own fader", "No mix", current.is_none(), true).clicked() {
        pick = Some(None);
    }
    for bus in &show.buses {
        let to = StripRef::Bus(bus.id);
        let detail = if to == strip {
            "This strip".to_owned()
        } else {
            match crate::screens::strip::find_send(show, strip, bus.id) {
                Some(send) if send.on => "Send".to_owned(),
                Some(_) => "Send off".to_owned(),
                None => send_refusal(show, strip, bus.id).unwrap_or_else(|| "No send".to_owned()),
            }
        };
        if list_row(ui, &bus.name, &detail, current == Some(to), true).clicked() {
            pick = Some(Some(to));
        }
    }
    if let Some(mix) = pick {
        cx.view.group_mix = None;
        cx.view.mix = mix;
        return Outcome::Close;
    }
    if let Some(StripRef::Bus(to)) = current
        && StripRef::Bus(to) != strip
        && crate::screens::strip::find_send(show, strip, to).is_some()
    {
        ui.add_space(space::S8);
        let bus = show.bus(to).map(|bus| bus.name.clone()).unwrap_or_default();
        if super::inserts::two_step_row(
            cx,
            ui,
            Armed::RemoveSend(strip, to),
            &format!("Remove send to {bus}"),
            "Confirm remove",
        ) {
            return Outcome::Commit(vec![Edit::RemoveSend { from: strip, to }]);
        }
    }
    ui.add_space(space::S8);
    if action(ui, "Cancel", true, false).clicked() {
        return Outcome::Close;
    }
    Outcome::Open
}

/// The strips that do not send to `bus` yet: channels, then the other
/// buses. A click adds the send at the bus's default tap. A strip that
/// cannot send to it ([`send_refusal`]) shows disabled, with the reason.
fn source_picker(ui: &mut Ui, show: &Show, bus: BusId) -> Outcome {
    let Ok(target) = show.bus(bus) else {
        return Outcome::Close;
    };
    popover_title(ui, "Add source", &format!("to {}", target.name));
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut outcome = Outcome::Open;
    let mut any = false;
    let candidates = show.strips().filter(|strip| {
        strip.strip_ref() != StripRef::Bus(bus) && !strip.sends().iter().any(|send| send.bus == bus)
    });
    for strip in candidates {
        any = true;
        let from = strip.strip_ref();
        let label = format!("{}  {}", mixer::strip_label(show, from), strip.name());
        let refusal = send_refusal(show, from, bus);
        let detail = refusal.clone().unwrap_or_else(|| kind_text(show, from));
        let row = list_row(ui, &label, &detail, false, refusal.is_none());
        if let Some(refusal) = &refusal {
            row.hint(refusal);
        } else if row.clicked() {
            outcome = Outcome::Commit(vec![Edit::AddSend {
                from,
                send: BusSend::new(bus, target.preset.default_tap()),
            }]);
        }
    }
    if !any {
        text(
            ui,
            "Every strip already sends to it.",
            Role::Body,
            Token::Dim,
        );
    }
    ui.add_space(space::S8);
    if action(ui, "Cancel", true, false).clicked() {
        outcome = Outcome::Close;
    }
    outcome
}

/// The strip picker for column `column` of the shown layer: every channel
/// and bus, the current one marked; Fill from here, which makes a pick
/// fill the columns to the end of the layer; Clear column; and Add
/// channels and Add bus, for a strip that is not there yet.
fn assign_column(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    column: usize,
    fill: &mut bool,
) -> Outcome {
    let Some(layer) = mixer::current(show, cx.view) else {
        return Outcome::Close;
    };
    let index = mixer::current_index(show, cx.view);
    let current = layer.columns.get(column).copied().flatten();
    popover_title(
        ui,
        &format!("Column {}", column + 1),
        &format!("Layer {}", mixer::letter(index)),
    );
    let mut outcome = Outcome::Open;
    if toggle(ui, "Fill from here", true, *fill, Token::Accent, None)
        .hint(
            "A pick puts that strip here and the strips after it, in show order, \
             on the columns to the end of the layer",
        )
        .clicked()
    {
        *fill = !*fill;
    }
    ui.add_space(space::S6);
    let filling = *fill;
    let pick = |item: Option<LayerItem>| {
        let edits = match item.and_then(LayerItem::strip) {
            Some(strip) if filling => edits::fill_columns(show, index, column, strip),
            _ => edits::assign_column(show, index, column, item),
        };
        edits.map_or(Outcome::Close, Outcome::Commit)
    };
    egui::ScrollArea::vertical()
        .max_height(LIST_HEIGHT)
        .show(ui, |ui| {
            let groups: [(&str, Vec<&dyn Strip>); 2] = [
                (
                    "Channels",
                    show.channels.iter().map(|ch| ch as &dyn Strip).collect(),
                ),
                (
                    "Buses",
                    show.buses.iter().map(|bus| bus as &dyn Strip).collect(),
                ),
            ];
            for (title, strips) in groups {
                if strips.is_empty() {
                    continue;
                }
                text(ui, title, Role::Label, Token::Dim);
                for strip in strips {
                    let at = strip.strip_ref();
                    let label = format!("{}  {}", mixer::strip_label(show, at), strip.name());
                    let row = list_row(
                        ui,
                        &label,
                        width_name(strip.width()),
                        current == Some(at.into()),
                        cx.online,
                    );
                    if row.clicked() {
                        outcome = pick(Some(at.into()));
                    }
                }
                ui.add_space(space::S6);
            }
            if let Some(group) = group_rows(ui, show, current, cx.online) {
                outcome = pick(Some(group));
            }
        });
    ui.add_space(space::S4);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(space::S4, space::S4);
        if action(ui, "Clear column", cx.online && current.is_some(), false).clicked() {
            outcome = pick(None);
        }
        if action(ui, "Add channels…", cx.online, false).clicked() {
            outcome = Outcome::Next(Overlay::AddChannels(NewChannels::for_show(show)));
        }
        if action(ui, "Add bus…", cx.online, false).clicked() {
            outcome = Outcome::Next(Overlay::AddBus(NewBus::for_show(show)));
        }
        if let Some(added) = new_group(ui, show, index, column, cx.online) {
            outcome = added;
        }
    });
    cancel(ui, outcome)
}

/// The picker for column `column` of the main section, or, with `add`,
/// for a new column after it: Mixed bus, Cue, or a channel or bus. A pick
/// that another column holds moves here. Under the list: Add column after
/// (up to [`MAX_MAIN_COLUMNS`]), Remove column (not the last one) and
/// Automatic (every main bus, then Cue).
#[allow(clippy::too_many_lines, reason = "one list, then its four actions")]
fn main_column(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, column: usize, add: bool) -> Outcome {
    let columns = mixer::main_columns(show);
    let current = (!add).then(|| columns.get(column).copied()).flatten();
    let title = if add {
        "New main column".to_owned()
    } else {
        format!("Main column {}", column + 1)
    };
    popover_title(ui, &title, "Pinned at the right of every layer");
    let mut outcome = Outcome::Open;
    let pick = |pick: MainColumn| {
        edits::pick_main_column(show, column, pick, add)
            .map_or(Outcome::Close, |edit| Outcome::Commit(vec![edit]))
    };
    let online = cx.online;
    egui::ScrollArea::vertical()
        .max_height(LIST_HEIGHT)
        .show(ui, |ui| {
            text(ui, "Follows", Role::Label, Token::Dim);
            let mixed = list_row(
                ui,
                "Mixed bus",
                "Main 1 without a bus mix",
                current == Some(MainColumn::Mix),
                online,
            )
            .hint("The bus of the active mix. While no bus mix is active, the first main bus");
            if mixed.clicked() {
                outcome = pick(MainColumn::Mix);
            }
            if list_row(
                ui,
                "Cue",
                "Cue A or B",
                current == Some(MainColumn::Cue),
                online,
            )
            .clicked()
            {
                outcome = pick(MainColumn::Cue);
            }
            ui.add_space(space::S6);
            let groups: [(&str, Vec<&dyn Strip>); 2] = [
                (
                    "Channels",
                    show.channels.iter().map(|ch| ch as &dyn Strip).collect(),
                ),
                (
                    "Buses",
                    show.buses.iter().map(|bus| bus as &dyn Strip).collect(),
                ),
            ];
            for (title, strips) in groups {
                if strips.is_empty() {
                    continue;
                }
                text(ui, title, Role::Label, Token::Dim);
                for strip in strips {
                    let at = MainColumn::from(strip.strip_ref());
                    let label = format!(
                        "{}  {}",
                        mixer::strip_label(show, strip.strip_ref()),
                        strip.name()
                    );
                    let row = list_row(
                        ui,
                        &label,
                        width_name(strip.width()),
                        current == Some(at),
                        online,
                    );
                    if row.clicked() {
                        outcome = pick(at);
                    }
                }
                ui.add_space(space::S6);
            }
        });
    ui.add_space(space::S4);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(space::S4, space::S4);
        let room = columns.len() < MAX_MAIN_COLUMNS;
        if !add && action(ui, "Add column after", online && room, false).clicked() {
            outcome = Outcome::Next(Overlay::MainColumn { column, add: true });
        }
        if !add
            && two_step(
                ui,
                &mut cx.view.armed,
                Armed::RemoveMainColumn(column),
                "Remove column",
                "Confirm remove",
                online && columns.len() > 1,
            )
            && let Some(edit) = edits::remove_main_column(show, column)
        {
            outcome = Outcome::Commit(vec![edit]);
        }
        if action(ui, "Automatic", online && show.layers.main.is_some(), false)
            .hint("Every main bus, then Cue")
            .clicked()
        {
            outcome = Outcome::Commit(vec![Edit::SetMainColumns(None)]);
        }
    });
    cancel(ui, outcome)
}

/// The DCA and mute groups of the column picker, the current one marked.
/// Returns the picked one.
fn group_rows(
    ui: &mut Ui,
    show: &Show,
    current: Option<LayerItem>,
    online: bool,
) -> Option<LayerItem> {
    let dcas = (show.dcas.iter()).map(|dca| (GroupRef::Dca(dca.id), &dca.name, "DCA"));
    let mutes = (show.mute_groups.iter())
        .map(|group| (GroupRef::Mute(group.id), &group.name, "Mute group"));
    let groups: Vec<_> = dcas.chain(mutes).collect();
    if !groups.is_empty() {
        text(ui, "Groups", Role::Label, Token::Dim);
    }
    let mut picked = None;
    for (group, name, kind) in groups {
        let label = format!("{}  {name}", mixer::group_label(show, group));
        let item = LayerItem::from(group);
        if list_row(ui, &label, kind, current == Some(item), online).clicked() {
            picked = Some(item);
        }
    }
    picked
}

/// Add DCA and Add mute group of the column picker: a click adds the group
/// and puts it on column `column` of layer `index`, in one transaction.
fn new_group(
    ui: &mut Ui,
    show: &Show,
    index: usize,
    column: usize,
    online: bool,
) -> Option<Outcome> {
    let new_groups = [
        ("Add DCA", show.dcas.len() < MAX_DCAS, edits::new_dca(show)),
        (
            "Add mute group",
            show.mute_groups.len() < MAX_MUTE_GROUPS,
            edits::new_mute_group(show),
        ),
    ];
    let mut outcome = None;
    for (label, room, edit) in new_groups {
        if action(ui, label, online && room, false).clicked() {
            let item = match &edit {
                Edit::AddDca { dca, .. } => Some(LayerItem::Dca(dca.id)),
                Edit::AddMuteGroup { group, .. } => Some(LayerItem::MuteGroup(group.id)),
                _ => None,
            };
            outcome = Some(
                edits::assign_column(show, index, column, item).map_or(Outcome::Close, |layer| {
                    Outcome::Commit(std::iter::once(edit).chain(layer).collect())
                }),
            );
        }
    }
    outcome
}

/// A group's settings: its name, its colour (a DCA), and Remove, which
/// asks first. Every other change goes at once. The popover stays.
fn group_settings(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, group: GroupRef) -> Outcome {
    let (Ok(name), Ok(members)) = (show.group_name(group), show.members(group)) else {
        return Outcome::Close;
    };
    let online = cx.online;
    let kind = match group {
        GroupRef::Dca(_) => "DCA",
        GroupRef::Mute(_) => "Mute group",
    };
    let detail = format!("{kind} · {} members", members.len());
    popover_title(ui, "Group settings", &detail);
    let mut outcome = Outcome::Open;
    choice_row(ui, "Name", |ui| {
        if let Some(draft) = &mut cx.view.rename {
            let response = text_field(ui, draft, "Group name", 180.0);
            let enter =
                response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if action(ui, "Done", online, false).clicked() || enter {
                let new = draft.trim().to_owned();
                cx.view.rename = None;
                if !new.is_empty() && new != name {
                    let edit = Edit::RenameGroup { group, name: new };
                    cx.commands.push(Command::Transact(vec![edit]));
                }
            } else if action(ui, "Cancel", true, false).clicked() {
                cx.view.rename = None;
            }
        } else {
            text(ui, name, Role::Strong, Token::Text);
            if action(ui, "Rename", online, false).clicked() {
                cx.view.rename = Some(name.to_owned());
            }
        }
    });
    if let GroupRef::Dca(dca) = group
        && let Ok(current) = show.dca(dca).map(|dca| dca.colour)
    {
        choice_row(ui, "Colour", |ui| {
            for colour in PALETTE {
                let (rect, response) =
                    ui.allocate_exact_size(egui::Vec2::splat(TARGET), Sense::click());
                ui.painter()
                    .rect_filled(rect.shrink(8.0), radius::SMALL, rail_colour(colour));
                let border = if current == colour {
                    Some(Token::Text)
                } else if response.hovered() {
                    Some(Token::Dim)
                } else {
                    None
                };
                if let Some(border) = border {
                    ui.painter().rect_stroke(
                        rect,
                        radius::SMALL,
                        border.hairline(),
                        egui::StrokeKind::Inside,
                    );
                }
                if response.clicked() && current != colour && online {
                    let edit = Edit::SetDcaColour { dca, colour };
                    cx.commands.push(Command::Transact(vec![edit]));
                }
            }
        });
    }
    ui.add_space(space::S8);
    ui.horizontal(|ui| {
        if two_step(
            ui,
            &mut cx.view.armed,
            Armed::RemoveGroup(group),
            "Remove",
            "Confirm remove",
            online,
        ) {
            outcome = Outcome::Commit(vec![Edit::RemoveGroup(group)]);
        }
        if action(ui, "Close", true, false).clicked() {
            outcome = Outcome::Close;
        }
    });
    outcome
}

/// The shown layer's settings: its place, New layer and Remove, which asks
/// first. For automatic layers, a note that a change makes them the show's
/// own.
fn layer_settings(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) -> Outcome {
    let Some(layer) = mixer::current(show, cx.view) else {
        return Outcome::Close;
    };
    let index = mixer::current_index(show, cx.view);
    let count = mixer::layers(show).len();
    let online = cx.online;
    popover_title(
        ui,
        "Layer settings",
        &format!("Layer {}", mixer::letter(index)),
    );
    if layer.id.is_none() {
        note(
            ui,
            "These are automatic layers. A change here makes them this show's own layers.",
            Token::Dim,
        );
        ui.add_space(space::S8);
    }
    let mut outcome = Outcome::Open;
    let commit = |edits: Option<Vec<Edit>>| edits.map_or(Outcome::Close, Outcome::Commit);
    choice_row(ui, "Place", |ui| {
        let up = action(ui, "Move up", online && index > 0, false).clicked();
        let down = action(ui, "Move down", online && index + 1 < count, false).clicked();
        let to = match (up, down) {
            (true, _) => index - 1,
            (_, true) => index + 1,
            _ => return,
        };
        outcome = commit(edits::move_layer(show, index, to));
        cx.view.layer = to;
    });
    ui.horizontal(|ui| {
        let room = show.layers.layers.len() < MAX_LAYERS;
        if action(ui, "New layer", online && room, false).clicked() {
            outcome = Outcome::Commit(edits::new_layer(show));
            cx.view.layer = count;
        }
        if two_step(
            ui,
            &mut cx.view.armed,
            Armed::RemoveLayer(index),
            "Remove layer",
            "Confirm remove",
            online && count > 1,
        ) {
            outcome = commit(edits::remove_layer(show, index));
            cx.view.layer = index.saturating_sub(1);
        }
    });
    cancel(ui, outcome)
}

/// A strip's settings: its name, colour, place and width; for a channel,
/// Save inserts as template; the strip library and Save strip as preset;
/// Name strips; and Remove. A width change and
/// Remove ask first; every other change goes at once. The popover stays.
fn strip_settings(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, strip: StripRef) -> Outcome {
    let Ok(view) = show.strip(strip) else {
        return Outcome::Close;
    };
    let online = cx.online;
    popover_title(ui, "Strip settings", &kind_text(show, strip));
    let mut outcome = Outcome::Open;
    choice_row(ui, "Name", |ui| {
        if let Some(draft) = &mut cx.view.rename {
            let response = text_field(ui, draft, "Strip name", 180.0);
            let enter =
                response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if action(ui, "Done", online, false).clicked() || enter {
                let name = draft.trim().to_owned();
                cx.view.rename = None;
                if !name.is_empty() && name != view.name() {
                    cx.commands
                        .push(Command::Transact(vec![Edit::RenameStrip { strip, name }]));
                }
            } else if action(ui, "Cancel", true, false).clicked() {
                cx.view.rename = None;
            }
        } else {
            text(ui, view.name(), Role::Strong, Token::Text);
            if action(ui, "Rename", online, false).clicked() {
                cx.view.rename = Some(view.name().to_owned());
            }
        }
    });
    choice_row(ui, "Colour", |ui| {
        for colour in PALETTE {
            let (rect, response) =
                ui.allocate_exact_size(egui::Vec2::splat(TARGET), Sense::click());
            ui.painter()
                .rect_filled(rect.shrink(8.0), radius::SMALL, rail_colour(colour));
            let border = if view.colour() == colour {
                Some(Token::Text)
            } else if response.hovered() {
                Some(Token::Dim)
            } else {
                None
            };
            if let Some(border) = border {
                ui.painter().rect_stroke(
                    rect,
                    radius::SMALL,
                    border.hairline(),
                    egui::StrokeKind::Inside,
                );
            }
            if response.clicked() && view.colour() != colour && online {
                cx.commands
                    .push(Command::Transact(vec![Edit::SetColour { strip, colour }]));
            }
        }
    });
    place_row(ui, cx, show, strip);
    width_row(ui, cx, show, strip, view.width());
    if let StripRef::Channel(channel) = strip
        && let Some(next) = super::automix::strip_row(ui, cx, show, channel)
    {
        outcome = Outcome::Next(next);
    }
    if let StripRef::Channel(channel) = strip
        && action(ui, "Save inserts as template…", online, false)
            .hint("A template that new channels can start from")
            .clicked()
    {
        outcome = Outcome::Next(Overlay::SaveTemplate(channel, view.name().to_owned()));
    }
    ui.add_space(space::S8);
    if library_row(ui, cx, strip, view.name()) {
        outcome = Outcome::Next(Overlay::StripLibrary(strip));
    }
    ui.add_space(space::S8);
    ui.horizontal(|ui| {
        if action(ui, "Name strips…", online, false)
            .hint("Name this strip and the next ones with a prefix and a number")
            .clicked()
        {
            outcome = Outcome::Next(Overlay::NameStrips(edits::NameStrips::new(show, strip)));
        }
        if action(ui, "Remove…", online, false).clicked() {
            outcome = Outcome::Next(Overlay::RemoveStrip(strip));
        }
        if action(ui, "Close", true, false).clicked() {
            outcome = Outcome::Close;
        }
    });
    outcome
}

/// Library and Save strip as preset of a strip named `name`. Returns true
/// when one opens the strip library.
fn library_row(ui: &mut Ui, cx: &mut Cx<'_>, strip: StripRef, name: &str) -> bool {
    let online = cx.online;
    ui.horizontal(|ui| {
        let open = action(ui, "Library…", online, false)
            .hint("Recall a strip preset")
            .clicked();
        let save = action(ui, "Save strip as preset…", online, false)
            .hint("Store this strip's processing in the engine's library")
            .clicked();
        if open || save {
            let name = save.then(|| name.to_owned());
            let overlay = Overlay::StripLibrary(strip);
            let pos = ui.min_rect().left_top();
            library::open(cx.view, overlay, pos, PresetFilter::Strip, None, name);
        }
        open || save
    })
    .inner
}

/// Mono and Stereo, the current one marked. A click on the other one asks
/// first: a line says what the change does, then Confirm sends it.
fn width_row(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, strip: StripRef, width: Width) {
    let online = cx.online;
    choice_row(ui, "Width", |ui| {
        let at = Some(usize::from(width == Width::Stereo));
        if crate::theme::widgets::choice(ui, &["Mono", "Stereo"], at, online).is_some() {
            cx.view.armed = Some(Armed::SetWidth(strip));
        }
    });
    if cx.view.armed != Some(Armed::SetWidth(strip)) {
        return;
    }
    let other = match width {
        Width::Mono => Width::Stereo,
        Width::Stereo => Width::Mono,
    };
    note(ui, &edits::width_note(show, strip, other), Token::Dim);
    ui.horizontal(|ui| {
        let confirm = format!("Confirm {}", width_name(other));
        if action(ui, &confirm, online, true).clicked() {
            cx.view.armed = None;
            cx.commands.push(Command::Transact(vec![Edit::SetWidth {
                strip,
                width: other,
            }]));
        }
        if action(ui, "Cancel", true, false).clicked() {
            cx.view.armed = None;
        }
    });
    ui.add_space(space::S8);
}

/// Names a strip and the next strips of its kind: a prefix, the first
/// number and the count, then the names that it gives.
fn name_strips_form(
    ui: &mut Ui,
    cx: &Cx<'_>,
    show: &Show,
    form: &mut edits::NameStrips,
) -> Outcome {
    let kind = match form.strip {
        StripRef::Channel(_) => "channels",
        StripRef::Bus(_) => "buses",
    };
    popover_title(ui, "Name strips", &format!("{kind} in show order"));
    let field = ui.available_width() - space::S12;
    text(ui, "Prefix", Role::Label, Token::Dim);
    text_field(ui, &mut form.prefix, "Such as Tom", field);
    ui.add_space(space::S8);
    let room = u16::try_from(edits::same_kind_from(show, form.strip).len()).unwrap_or(u16::MAX);
    choice_row(ui, "First number", |ui| {
        number(ui, "First number", &mut form.start, 0..=9999, 1.0, 56.0);
    });
    choice_row(ui, "Strips", |ui| {
        number(ui, "Strips", &mut form.count, 1..=room.max(1), 1.0, 56.0);
        text(ui, format!("at most {room}"), Role::Body, Token::Dim);
    });
    let edits = edits::name_strips(show, form);
    let names: Vec<&str> = edits
        .iter()
        .filter_map(|edit| match edit {
            Edit::RenameStrip { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    let ready = !form.prefix.trim().is_empty() && !names.is_empty();
    if let ([first, ..], [.., last]) = (&names[..], &names[..]) {
        let words = if names.len() == 1 {
            format!("Names it {first}.")
        } else {
            format!("Names them {first} to {last}.")
        };
        note(ui, &words, Token::Dim);
        ui.add_space(space::S8);
    }
    buttons(ui, "Name", cx.online && ready, || Some(edits.clone()))
}

/// Saves the inserts of `channel` as a new template named `name`: each
/// FX's kind, values and bypass. Plug-ins are left out, and the form says
/// so.
fn save_template(
    ui: &mut Ui,
    cx: &Cx<'_>,
    show: &Show,
    channel: ChannelId,
    name: &mut String,
) -> Outcome {
    let Ok((template, plugins)) = edits::template_of(show, channel, name) else {
        return Outcome::Close;
    };
    let filled = template.inserts.iter().flatten().count();
    popover_title(ui, "Save inserts as template", &format!("{filled} FX"));
    let field = ui.available_width() - space::S12;
    text(ui, "Name", Role::Label, Token::Dim);
    text_field(ui, name, "Template name", field);
    ui.add_space(space::S8);
    let words = match plugins {
        0 => None,
        1 => Some("1 plug-in insert is left out: a template holds built-in effects only."),
        _ => Some("The plug-in inserts are left out: a template holds built-in effects only."),
    };
    if let Some(words) = words {
        note(ui, words, Token::Warn);
        ui.add_space(space::S8);
    }
    let ready = !template.name.is_empty();
    buttons(ui, "Save", cx.online && ready, || {
        Some(vec![Edit::PutTemplate(template)])
    })
}

/// Move left and Move right of a strip in its kind's order.
fn place_row(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, strip: StripRef) {
    let online = cx.online;
    choice_row(ui, "Place", |ui| {
        let (index, count) = match strip {
            StripRef::Channel(id) => (
                show.channels.iter().position(|ch| ch.id == id),
                show.channels.len(),
            ),
            StripRef::Bus(id) => (
                show.buses.iter().position(|bus| bus.id == id),
                show.buses.len(),
            ),
        };
        let Some(index) = index else { return };
        let left = action(ui, "Move left", online && index > 0, false).clicked();
        let right = action(ui, "Move right", online && index + 1 < count, false).clicked();
        let to = match (left, right) {
            (true, _) => index - 1,
            (_, true) => index + 1,
            _ => return,
        };
        let Ok(to) = u32::try_from(to) else { return };
        let edit = match strip {
            StripRef::Channel(channel) => Edit::MoveChannel { channel, to },
            StripRef::Bus(bus) => Edit::MoveBus { bus, to },
        };
        cx.commands.push(Command::Transact(vec![edit]));
    });
}

fn remove(ui: &mut Ui, show: &Show, strip: StripRef) -> Outcome {
    let name = object_name(Some(show), &[], strip.into());
    popover_title(ui, &format!("Remove {name}?"), "");
    note(
        ui,
        "Its inserts, sends and patch go with it. Scenes and the MIDI map forget it.",
        Token::Dim,
    );
    ui.add_space(LINE / 2.0);
    let mut outcome = Outcome::Open;
    ui.horizontal(|ui| {
        if action(ui, "Remove", true, false).clicked() {
            outcome = Outcome::Commit(vec![remove_strip(strip)]);
        }
        if action(ui, "Cancel", true, false).clicked() {
            outcome = Outcome::Close;
        }
    });
    outcome
}

/// Every reason of the notice, each on its own line. Closes when the
/// notice goes.
fn reasons(ui: &mut Ui, cx: &Cx<'_>) -> Outcome {
    let Some(notice) = cx.mirror.notice() else {
        return Outcome::Close;
    };
    let text = NoticeText::of(notice, cx.mirror.show());
    popover_title(ui, text.title, "");
    for detail in &text.details {
        note(ui, detail, Token::Text);
        ui.add_space(space::S4);
    }
    ui.add_space(space::S4);
    if action(ui, "Close", true, false).clicked() {
        Outcome::Close
    } else {
        Outcome::Open
    }
}

/// The pairing request, a modal in the middle of the screen: the client's
/// name, the code alone on its line, the time left, the access that the
/// code gives with its picker (the buses of `show`, this machine's show),
/// Dismiss and Reset pairing. Esc dismisses it. Keyboard focus stays in
/// it, on Dismiss unless the operator moves it. Returns what the operator
/// did.
pub fn pairing(
    ctx: &egui::Context,
    request: &PairingRequest,
    show: Option<&lambda_model::Show>,
) -> Option<PairingAction> {
    let seconds = request.expires_in.as_secs();
    let (chosen, escape) = modal(ctx, Id::new("pairing"), WIDTH, |ui| {
        popover_title(ui, &format!("Pair {}?", request.name), "");
        note(
            ui,
            "Read this code out to the person at that client.",
            Token::Dim,
        );
        ui.add_space(space::S8);
        text(ui, &request.code, Role::Display, Token::Text);
        text(
            ui,
            format!("Expires in {}:{:02}", seconds / 60, seconds % 60),
            Role::Body,
            Token::Dim,
        );
        ui.add_space(space::S8);
        let access = crate::screens::access::words(&request.access, show);
        text(
            ui,
            format!("The client gets {access}."),
            Role::Body,
            Token::Text,
        );
        let picked = crate::screens::access::pick_access(ui, &request.access, show, true);
        if show.is_none() {
            note(
                ui,
                "To give the code a mix, show this machine's engine (Connect, Use this machine).",
                Token::Dim,
            );
        }
        ui.add_space(space::S8);
        // Reset pairing takes two taps. The modal has no view state: the
        // arm is in egui's memory.
        let key = Id::new("pairing-reset");
        let mut armed = ui
            .data(|data| data.get_temp::<bool>(key))
            .unwrap_or(false)
            .then_some(());
        let answer = ui
            .horizontal(|ui| {
                let dismiss = action(ui, "Dismiss", true, false);
                let reset = two_step(ui, &mut armed, (), "Reset pairing", "Confirm reset", true);
                if ui.ctx().memory(egui::Memory::focused).is_none() {
                    dismiss.request_focus();
                }
                if dismiss.clicked() {
                    Some(PairingAction::Dismiss)
                } else if reset {
                    Some(PairingAction::Reset)
                } else {
                    None
                }
            })
            .inner;
        guard_note(
            ui,
            "Reset pairing cancels this code and clears the wrong-code lock. The next request \
             gets a new code. Paired clients stay paired.",
            armed.is_some(),
        );
        ui.data_mut(|data| data.insert_temp(key, armed.is_some() && answer.is_none()));
        picked.map(PairingAction::Access).or(answer)
    });
    if escape {
        Some(PairingAction::Dismiss)
    } else {
        chosen
    }
}

/// The height of a picker's channel list before it scrolls.
const LIST_HEIGHT: f32 = ROW * 10.0;

/// Cancel at the foot of a picker.
fn cancel(ui: &mut Ui, outcome: Outcome) -> Outcome {
    ui.add_space(space::S8);
    if action(ui, "Cancel", true, false).clicked() {
        Outcome::Close
    } else {
        outcome
    }
}

fn input_picker(
    ui: &mut Ui,
    cx: &Cx<'_>,
    show: &Show,
    channel: ChannelId,
    side: SourceSide,
) -> Outcome {
    let Ok(target) = show.channel(channel) else {
        return Outcome::Close;
    };
    let side_name = match side {
        SourceSide::A => "A",
        SourceSide::B => "B",
    };
    popover_title(
        ui,
        &format!("{}, source {side_name}", target.name),
        match target.width {
            Width::Mono => "mono",
            Width::Stereo => "stereo pair",
        },
    );
    let current = show
        .patch
        .inputs
        .iter()
        .find(|input| input.channel == channel && input.side == side)
        .map(|input| input.input);
    let mut outcome = Outcome::Open;
    ui.spacing_mut().item_spacing.y = 0.0;
    if list_row(ui, "None", "not patched", current.is_none(), cx.online).clicked() {
        outcome = Outcome::Commit(vec![Edit::UnpatchInput { channel, side }]);
    }
    let count = active_backend(show, cx.mirror.capabilities()).map_or(0, |b| b.inputs);
    if count == 0 {
        note(ui, "The clock source has no inputs.", Token::Dim);
    }
    egui::ScrollArea::vertical()
        .max_height(LIST_HEIGHT)
        .show(ui, |ui| {
            let players = cx.mirror.recorder().map_or(0, |state| state.players);
            for first in pick_starts(count, players, target.width) {
                // The channel sources that already take one of these inputs.
                let users: Vec<String> = show
                    .patch
                    .inputs
                    .iter()
                    .filter(|input| (input.channel, input.side) != (channel, side))
                    .filter_map(|input| {
                        let user = show.channel(input.channel).ok()?;
                        let overlaps = covers(input.input, user.width, first)
                            || covers(first, target.width, input.input);
                        let side = match input.side {
                            SourceSide::A => "A",
                            SourceSide::B => "B",
                        };
                        overlaps.then(|| format!("{} {side}", user.name))
                    })
                    .collect();
                let label = crate::screens::patch::port_label(
                    crate::screens::patch::Port::In,
                    first,
                    channel_count(target.width),
                    crate::screens::patch::port_names(show, cx.mirror.capabilities()).0,
                );
                let picked = current == Some(first);
                if list_row(ui, &label, &users.join(", "), picked, cx.online).clicked() {
                    outcome = Outcome::Commit(vec![Edit::PatchInput(InputPatch {
                        channel,
                        side,
                        input: first,
                    })]);
                }
            }
        });
    cancel(ui, outcome)
}

/// The outputs for `source`. With `current`, the picker moves that output:
/// a row puts the source there instead, and None removes it.
fn output_picker(
    ui: &mut Ui,
    cx: &Cx<'_>,
    show: &Show,
    source: OutputSource,
    current: Option<IoChannel>,
) -> Outcome {
    let width = source_format(show, source);
    let name = source_name(show, source);
    let title = match current {
        Some(output) => format!(
            "{name} on {}",
            io_label(
                crate::screens::patch::Port::Out,
                output,
                format_channels(width)
            )
        ),
        None => format!("{name} to output"),
    };
    popover_title(
        ui,
        &title,
        match width {
            BusFormat::Mono => "mono",
            BusFormat::Stereo => "stereo pair",
            format => format.name(),
        },
    );
    let count = active_backend(show, cx.mirror.capabilities()).map_or(0, |b| b.outputs);
    if count == 0 {
        note(ui, "The clock source has no outputs.", Token::Dim);
    }
    let mut outcome = Outcome::Open;
    ui.spacing_mut().item_spacing.y = 0.0;
    if let Some(output) = current
        && list_row(ui, "None", "remove this output", false, cx.online).clicked()
    {
        outcome = Outcome::Commit(vec![Edit::UnpatchOutput(output)]);
    }
    // Widths once per frame: a direct output looks up its channel.
    let patched: Vec<(IoChannel, BusFormat, OutputSource)> = show
        .patch
        .outputs
        .iter()
        .map(|output| {
            (
                output.output,
                source_format(show, output.source),
                output.source,
            )
        })
        .collect();
    egui::ScrollArea::vertical()
        .max_height(LIST_HEIGHT)
        .show(ui, |ui| {
            let tracks = cx.mirror.recorder().map_or(0, |state| state.tracks);
            for first in pick_starts(count, tracks, width) {
                let mut feeds_here = false;
                let users: Vec<String> = patched
                    .iter()
                    .filter(|(output, other, _)| {
                        covers(*output, *other, first) || covers(first, width, *output)
                    })
                    .filter_map(|(_, _, other)| {
                        if *other == source {
                            feeds_here = true;
                            None
                        } else {
                            Some(source_name(show, *other))
                        }
                    })
                    .collect();
                let detail = if users.is_empty() {
                    String::new()
                } else {
                    format!("replaces {}", users.join(", "))
                };
                let label = crate::screens::patch::port_label(
                    crate::screens::patch::Port::Out,
                    first,
                    format_channels(width),
                    crate::screens::patch::port_names(show, cx.mirror.capabilities()).1,
                );
                if list_row(ui, &label, &detail, feeds_here, cx.online && !feeds_here).clicked() {
                    // A moved output keeps its alignment group.
                    let group = current.and_then(|old| {
                        (show.patch.outputs.iter())
                            .find(|output| output.output == old)
                            .and_then(|output| output.group)
                    });
                    let patch = Edit::PatchOutput(OutputPatch {
                        source,
                        output: first,
                        group,
                    });
                    outcome = Outcome::Commit(match current {
                        Some(old) => vec![Edit::UnpatchOutput(old), patch],
                        None => vec![patch],
                    });
                }
            }
        });
    cancel(ui, outcome)
}

/// The add-direct-output form: a tap of those the engine runs, then a
/// channel, which opens the output picker of that direct output. The view
/// keeps the picked tap for the next form.
fn direct_form(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, tap: &mut DirectTap) -> Outcome {
    popover_title(ui, "Add direct output", "never panned");
    choice_row(ui, "Tap", |ui| {
        for choice in offered_taps(cx.mirror.capabilities()) {
            if toggle(
                ui,
                tap_name(choice),
                true,
                *tap == choice,
                Token::Text,
                None,
            )
            .clicked()
            {
                *tap = choice;
                cx.view.direct_tap = Some(choice);
            }
        }
    });
    text(ui, "Channel", Role::Label, Token::Dim);
    let mut outcome = Outcome::Open;
    ui.spacing_mut().item_spacing.y = 0.0;
    egui::ScrollArea::vertical()
        .max_height(LIST_HEIGHT)
        .show(ui, |ui| {
            for channel in &show.channels {
                let source = OutputSource::Direct {
                    channel: channel.id,
                    tap: *tap,
                };
                let patched = show
                    .patch
                    .outputs
                    .iter()
                    .any(|output| output.source == source);
                let width = width_name(channel.width);
                let detail = if patched {
                    format!("{width}, patched")
                } else {
                    width.to_owned()
                };
                if list_row(ui, &channel.name, &detail, false, cx.online).clicked() {
                    outcome = Outcome::Next(Overlay::OutputPicker(source, None));
                }
            }
        });
    cancel(ui, outcome)
}

/// The add-tie-line form: an input of the clock or a player track, which
/// opens the output picker of that tie line. A row names the outputs that
/// the input already ties to.
fn tie_form(ui: &mut Ui, cx: &Cx<'_>, show: &Show) -> Outcome {
    popover_title(ui, "Add tie line", "an input straight to outputs");
    let count = active_backend(show, cx.mirror.capabilities()).map_or(0, |b| b.inputs);
    let players = cx.mirror.recorder().map_or(0, |state| state.players);
    if count == 0 && players == 0 {
        note(ui, "The clock source has no inputs.", Token::Dim);
    }
    let names = crate::screens::patch::port_names(show, cx.mirror.capabilities()).0;
    let mut outcome = Outcome::Open;
    ui.spacing_mut().item_spacing.y = 0.0;
    egui::ScrollArea::vertical()
        .max_height(LIST_HEIGHT)
        .show(ui, |ui| {
            for input in pick_starts(count, players, BusFormat::Mono) {
                let source = OutputSource::Tie(input);
                let tied: Vec<String> = (show.patch.outputs.iter())
                    .filter(|output| output.source == source)
                    .map(|output| io_label(crate::screens::patch::Port::Out, output.output, 1))
                    .collect();
                let detail = if tied.is_empty() {
                    String::new()
                } else {
                    format!("to {}", tied.join(", "))
                };
                let label = crate::screens::patch::port_label(
                    crate::screens::patch::Port::In,
                    input,
                    1,
                    names,
                );
                if list_row(ui, &label, &detail, false, cx.online).clicked() {
                    outcome = Outcome::Next(Overlay::OutputPicker(source, None));
                }
            }
        });
    cancel(ui, outcome)
}

/// The source of this client's cue bus when no strip is soloed: silence or
/// a bus.
fn cue_source_picker(ui: &mut Ui, cx: &Cx<'_>, show: &Show) -> Outcome {
    let cue = cx.view.cue;
    let detail = format!("{}, when no strip is soloed", cue.name());
    popover_title(ui, "Cue source", &detail);
    ui.spacing_mut().item_spacing.y = 0.0;
    let choices = std::iter::once((CueSource::Silent, "Silent".to_owned(), "")).chain(
        show.buses.iter().map(|bus| {
            (
                CueSource::Bus(bus.id),
                bus.name.clone(),
                bus.preset.default_name(),
            )
        }),
    );
    let mut outcome = Outcome::Open;
    for (source, label, detail) in choices {
        let current = show.cue_bus(cue).idle == source;
        if list_row(ui, &label, detail, current, cx.online).clicked() && !current {
            outcome = Outcome::Commit(vec![Edit::SetCueSource(source, cue)]);
        }
    }
    cancel(ui, outcome)
}

/// The alignment group of the output that starts at `output`: the default
/// group or one of the show's groups.
fn output_group_picker(ui: &mut Ui, cx: &Cx<'_>, show: &Show, output: IoChannel) -> Outcome {
    let label = crate::screens::patch::io_label(crate::screens::patch::Port::Out, output, 1);
    popover_title(ui, "Alignment group", &label);
    ui.spacing_mut().item_spacing.y = 0.0;
    let current = (show.patch.outputs.iter())
        .find(|patch| patch.output == output)
        .map(|patch| patch.group);
    let choices = std::iter::once((None, "Default"))
        .chain((show.patch.groups.iter()).map(|group| (Some(group.id), group.name.as_str())));
    let mut outcome = Outcome::Open;
    for (group, name) in choices {
        let here = current == Some(group);
        if list_row(ui, name, "", here, cx.online && current.is_some()).clicked() && !here {
            outcome = Outcome::Commit(vec![Edit::SetOutputGroup { output, group }]);
        }
    }
    cancel(ui, outcome)
}

/// The first AES67 input of a receive. The stream's channels take the
/// next inputs, so a row that overlaps another receive is off: the engine
/// would not run both. A stream that SAP does not announce counts as one
/// channel.
fn receive_input_picker(
    ui: &mut Ui,
    cx: &Cx<'_>,
    show: &Show,
    id: StreamId,
    session: &str,
) -> Outcome {
    let found = cx.mirror.aes67().map_or(&[][..], |report| &report.found);
    let channels_of = |session: &str| {
        found
            .iter()
            .find(|stream| stream.session == session)
            .map_or(1, |stream| stream.channels)
    };
    let channels = channels_of(session);
    let detail = match channels {
        1 => "1 channel".to_owned(),
        count => format!("{count} channels"),
    };
    popover_title(ui, &format!("{session} to inputs"), &detail);
    let current = show
        .aes67
        .receives
        .iter()
        .find(|receive| receive.id == id)
        .map(|receive| receive.input);
    let others: Vec<(u32, u32, &str)> = show
        .aes67
        .receives
        .iter()
        .filter(|receive| receive.id != id)
        .map(|receive| {
            let first = u32::from(receive.input.0);
            let end = first + u32::from(channels_of(&receive.session));
            (first, end, receive.session.as_str())
        })
        .collect();
    let mut outcome = Outcome::Open;
    ui.spacing_mut().item_spacing.y = 0.0;
    egui::ScrollArea::vertical()
        .max_height(LIST_HEIGHT)
        .show(ui, |ui| {
            for first in 0..=AES67_CHANNELS.saturating_sub(channels) {
                let end = u32::from(first) + u32::from(channels);
                let users: Vec<&str> = others
                    .iter()
                    .filter(|(other, other_end, _)| u32::from(first) < *other_end && *other < end)
                    .map(|(.., session)| *session)
                    .collect();
                let detail = if users.is_empty() {
                    String::new()
                } else {
                    format!("overlaps {}", users.join(", "))
                };
                let input = IoChannel(first);
                let picked = current == Some(input);
                let label = io_label(crate::screens::patch::Port::In, input, channels);
                let enabled = cx.online && users.is_empty() && !picked;
                if list_row(ui, &label, &detail, picked, enabled).clicked() {
                    outcome = Outcome::Commit(vec![Edit::PutReceive(Aes67Receive {
                        id,
                        session: session.to_owned(),
                        input,
                    })]);
                }
            }
        });
    cancel(ui, outcome)
}

/// The form for a new AES67 send or a change to one: L24 at the show
/// rate. The channel count stays within one packet at the packet time.
fn send_form(ui: &mut Ui, cx: &Cx<'_>, show: &Show, form: &mut SendForm) -> Outcome {
    let editing = show.aes67.sends.iter().any(|send| send.id == form.id);
    popover_title(
        ui,
        if editing { "Edit send" } else { "Add send" },
        &format!("L24, {} kHz", show.rate.hz() / 1_000),
    );
    let field = ui.available_width() - space::S12;
    text(ui, "Session name", Role::Label, Token::Dim);
    text_field(ui, &mut form.session, "The name that SAP announces", field);
    ui.add_space(space::S8);
    let support = cx
        .mirror
        .capabilities()
        .and_then(|caps| caps.aes67.as_ref());
    let times = support.map_or_else(
        || PacketTime::ALL.to_vec(),
        |support| support.packet_times.clone(),
    );
    choice_row(ui, "Packet time", |ui| {
        for time in times {
            let on = form.packet_time == time;
            if toggle(ui, packet_time_name(time), true, on, Token::Text, None).clicked() {
                form.packet_time = time;
            }
        }
    });
    let max = form
        .packet_time
        .max_channels(show.rate)
        .min(support.map_or(MAX_STREAM_CHANNELS, |support| support.max_channels))
        .max(1);
    form.channels = form.channels.clamp(1, max);
    choice_row(ui, "Channels", |ui| {
        if action(ui, "−", form.channels > 1, false).clicked() {
            form.channels -= 1;
        }
        text(ui, form.channels.to_string(), Role::Body, Token::Text);
        if action(ui, "+", form.channels < max, false).clicked() {
            form.channels += 1;
        }
        text(ui, format!("at most {max}"), Role::Body, Token::Dim);
    });
    let last = AES67_CHANNELS - u16::from(form.channels);
    form.output = form.output.min(last);
    choice_row(ui, "First output", |ui| {
        let mut first = form.output + 1;
        number(ui, "First output", &mut first, 1..=last + 1, 1.0, 56.0);
        form.output = first - 1;
        let outputs = io_label(
            crate::screens::patch::Port::Out,
            IoChannel(form.output),
            u16::from(form.channels),
        );
        text(ui, outputs, Role::Body, Token::Dim);
    });
    text(ui, "Multicast group", Role::Label, Token::Dim);
    text_field(ui, &mut form.group, "Blank: the engine picks one", field);
    ui.add_space(space::S8);
    let send = form.send();
    if let Err(error) = &send {
        note(ui, error, Token::Fault);
    }
    let label = if editing { "Apply" } else { "Add" };
    buttons(ui, label, cx.online && send.is_ok(), || {
        send.ok().map(|send| vec![Edit::PutSend(send)])
    })
}
