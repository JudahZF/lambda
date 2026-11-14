//! The controls of a send to an LCR or surround bus (`spec/dsp/base.md`,
//! "Bus formats"): the centre share beside the pan for LCR; the position
//! pad, divergence, spread and LFE level for the surround formats. With
//! follow pan on a post-fader send from a channel, the position is the
//! channel's; otherwise it is the send's own.

use egui::{Align2, Id, Pos2, Sense, Ui, Vec2};
use lambda_model::{
    BusFormat, BusSend, ChannelParam, ParamRef, ParamValue, Position, SendParam, Show, StripRef,
    Tap, Width,
};

use crate::app::Cx;
use crate::scale::Scale;
use crate::theme::widgets::{inline_slider, note, paint_text, text};
use crate::theme::{Role, Token, space};

/// The side of the position pad, in points, at most.
const PAD: f32 = 128.0;

/// Where a send's position comes from, and how to set one of its values.
struct Source {
    position: Position,
    /// The channel whose position the send follows, or `None` for the
    /// send's own.
    channel: Option<lambda_model::ChannelId>,
    from: StripRef,
    to: lambda_model::BusId,
}

impl Source {
    /// The parameter of one position value.
    fn target(&self, param: ChannelParam) -> ParamRef {
        match self.channel {
            Some(id) => ParamRef::Channel(id, param),
            None => ParamRef::Send {
                from: self.from,
                to: self.to,
                param: match param {
                    ChannelParam::Elevation => SendParam::Elevation,
                    ChannelParam::Divergence => SendParam::Divergence,
                    ChannelParam::CentreShare => SendParam::CentreShare,
                    ChannelParam::Spread => SendParam::Spread,
                    _ => SendParam::Azimuth,
                },
            },
        }
    }
}

/// Draws the surround controls of the send `send` from `from`: nothing for
/// a send to a mono or stereo bus. For LCR the pan stays the control; this
/// adds the centre share.
pub fn send_controls(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, from: StripRef, send: &BusSend) {
    let Ok(bus) = show.bus(send.bus) else { return };
    let format = bus.format;
    if !format.is_surround() {
        return;
    }
    let follows = send.tap == Tap::PostFader && bus.follow_pan;
    let channel = match from {
        StripRef::Channel(id) if follows => show.channel(id).ok(),
        StripRef::Channel(_) | StripRef::Bus(_) => None,
    };
    let source = Source {
        position: channel.map_or(send.position, |ch| ch.position),
        channel: channel.map(|ch| ch.id),
        from,
        to: send.bus,
    };
    let stereo = show
        .strip(from)
        .is_ok_and(|strip| strip.width() == Width::Stereo);
    let id = Id::new(("surround-send", from, send.bus));
    if channel.is_some() {
        note(ui, "Follows the channel's pan and position", Token::Dim);
    }
    let set =
        |cx: &mut Cx<'_>, param, value| cx.set(source.target(param), ParamValue::Number(value));
    let share = Scale::SHARE;
    if format == BusFormat::Lcr {
        text(ui, "Centre share", Role::Label, Token::Dim);
        if let Some(value) = inline_slider(
            ui,
            id.with("centre"),
            "Centre share",
            source.position.centre,
            share,
            100.0,
            cx.online,
        ) {
            set(cx, ChannelParam::CentreShare, value);
        }
        return;
    }
    text(ui, "Position", Role::Label, Token::Dim);
    if let Some((azimuth, elevation)) =
        position_pad(ui, cx, id.with("pad"), format, source.position)
    {
        set(cx, ChannelParam::Azimuth, azimuth);
        set(cx, ChannelParam::Elevation, elevation);
    }
    for (label, param, value, scale, reset) in [
        (
            "Divergence",
            ChannelParam::Divergence,
            source.position.divergence,
            share,
            0.0,
        ),
        (
            "Centre share",
            ChannelParam::CentreShare,
            source.position.centre,
            share,
            100.0,
        ),
    ] {
        text(ui, label, Role::Label, Token::Dim);
        if let Some(value) =
            inline_slider(ui, id.with(label), label, value, scale, reset, cx.online)
        {
            set(cx, param, value);
        }
    }
    if stereo {
        text(ui, "Spread", Role::Label, Token::Dim);
        if let Some(value) = inline_slider(
            ui,
            id.with("spread"),
            "Spread",
            source.position.spread,
            Scale::SPREAD,
            30.0,
            cx.online,
        ) {
            set(cx, ChannelParam::Spread, value);
        }
    }
    if format.lfe().is_some() {
        lfe_level(ui, cx, from, send, id);
    }
}

