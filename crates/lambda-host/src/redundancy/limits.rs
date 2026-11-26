//! What the pair cannot protect: audio of the engine in control that the
//! other engine does not have, so a takeover changes it. Each limit is a
//! warning beside readiness (`ProtectionLimit`), never a not-ready reason:
//! a follower that is not ready withholds its flows, and a takeover on a
//! fault must still happen.

use lambda_model::{IoChannel, OutputSource, Show, VIRTUAL_BASE, channel_count};
use lambda_protocol::{ProtectionLimit, RecorderState};

/// The limits of this engine's audio, from its `show` and its last
/// `recorder` state: the player's file, while the show reads player
/// tracks (each player is local to its host), and a running recording.
pub fn protection_limits(show: &Show, recorder: Option<&RecorderState>) -> Vec<ProtectionLimit> {
    let mut limits = Vec::new();
    let Some(recorder) = recorder else {
        return limits;
    };
    if recorder.player.is_some() {
        let mut uses = player_uses(show);
        if let Some((first, width, feeds)) = uses.next() {
            limits.push(ProtectionLimit::Playback {
                first: first + 1,
                last: first + width,
                feeds,
                others: u16::try_from(uses.count()).unwrap_or(u16::MAX),
            });
        }
    }
    if let Some(recording) = &recorder.recording {
        limits.push(ProtectionLimit::Recording(recording.file.clone()));
    }
    limits
}

/// Each use of player tracks in `show` that plays now: its first track
/// from 0, its width, and what it feeds, by name. A channel counts on its
/// active source only (a source B patch of a channel on source A plays
/// nothing; virtual soundcheck switches channels to B), a cue bus's
/// external input while it is on, talkback while it has a bus to open
/// into, and every tie line.
fn player_uses(show: &Show) -> impl Iterator<Item = (u16, u16, String)> {
    let track = |input: IoChannel| input.0.checked_sub(VIRTUAL_BASE);
    let channels = (show.patch.inputs.iter()).filter_map(move |patch| {
        let channel = show.channel(patch.channel).ok()?;
        (patch.side == channel.source).then_some(())?;
        Some((
            track(patch.input)?,
            channel_count(channel.width),
            channel.name.clone(),
        ))
    });
    let ties = (show.patch.outputs.iter()).filter_map(move |patch| match patch.source {
        OutputSource::Tie(input) => Some((
            track(input)?,
            1,
            format!("the tie line to {}", output_name(patch.output)),
        )),
        _ => None,
    });
    let externals = (lambda_model::CueId::ALL.into_iter()).filter_map(move |cue| {
        let bus = show.cue_bus(cue);
        let input = bus.external.filter(|_| bus.external_on)?;
        Some((track(input)?, 2, format!("{} external input", cue.name())))
    });
    let talkback = (show.talkback.input)
        .filter(|_| !show.talkback.buses.is_empty())
        .and_then(|input| Some((track(input)?, 1, "talkback".to_owned())));
    channels.chain(ties).chain(externals).chain(talkback)
}

/// An output channel as the Patch screen names it: "Out N" on the clock's
/// device, "Rec N" for a recorder track, each from 1.
fn output_name(output: IoChannel) -> String {
    match output.0.checked_sub(VIRTUAL_BASE) {
        Some(track) => format!("Rec {}", track + 1),
        None => format!("Out {}", output.0 + 1),
    }
}
