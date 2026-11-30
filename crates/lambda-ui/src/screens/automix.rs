//! The automixer (`spec/dsp/automix.md`, `docs/ui-design.md` §4.5): the
//! Automix popover with a group's members as columns, the mark on a member's
//! mixer column, and the Automix row of the strip settings.
//!
//! Every reading comes from the show and the engine's meters, not from the
//! click: a switch shows what the engine committed, and a new group or a
//! new member reads "Adding…" until the engine's answer comes.

use egui::{Id, Pos2, Rect, ScrollArea, Sense, Ui, Vec2};
use lambda_model::{
    AutomixGroup, AutomixGroupId, AutomixGroupParam, AutomixMemberParam, AutomixMode, ChannelId,
    Edit, MAX_AUTOMIX_GROUPS, MAX_AUTOMIX_MEMBERS, ParamRef, ParamValue, Show, StripRef,
};

use crate::app::{Cx, Overlay};
use crate::scale::{Curve, Format, Scale};
use crate::theme::widgets::Hint as _;
use crate::theme::widgets::{
    action, galley, inline_slider, list_row, note, paint_state, paint_text, popover_title,
    reduction_bar, state, tabs, text, text_field, toggle, two_step,
};
use crate::theme::{DOT, LINE, Role, Token, hit, space};

/// A scale in dB over `range`.
const fn db_scale(range: std::ops::RangeInclusive<f32>) -> Scale {
    Scale {
        min: *range.start(),
        max: *range.end(),
        curve: Curve::Linear,
        format: Format::Db,
    }
}

/// The weight scale of a member.
const WEIGHT: Scale = db_scale(lambda_dsp::automix::WEIGHT_DB);
/// The NOM threshold scale of a group.
const THRESHOLD: Scale = db_scale(lambda_dsp::automix::THRESHOLD_DB);
/// The NOM step scale of a group.
const NOM_STEP: Scale = db_scale(lambda_dsp::automix::NOM_STEP_DB);
/// The key of the group whose Remove group waits for its second click.
const REMOVE_GROUP: &str = "automix-remove";
/// The key of the member whose Remove waits for its second click.
const REMOVE_MEMBER: &str = "automix-remove-member";

/// The width of a member column: the Weight track keeps about half of it
/// beside its reading.
const COLUMN: f32 = 160.0;
/// The width of the popover: six member columns side by side. More scroll.
pub const POPOVER: f32 = 6.0 * (COLUMN + space::S8);
/// The height of a member's gain meter.
const METER: f32 = 64.0;
/// The channel list of "+ Add channel" is this tall at most.
const LIST_HEIGHT: f32 = 160.0;

/// What one member does now: the engine's reading, or the switch that
/// takes it out of the group.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Reading {
    /// It takes part: open or not, and the gain reduction in positive dB
    /// (`None` before the first meter frame).
    Shares { open: bool, db: Option<f32> },
    /// The group is off.
    Off,
    /// The member is bypassed.
    Bypassed,
    /// Its strip is muted.
    Muted,
    /// The engine keeps the group as a placeholder.
    NotRunning,
}

impl Reading {
    fn of(cx: &Cx<'_>, show: &Show, group: &AutomixGroup, channel: ChannelId) -> Self {
        let bypass = (group.members.iter()).any(|m| m.channel == channel && m.bypass);
        if !cx.mirror.capabilities().is_some_and(|caps| caps.automix) {
            Self::NotRunning
        } else if !group.on {
            Self::Off
        } else if bypass {
            Self::Bypassed
        } else if show.acting_mute(StripRef::Channel(channel)) {
            Self::Muted
        } else {
            let levels = cx.mirror.levels(StripRef::Channel(channel));
            Self::Shares {
                open: levels.is_some_and(|levels| levels.automix_open),
                db: (levels.and_then(|levels| levels.automix.as_ref()))
                    .map(|peak| peak.level(cx.now).max(0.0)),
            }
        }
    }