/// The LFE level of `send` from `from`: off by default.
fn lfe_level(ui: &mut Ui, cx: &mut Cx<'_>, from: StripRef, send: &BusSend, id: Id) {
    text(ui, "LFE", Role::Label, Token::Dim);
    if let Some(value) = inline_slider(
        ui,
        id.with("lfe"),
        "LFE level",
        send.lfe_db,
        Scale::FADER,
        f32::NEG_INFINITY,
        cx.online,
    ) {
        let target = ParamRef::Send {
            from,
            to: send.bus,
            param: SendParam::Lfe,
        };
        cx.set(target, ParamValue::Number(value));
    }
}

/// The position pad: the loudspeakers of `format` on a circle seen from
/// above (the front at the top), the azimuth as the angle and the elevation
/// as the distance in (the edge is the ear layer, the centre straight up),
/// and the source as a dot. A click or a drag moves the source: returns its
/// new azimuth and elevation.
pub fn position_pad(
    ui: &mut Ui,
    cx: &Cx<'_>,
    id: Id,
    format: BusFormat,
    position: Position,
) -> Option<(f32, f32)> {
    let side = ui.available_width().min(PAD);
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
    let response = ui.interact(
        rect,
        id,
        if cx.online {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        },
    );
    let centre = rect.center();
    let radius = side / 2.0 - space::S8;
    let painter = ui.painter();
    painter.circle_stroke(centre, radius, Token::Hairline.hairline());
    painter.circle_stroke(centre, radius / 2.0, Token::Hairline.hairline());
    let at = |azimuth: f32, elevation: f32| {
        let distance = radius * (1.0 - elevation.clamp(0.0, 90.0) / 90.0);
        let angle = azimuth.to_radians();
        Pos2::new(
            centre.x + distance * angle.sin(),
            centre.y - distance * angle.cos(),
        )
    };
    for speaker in format
        .speakers()
        .iter()
        .filter(|speaker| speaker.label != "LFE")
    {
        #[allow(clippy::cast_possible_truncation, reason = "degrees fit f32")]
        let (azimuth, elevation) = (
            speaker.azimuth as f32,
            if speaker.height { 30.0 } else { 0.0 },
        );
        let point = at(azimuth, elevation);
        painter.circle_filled(point, 2.5, Token::Dim.color());
        paint_text(
            ui,
            point + Vec2::new(0.0, -7.0),
            Align2::CENTER_BOTTOM,
            speaker.label,
            Role::Label,
            Token::Faint,
            32.0,
        );
    }
    let source = at(position.azimuth, position.elevation);
    let token = if cx.online {
        Token::Accent
    } else {
        Token::Faint
    };
    painter.circle_filled(source, 5.0, token.color());
    paint_text(
        ui,
        Pos2::new(rect.left(), rect.bottom()),
        Align2::LEFT_BOTTOM,
        format!("{:.0}°, up {:.0}°", position.azimuth, position.elevation),
        Role::Label,
        Token::Dim,
        side,
    );
    let pressed = response.interact_pointer_pos()?;
    if !(response.clicked() || response.dragged()) {
        return None;
    }
    let offset = pressed - centre;
    let azimuth = offset.x.atan2(-offset.y).to_degrees().clamp(-180.0, 180.0);
    let elevation = (90.0 * (1.0 - offset.length() / radius)).clamp(0.0, 90.0);
    Some((azimuth.round(), elevation.round()))
}

/// The channel labels of a bus in `format` under `name`: `Main L`,
/// `Main C`, `Main LFE`; a mono bus is its name alone.
pub fn channel_names(name: &str, format: BusFormat) -> Vec<String> {
    match format {
        BusFormat::Mono => vec![name.to_owned()],
        _ => (format.speakers().iter())
            .map(|speaker| format!("{name} {}", speaker.label))
            .collect(),
    }
}
