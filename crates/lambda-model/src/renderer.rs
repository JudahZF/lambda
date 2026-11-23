//! Object renderers: outside devices that place sources in a room.
//!
//! Lambda renders no objects. A channel sends its audio on a direct
//! output, and its position goes by OSC to a renderer that the show names
//! ([`Renderer`]). A channel names at most one object of one renderer
//! ([`ChannelObject`]); two channels cannot name the same object of one
//! renderer. While a channel names an object it has the position
//! parameters (as it does while it sends to a surround bus) and the
//! distance ([`crate::ChannelParam::Distance`]).
//!
//! The show keeps its renderers and objects on an engine whose host does
//! not send positions. A renderer that cannot be reached is not an error
//! of the show.

use std::collections::HashSet;
use std::net::IpAddr;
use std::num::NonZeroU16;

use minicbor::{Decode, Encode};

use crate::error::ModelError;
use crate::id::{ChannelId, ObjectRef, RendererId};
use crate::param::{ChannelParam, POSITION_PARAMS, ParamRef};
use crate::show::Show;
use crate::softkey::SoftKeyAction;
use crate::strip::Channel;

/// The most renderers in a show. Each has a UDP socket on the host.
pub const MAX_RENDERERS: usize = 16;

/// The ADM-OSC port that a renderer listens on by default.
pub const ADM_OSC_PORT: u16 = 4001;

/// How the host talks to a renderer. CDDL `renderer-protocol`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum RendererProtocol {
    /// ADM-OSC v1.0 over UDP: `/adm/obj/<n>/aed` and `/adm/obj/<n>/name`.
    #[default]
    #[n(0)]
    AdmOsc,
}

/// An object renderer. CDDL `renderer`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Renderer {
    /// Key 0: the ID.
    #[n(0)]
    pub id: RendererId,
    /// Key 1: the operator name.
    #[n(1)]
    pub name: String,
    /// Key 2: the protocol.
    #[n(2)]
    pub protocol: RendererProtocol,
    /// Key 3: the IP address that the host sends to. An address, not a
    /// host name: the host does no name lookup.
    #[n(3)]
    pub address: IpAddr,
    /// Key 4: the UDP port.
    #[n(4)]
    pub port: NonZeroU16,
}

/// The object that a channel is on a renderer. CDDL `channel-object`.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct ChannelObject {
    /// Key 0: the renderer.
    #[n(0)]
    pub renderer: RendererId,
    /// Key 1: the object number on the renderer, from 1.
    #[n(1)]
    pub number: NonZeroU16,
    /// Key 2: the distance, normalised, 0 to 1 (see
    /// [`crate::range::DISTANCE`]). Absent while 1.
    #[cbor(n(2), with = "full_distance", has_nil)]
    pub distance: f32,
}

impl ChannelObject {
    /// Object `number` of `renderer` at the default distance, 1.
    pub const fn new(renderer: RendererId, number: NonZeroU16) -> Self {
        Self {
            renderer,
            number,
            distance: 1.0,
        }
    }
}

/// Codec for a distance whose default is 1. Use it with `has_nil`: the key
/// is left out while 1, and a missing key decodes as 1.
#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "the derive passes the field by reference"
)]
mod full_distance {
    use minicbor::decode::{Decoder, Error as DecodeError};
    use minicbor::encode::{Encoder, Error as EncodeError, Write};

    use crate::cbor::float;

    pub fn encode<Ctx, W: Write>(
        value: &f32,
        e: &mut Encoder<W>,
        ctx: &mut Ctx,
    ) -> Result<(), EncodeError<W::Error>> {
        float::encode(value, e, ctx)
    }

    pub fn decode<Ctx>(d: &mut Decoder<'_>, ctx: &mut Ctx) -> Result<f32, DecodeError> {
        float::decode(d, ctx)
    }

    #[allow(clippy::unnecessary_wraps, reason = "the derive needs this signature")]
    pub const fn nil() -> Option<f32> {
        Some(1.0)
    }

    pub fn is_nil(value: &f32) -> bool {
        value.to_bits() == 1.0_f32.to_bits()
    }
}