    /// The state in words, its dot, and the gain reduction in words.
    fn words(self) -> (&'static str, Token, String) {
        match self {
            Self::Shares { open, db } => {
                // No reduction reads 0.0 dB, never -0.0 dB.
                let reduction = db.map_or_else(String::new, |db| {
                    if db < 0.05 {
                        "0.0 dB".to_owned()
                    } else {
                        format!("-{db:.1} dB")
                    }
                });
                if open {
                    ("Open", Token::Success, reduction)
                } else {
                    ("Closed", Token::Faint, reduction)
                }
            }
            Self::Off => ("Group off", Token::Warn, "unity".to_owned()),
            Self::Bypassed => ("Bypassed", Token::Faint, "unity".to_owned()),
            Self::Muted => ("Muted", Token::Warn, "unity".to_owned()),
            Self::NotRunning => ("Not running", Token::Faint, "unity".to_owned()),
        }
    }
}

/// The Automix popover: the group tabs and "+ New group"; the group's
/// switch (one touch turns the whole group off, every member to unity);
/// the members as columns (name, Open or Closed, gain meter, weight, Chair
/// in NOM, In or Bypass, Remove); "+ Add channel"; the mode and the monitor
/// switch, in NOM the threshold and the step; Rename and Remove group.
/// `group` is the shown group: a new group stays shown while the engine
/// adds it; a group that the show does not hold and that is not on its way
/// shows the first. Returns false to close.
pub fn popover(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    group: &mut Option<AutomixGroupId>,
) -> bool {
    // The popover opens with no Remove armed: Esc, or any other way to
    // close it, ends a confirmation that waits.
    let pass = ui.ctx().cumulative_pass_nr();
    let shown_id = Id::new("automix-shown");
    ui.data_mut(|data| {
        if data
            .get_temp::<u64>(shown_id)
            .is_none_or(|last| last + 1 < pass)
        {
            data.remove::<Option<AutomixGroupId>>(Id::new(REMOVE_GROUP));
            data.remove::<Option<ChannelId>>(Id::new(REMOVE_MEMBER));
        }
        data.insert_temp(shown_id, pass);
    });
    let editable = cx.online && cx.mirror.access().is_full();
    let adding = (*group).and_then(|id| {
        cx.mirror.in_flight().find_map(|edit| match edit {
            Edit::AddAutomixGroup(new) if new.id == id && show.automix_group(id).is_err() => {
                Some(new.name.clone())
            }
            _ => None,
        })
    });
    let shown = if adding.is_some() {
        None
    } else {
        let shown = (*group)
            .and_then(|id| show.automix_group(id).ok())
            .or_else(|| show.automix.first());
        *group = shown.map(|shown| shown.id);
        shown
    };
    let detail = shown.map_or_else(String::new, |shown| {
        let open = (shown.members.iter())
            .filter(|m| {
                matches!(
                    Reading::of(cx, show, shown, m.channel),
                    Reading::Shares { open: true, .. }
                )
            })
            .count();
        format!("{open} open of {}", shown.members.len())
    });
    popover_title(ui, "Automix", &detail);
    group_tabs(ui, cx, show, group, editable);
    if let Some(name) = adding {
        state(ui, Token::Warn, &format!("Adding {name}…"), Token::Text);
        return true;
    }
    let Some(shown) = shown else {
        note(
            ui,
            "No automix group. A group keeps the level of one open microphone among its channels.",
            Token::Dim,
        );
        return true;
    };
    ui.add_space(space::S4);
    group_switch(ui, cx, shown);
    if !cx.mirror.capabilities().is_some_and(|caps| caps.automix) {
        note(
            ui,
            "This engine does not run the automixer: every member passes at unity.",
            Token::Warn,
        );
    }
    ui.add_space(space::S4);
    let id = ui.id().with(("automix", shown.id));
    // The members scroll across the popover's width, with the bar always
    // in view, so a member out of view is never a surprise.
    ScrollArea::horizontal()
        .id_salt(id.with("members"))
        .auto_shrink([false, true])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                for member in &shown.members {
                    member_column(ui, cx, show, shown, member.channel);
                }
                if shown.members.is_empty() {
                    note(ui, "No members yet.", Token::Dim);
                }
            });
        });
    add_list(ui, cx, show, shown, editable);
    ui.add_space(space::S8);
    setup(ui, cx, shown, editable);
    ui.add_space(space::S8);
    group_row(ui, cx, shown, editable);
    true
}

