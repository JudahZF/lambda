//! A channel's renderer object on the strip page (plan E2), under its
//! sends: its direct outputs (the audio that the renderer gets), the
//! renderer and the object number, then the position pad of the surround
//! sends ([`surround::position_pad`]) and the distance.
//!
//! Lambda renders no objects: the host sends the position to the
//! renderer by OSC. Each change is one edit or one parameter set.

use std::num::NonZeroU16;

use egui::{Id, Ui};
use lambda_model::{
    BusFormat, Channel, ChannelObject, ChannelParam, Edit, OutputSource, ParamRef, ParamValue,
    RendererId, Show,
};

use crate::app::Cx;
use crate::scale::Scale;
use crate::screens::patch::{io_label, tap_name};
use crate::screens::surround;
use crate::theme::space;
use crate::theme::widgets::{inline_slider, note, number, text, toggle};
use crate::theme::{Role, Token};

/// The first object number of `renderer` that no channel names.
fn free_number(show: &Show, renderer: RendererId) -> Option<NonZeroU16> {
    let taken = |number: NonZeroU16| {
        (show.channels.iter())
            .filter_map(|ch| ch.object)
            .any(|object| object.renderer == renderer && object.number == number)
    };
    (1..=u16::MAX)
        .filter_map(NonZeroU16::new)
        .find(|number| !taken(*number))
}

/// The other channel that names object `number` of `renderer`, if any.
fn holder<'a>(
    show: &'a Show,
    channel: &Channel,
    renderer: RendererId,
    number: NonZeroU16,
) -> Option<&'a Channel> {
    show.channels.iter().find(|ch| {
        ch.id != channel.id
            && ch
                .object
                .is_some_and(|object| object.renderer == renderer && object.number == number)
    })
}

/// The direct outputs of `channel`: the audio that a renderer gets.
fn direct_outputs(ui: &mut Ui, show: &Show, channel: &Channel) {
    let directs: Vec<String> = (show.patch.outputs.iter())
        .filter_map(|patch| match patch.source {
            OutputSource::Direct { channel: id, tap } if id == channel.id => Some(format!(
                "Direct out, {}: {}",
                tap_name(tap).to_lowercase(),
                io_label(
                    crate::screens::patch::Port::Out,
                    patch.output,
                    lambda_model::channel_count(channel.width)
                )
            )),
            _ => None,
        })
        .collect();
    if directs.is_empty() {
        note(
            ui,
            "No direct output: patch one on the Patch screen to feed the renderer.",
            Token::Dim,
        );
    }
    for direct in &directs {
        text(ui, direct, Role::Body, Token::Text);
    }
}

/// Draws the object part of `channel`.
pub fn controls(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, channel: &Channel) {
    ui.add_space(space::S8);
    text(ui, "Object", Role::Label, Token::Dim);
    direct_outputs(ui, show, channel);
    if show.renderers.is_empty() {
        note(
            ui,
            "No object renderer: add one in Setup, Control, OSC.",
            Token::Dim,
        );
        return;
    }
    let id = Id::new(("object", channel.id));
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = space::S4;
        if toggle(
            ui,
            "None",
            cx.online,
            channel.object.is_none(),
            Token::Text,
            None,
        )
        .clicked()
            && channel.object.is_some()
        {
            cx.transact(vec![Edit::SetChannelObject {
                channel: channel.id,
                object: None,
            }]);
        }
        for renderer in &show.renderers {
            let on = channel.object.is_some_and(|o| o.renderer == renderer.id);
            if toggle(ui, &renderer.name, cx.online, on, Token::Text, None).clicked()
                && !on
                && let Some(number) = free_number(show, renderer.id)
            {
                let distance = channel.object.map_or(1.0, |o| o.distance);
                cx.transact(vec![Edit::SetChannelObject {
                    channel: channel.id,
                    object: Some(ChannelObject {
                        distance,
                        ..ChannelObject::new(renderer.id, number)
                    }),
                }]);
            }
        }
    });
    let Some(object) = channel.object else {
        return;
    };
    let mut wanted = object.number.get();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        text(ui, "Object number", Role::Body, Token::Dim);
        number(ui, "Object number", &mut wanted, 1..=u16::MAX, 1.0, 64.0);
    });
    if let Some(number) = NonZeroU16::new(wanted).filter(|n| *n != object.number) {
        match holder(show, channel, object.renderer, number) {
            Some(other) => note(
                ui,
                &format!("Object {number} is {}.", other.name),
                Token::Warn,
            ),
            None => cx.transact(vec![Edit::SetChannelObject {
                channel: channel.id,
                object: Some(ChannelObject { number, ..object }),
            }]),
        }
    }
    // The pad draws the loudspeakers of the first surround bus that the
    // channel feeds, as a guide; else the stereo pair.
    let format = (channel.sends.iter())
        .filter_map(|send| show.bus(send.bus).ok())
        .map(|bus| bus.format)
        .find(|format| format.is_surround())
        .unwrap_or(BusFormat::Stereo);
    let target = |param| ParamRef::Channel(channel.id, param);
    if let Some((azimuth, elevation)) =
        surround::position_pad(ui, cx, id.with("pad"), format, channel.position)
    {
        cx.set(target(ChannelParam::Azimuth), ParamValue::Number(azimuth));
        cx.set(
            target(ChannelParam::Elevation),
            ParamValue::Number(elevation),
        );
    }
    text(ui, "Distance", Role::Label, Token::Dim);
    if let Some(value) = inline_slider(
        ui,
        id.with("distance"),
        "Distance",
        object.distance,
        Scale::DISTANCE,
        1.0,
        cx.online,
    ) {
        cx.set(target(ChannelParam::Distance), ParamValue::Number(value));
    }
}