impl Show {
    /// The renderer with `id`.
    ///
    /// # Errors
    ///
    /// [`ModelError::NotFound`].
    pub fn renderer(&self, id: RendererId) -> Result<&Renderer, ModelError> {
        self.renderers
            .iter()
            .find(|renderer| renderer.id == id)
            .ok_or(ModelError::NotFound(ObjectRef::Renderer(id)))
    }

    /// True if channel `ch` has the position parameters: it sends to a
    /// surround bus, or it names a renderer object.
    pub fn has_position(&self, ch: &Channel) -> bool {
        ch.object.is_some() || self.sends_to_surround(&ch.sends)
    }

    /// Replaces the renderer with the ID of `renderer`.
    pub(crate) fn set_renderer(&mut self, renderer: &Renderer) -> Result<(), ModelError> {
        let slot = (self.renderers.iter_mut())
            .find(|old| old.id == renderer.id)
            .ok_or(ModelError::NotFound(ObjectRef::Renderer(renderer.id)))?;
        slot.clone_from(renderer);
        Ok(())
    }

    /// Removes a renderer. Each channel that names one of its objects
    /// names none after it.
    pub(crate) fn remove_renderer(&mut self, id: RendererId) -> Result<(), ModelError> {
        self.renderer(id)?;
        self.renderers.retain(|renderer| renderer.id != id);
        for ch in &mut self.channels {
            if ch.object.is_some_and(|object| object.renderer == id) {
                ch.object = None;
            }
        }
        Ok(())
    }

    /// Sets or clears the object of channel `channel`.
    pub(crate) fn set_channel_object(
        &mut self,
        channel: ChannelId,
        object: Option<ChannelObject>,
    ) -> Result<(), ModelError> {
        let ch = (self.channels.iter_mut())
            .find(|ch| ch.id == channel)
            .ok_or(ModelError::NotFound(ObjectRef::Channel(channel)))?;
        ch.object = object;
        Ok(())
    }

    /// Removes the references (scene values, MIDI bindings, soft keys) to
    /// the position parameters of each channel that no longer has them,
    /// and to the distance of each channel with no object. An edit that
    /// takes a channel's last surround send or its object calls it.
    pub(crate) fn drop_lost_positions(&mut self) {
        let lost: HashSet<ChannelId> = (self.channels.iter())
            .filter(|ch| !self.has_position(ch))
            .map(|ch| ch.id)
            .collect();
        let unplaced: HashSet<ChannelId> = (self.channels.iter())
            .filter(|ch| ch.object.is_none())
            .map(|ch| ch.id)
            .collect();
        if unplaced.is_empty() {
            return;
        }
        let gone = |target: &ParamRef| match *target {
            ParamRef::Channel(id, ChannelParam::Distance) => unplaced.contains(&id),
            ParamRef::Channel(id, param) => POSITION_PARAMS.contains(&param) && lost.contains(&id),
            _ => false,
        };
        for scene in &mut self.scenes {
            scene.values.retain(|setting| !gone(&setting.target));
        }
        (self.midi.0).retain(|binding| !binding.action.target().is_some_and(|t| gone(&t)));
        self.soft_keys.retain(|key| match key.action {
            SoftKeyAction::Control(action) => !action.target().is_some_and(|t| gone(&t)),
            _ => true,
        });
    }

    /// At most [`MAX_RENDERERS`] renderers; each channel object names a
    /// renderer that exists, and no two channels name one object.
    pub(crate) fn check_renderers(&self) -> Result<(), ModelError> {
        if self.renderers.len() > MAX_RENDERERS {
            return Err(ModelError::Renderers(
                u32::try_from(self.renderers.len()).unwrap_or(u32::MAX),
            ));
        }
        let mut taken = HashSet::new();
        for ch in &self.channels {
            let Some(object) = ch.object else {
                continue;
            };
            self.renderer(object.renderer)
                .map_err(|_| ModelError::Dangling {
                    from: ObjectRef::Channel(ch.id),
                    to: ObjectRef::Renderer(object.renderer),
                })?;
            if !taken.insert((object.renderer, object.number)) {
                return Err(ModelError::ObjectTaken {
                    renderer: object.renderer,
                    number: object.number.get(),
                });
            }
        }
        Ok(())
    }
}