/// The group tabs and "+ New group".
fn group_tabs(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    group: &mut Option<AutomixGroupId>,
    editable: bool,
) {
    ui.horizontal_wrapped(|ui| {
        let names: Vec<&str> = show.automix.iter().map(|g| g.name.as_str()).collect();
        if !names.is_empty() {
            let selected = (show.automix.iter()).position(|g| Some(g.id) == *group);
            if let Some(index) = tabs(ui, &names, selected.unwrap_or(usize::MAX)) {
                *group = show.automix.get(index).map(|g| g.id);
            }
        }
        let room = show.automix.len() < MAX_AUTOMIX_GROUPS;
        if action(ui, "+ New group", editable && room, false)
            .hint(if room {
                "Add an automix group"
            } else {
                "The show has the most automix groups"
            })
            .clicked()
        {
            let id = AutomixGroupId::generate();
            cx.transact(vec![Edit::AddAutomixGroup(AutomixGroup::new(
                id,
                next_name(show),
            ))]);
            *group = Some(id);
        }
    });
}

/// The group's switch, across the popover: one touch turns the whole group
/// off (every member at unity) or on again.
fn group_switch(ui: &mut Ui, cx: &mut Cx<'_>, group: &AutomixGroup) {
    let target = ParamRef::AutomixGroup(group.id, AutomixGroupParam::On);
    let allowed = cx.online && cx.mirror.access().allows_param(&target);
    let (label, lit) = if group.on {
        ("Automix on", Token::Accent)
    } else {
        ("Automix off · all at unity", Token::Warn)
    };
    let width = ui.available_width();
    if toggle(ui, label, allowed, true, lit, Some(width))
        .hint(if group.on {
            "Turn the group off: every member passes at unity"
        } else {
            "Turn the group on again"
        })
        .clicked()
    {
        cx.set(target, ParamValue::Switch(!group.on));
    }
}

/// The mode (gain sharing or NOM), "Automix the monitor sends too", and in
/// NOM the threshold and the step. A change of mode or of the monitor
/// switch is one edit; it reads "Changing…" until the engine has it.
fn setup(ui: &mut Ui, cx: &mut Cx<'_>, group: &AutomixGroup, editable: bool) {
    let changing = cx
        .mirror
        .in_flight()
        .any(|edit| matches!(edit, Edit::SetAutomixSetup { group: id, .. } if *id == group.id));
    let enabled = editable && !changing;
    let send = |cx: &mut Cx<'_>, mode, monitors| {
        cx.transact(vec![Edit::SetAutomixSetup {
            group: group.id,
            mode,
            monitors,
        }]);
    };
    ui.horizontal_wrapped(|ui| {
        let selected = match group.mode {
            AutomixMode::GainSharing => 0,
            AutomixMode::Nom => 1,
        };
        let pick = ui
            .add_enabled_ui(enabled, |ui| tabs(ui, &["Gain sharing", "NOM"], selected))
            .inner;
        let mode = match pick {
            Some(0) => Some(AutomixMode::GainSharing),
            Some(1) => Some(AutomixMode::Nom),
            _ => None,
        };
        if let Some(mode) = mode.filter(|mode| *mode != group.mode) {
            send(cx, mode, group.monitors);
        }
        if changing {
            state(ui, Token::Warn, "Changing…", Token::Text);
        }
    });
    let width = ui.available_width();
    if toggle(
        ui,
        "Automix the monitor sends too",
        enabled,
        group.monitors,
        Token::Accent,
        Some(width),
    )
    .hint(if group.monitors {
        "Pre-fader sends and PFL have the automix gain"
    } else {
        "Pre-fader sends and PFL take the signal before the automix, so monitors do not pump"
    })
    .clicked()
    {
        send(cx, group.mode, !group.monitors);
    }
    if group.mode == AutomixMode::Nom {
        for (param, name, value, scale) in [
            (
                AutomixGroupParam::Threshold,
                "Threshold",
                group.threshold_db,
                THRESHOLD,
            ),
            (
                AutomixGroupParam::NomStep,
                "NOM step",
                group.nom_step_db,
                NOM_STEP,
            ),
        ] {
            let target = ParamRef::AutomixGroup(group.id, param);
            text(ui, name, Role::Label, Token::Dim);
            let reset = match param {
                AutomixGroupParam::Threshold => lambda_dsp::automix::DEFAULT_THRESHOLD_DB,
                _ => lambda_dsp::automix::DEFAULT_NOM_STEP_DB,
            };
            let id = ui.id().with(("automix-setup", group.id, name));
            if let Some(db) = inline_slider(
                ui,
                id,
                name,
                value,
                scale,
                reset,
                cx.online && cx.mirror.access().allows_param(&target),
            ) {
                cx.set(target, ParamValue::Number(db));
            }
        }
    }
}

/// Rename and Remove group, at the foot of the popover.
fn group_row(ui: &mut Ui, cx: &mut Cx<'_>, group: &AutomixGroup, editable: bool) {
    let draft_id = Id::new(("automix-rename", group.id));
    let armed_id = Id::new(REMOVE_GROUP);
    ui.horizontal_wrapped(|ui| {
        let mut draft: Option<String> = ui.data(|data| data.get_temp(draft_id));
        if let Some(name) = &mut draft {
            let response = text_field(ui, name, "Group name", 120.0);
            let enter =
                response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if action(ui, "Done", editable, false).clicked() || enter {
                let name = name.trim().to_owned();
                if !name.is_empty() && name != group.name {
                    cx.transact(vec![Edit::RenameAutomixGroup {
                        group: group.id,
                        name,
                    }]);
                }
                draft = None;
            }
        } else if action(ui, "Rename", editable, false).clicked() {
            draft = Some(group.name.clone());
        }
        ui.data_mut(|data| match draft {
            Some(draft) => {
                data.insert_temp(draft_id, draft);
            }
            None => data.remove::<String>(draft_id),
        });
        let mut armed: Option<AutomixGroupId> = ui.data(|data| data.get_temp(armed_id)).flatten();
        if two_step(
            ui,
            &mut armed,
            group.id,
            "Remove group",
            "Confirm remove",
            editable,
        ) {
            cx.transact(vec![Edit::RemoveAutomixGroup(group.id)]);
        }
        ui.data_mut(|data| data.insert_temp(armed_id, armed));
    });
}

/// One member's column: the name, Open or Closed (or why it passes at
/// unity) beside a dot, the gain reduction in words and as a bar, the
/// weight, Chair in NOM, In or Bypass, and Remove.
fn member_column(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    group: &AutomixGroup,
    channel: ChannelId,
) {
    let Some(member) = group.members.iter().find(|m| m.channel == channel) else {
        return;
    };
    let editable = cx.online && cx.mirror.access().is_full();
    let allowed = |param| {
        cx.online && (cx.mirror.access()).allows_param(&ParamRef::AutomixMember(channel, param))
    };
    let (weight_ok, bypass_ok, chair_ok) = (
        allowed(AutomixMemberParam::Weight),
        allowed(AutomixMemberParam::Bypass),
        allowed(AutomixMemberParam::Chair),
    );
    let name = (show.channel(channel)).map_or("Channel", |ch| ch.name.as_str());
    let reading = Reading::of(cx, show, group, channel);
    let id = ui.id().with(("automix-member", channel));
    ui.allocate_ui_with_layout(
        Vec2::new(COLUMN, ui.available_height()),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_width(COLUMN);
            text(ui, name, Role::Strong, Token::Text);
            let (words, dot, reduction) = reading.words();
            let (line, _) = ui.allocate_exact_size(Vec2::new(COLUMN, LINE), Sense::hover());
            paint_state(
                ui,
                line.left(),
                line.center().y,
                dot,
                words,
                Token::Text,
                COLUMN,
            );
            gain_meter(ui, reading, &reduction);
            text(ui, "Weight", Role::Label, Token::Dim);
            if let Some(db) = inline_slider(
                ui,
                id.with("weight"),
                "Weight",
                member.weight_db,
                WEIGHT,
                0.0,
                weight_ok,
            ) {
                cx.set(
                    ParamRef::AutomixMember(channel, AutomixMemberParam::Weight),
                    ParamValue::Number(db),
                );
            }
            if group.mode == AutomixMode::Nom
                && toggle(
                    ui,
                    "Chair",
                    chair_ok,
                    member.chair,
                    Token::Info,
                    Some(COLUMN),
                )
                .hint("While the chair is open, the other members close")
                .clicked()
            {
                cx.set(
                    ParamRef::AutomixMember(channel, AutomixMemberParam::Chair),
                    ParamValue::Switch(!member.chair),
                );
            }
            let label = if member.bypass { "Bypass" } else { "In" };
            if toggle(
                ui,
                label,
                bypass_ok,
                !member.bypass,
                Token::Accent,
                Some(COLUMN),
            )
            .hint("In: the member is automixed. Bypass: it passes at unity")
            .clicked()
            {
                cx.set(
                    ParamRef::AutomixMember(channel, AutomixMemberParam::Bypass),
                    ParamValue::Switch(!member.bypass),
                );
            }
            // Remove sits apart from In and Bypass and takes two steps.
            ui.add_space(space::S16);
            let armed_id = Id::new(REMOVE_MEMBER);
            let mut armed: Option<ChannelId> = ui.data(|data| data.get_temp(armed_id)).flatten();
            if two_step(ui, &mut armed, channel, "Remove", "Confirm", editable) {
                cx.transact(vec![member_edit(group.id, channel, false)]);
            }
            ui.data_mut(|data| data.insert_temp(armed_id, armed));
        },
    );
}

/// A member's gain reduction from the engine: a bar that fills down, its
/// 0, 12 and 24 dB marks, and `reduction` in words at the right.
fn gain_meter(ui: &mut Ui, reading: Reading, reduction: &str) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(COLUMN, METER), Sense::hover());
    let bar = Rect::from_min_size(rect.min, Vec2::new(space::S10, METER));
    let db = match reading {
        Reading::Shares { db: Some(db), .. } => db,
        _ => 0.0,
    };
    reduction_bar(ui, bar, db);
    // The scale beside the bar, signed: 0 at the top, -24 dB at the bottom.
    for (at, label) in [(0.0, "0"), (12.0, "-12"), (24.0, "-24")] {
        let y = bar.top() + bar.height() * at / 24.0;
        paint_text(
            ui,
            Pos2::new(
                bar.right() + space::S4,
                y.clamp(bar.top() + 5.0, bar.bottom() - 5.0),
            ),
            egui::Align2::LEFT_CENTER,
            label,
            Role::MonoSmall,
            Token::Dim,
            COLUMN,
        );
    }
    paint_text(
        ui,
        Pos2::new(rect.right(), rect.center().y),
        egui::Align2::RIGHT_CENTER,
        reduction,
        Role::Mono,
        Token::Text,
        COLUMN - space::S24,
    );
}

/// "+ Add channel" and, while open, the channels that are not in `group`:
/// a click adds one (a member of another group moves). A channel whose add
/// waits for the engine reads "Adding…" and takes no second click.
fn add_list(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, group: &AutomixGroup, editable: bool) {
    let open_id = Id::new(("automix-add", group.id));
    let mut open = (ui.data(|data| data.get_temp::<bool>(open_id))).unwrap_or(false);
    let room = group.members.len() < MAX_AUTOMIX_MEMBERS;
    if action(ui, "+ Add channel", editable && room, open).clicked() {
        open = !open;
    }
    if open && editable && room {
        let adding: Vec<ChannelId> = (cx.mirror.in_flight())
            .filter_map(|edit| match edit {
                Edit::SetAutomixMember {
                    group: id,
                    channel,
                    member: true,
                } if *id == group.id => Some(*channel),
                _ => None,
            })
            .collect();
        ScrollArea::vertical()
            .id_salt(open_id)
            .max_height(LIST_HEIGHT)
            .show(ui, |ui| {
                let free = (show.channels.iter())
                    .filter(|ch| !group.members.iter().any(|m| m.channel == ch.id));
                for channel in free {
                    let waiting = adding.contains(&channel.id);
                    let detail = if waiting {
                        "Adding…".to_owned()
                    } else {
                        (show.automix_of(channel.id))
                            .map_or_else(String::new, |(other, _)| format!("in {}", other.name))
                    };
                    if list_row(ui, &channel.name, &detail, false, !waiting).clicked() {
                        cx.transact(vec![member_edit(group.id, channel.id, true)]);
                    }
                }
            });
    }
    ui.data_mut(|data| data.insert_temp(open_id, open));
}

/// The Automix row of a channel's strip settings: one switch per group (lit
/// while the channel is a member; a click adds or removes it, one edit),
/// and "Automix…", which opens the popover at the channel's group.
/// Returns the overlay to open.
pub fn strip_row(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, channel: ChannelId) -> Option<Overlay> {
    let editable = cx.online && cx.mirror.access().is_full();
    let current = show.automix_of(channel).map(|(group, _)| group.id);
    let mut open = None;
    text(ui, "Automix", Role::Label, Token::Dim);
    ui.horizontal_wrapped(|ui| {
        for group in &show.automix {
            let member = current == Some(group.id);
            if toggle(ui, &group.name, editable, member, Token::Accent, None)
                .hint(if member {
                    "Take this channel out of the group"
                } else {
                    "Add this channel to the group"
                })
                .clicked()
            {
                cx.transact(vec![member_edit(group.id, channel, !member)]);
            }
        }
        if action(ui, "Automix…", true, false).clicked() {
            open = Some(Overlay::Automix(current));
        }
    });
    open
}

/// The shape of a member's state on its mixer mark, so that it reads
/// without colour: a filled dot while open, a ring while closed, a bar
/// while it passes at unity.
fn paint_shape(ui: &Ui, center: Pos2, reading: Reading, token: Token) {
    let painter = ui.painter();
    let radius = DOT / 2.0;
    match reading {
        Reading::Shares { open: true, .. } => {
            painter.circle_filled(center, radius, token.color());
        }
        Reading::Shares { open: false, .. } => {
            painter.circle_stroke(center, radius - 0.5, egui::Stroke::new(1.5, token.color()));
        }
        _ => {
            let bar = Rect::from_center_size(center, Vec2::new(DOT, 2.0));
            painter.rect_filled(bar, 0.0, token.color());
        }
    }
}

/// The mark on a member's mixer column, on the line through `y` from
/// `left`, at most `width` wide, never cut: where it fits, the shape and
/// `Auto · Open`, `Auto · -15.0 dB` (a member that is not open, with its
/// reduction) or `Auto ·` and why it passes at unity; in a narrower column
/// the shape and `AM`; in the narrowest the shape alone. The shape is a
/// filled dot (open), a ring (closed) or a bar (unity); the hover gives the
/// words. A click opens the Automix popover at its group. Returns false for
/// a channel that is no member: then it draws nothing.
pub fn mark(
    ui: &Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    strip: StripRef,
    left: f32,
    y: f32,
    width: f32,
) -> bool {
    let StripRef::Channel(channel) = strip else {
        return false;
    };
    let Some((group, _)) = show.automix_of(channel) else {
        return false;
    };
    let reading = Reading::of(cx, show, group, channel);
    let (words, dot, reduction) = reading.words();
    let long = match reading {
        Reading::Shares { open: false, .. } if !reduction.is_empty() => {
            format!("Auto · {reduction}")
        }
        _ => format!("Auto · {words}"),
    };
    let fits = |text: &str| {
        DOT + space::S6
            + galley(ui, text, Role::Body, Token::Text, f32::INFINITY)
                .size()
                .x
            <= width
    };
    let text = [long.as_str(), "AM"].into_iter().find(|text| fits(text));
    paint_shape(ui, Pos2::new(left + DOT / 2.0, y), reading, dot);
    let mut rect = Rect::from_center_size(Pos2::new(left + DOT / 2.0, y), Vec2::splat(DOT));
    if let Some(text) = text {
        let painted = paint_text(
            ui,
            Pos2::new(left + DOT + space::S6, y),
            egui::Align2::LEFT_CENTER,
            text,
            Role::Body,
            Token::Text,
            f32::INFINITY,
        );
        rect = rect.union(painted);
    }
    let hit = hit(rect);
    let response = ui
        .interact(hit, ui.id().with(("automix-mark", channel)), Sense::click())
        .hint(format!("{long} in automix group {}: open it", group.name));
    if response.clicked() {
        cx.view.overlay = Some((Overlay::Automix(Some(group.id)), rect.left_bottom()));
    }
    true
}

/// The edit that adds `channel` to `group` or removes it.
const fn member_edit(group: AutomixGroupId, channel: ChannelId, member: bool) -> Edit {
    Edit::SetAutomixMember {
        group,
        channel,
        member,
    }
}

/// The next free group name: `Automix 1`, `Automix 2` and on.
fn next_name(show: &Show) -> String {
    // Of MAX_AUTOMIX_GROUPS + 1 names, one is free.
    (1..=MAX_AUTOMIX_GROUPS + 1)
        .map(|n| format!("Automix {n}"))
        .find(|name| !show.automix.iter().any(|group| &group.name == name))
        .unwrap_or_default()
}
