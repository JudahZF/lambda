//! Loading a show document, with migration from older format versions.

use minicbor::{Decode, Encode};

use crate::cbor::{self, CborError};
use crate::error::ModelError;
use crate::preamp::PreampSetting;
use crate::scene::{MemberSetting, NameSetting, SceneContent, Setting};
use crate::show::{FORMAT_VERSION, Show};

/// Why a show document does not load.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum LoadError {
    /// The bytes are not a show document.
    #[error("not a show document: {0}")]
    Cbor(#[from] CborError),
    /// The document has a format version that this build cannot read.
    #[error("show format version {0} is not supported")]
    Format(u16),
    /// The document decodes but breaks a model rule.
    #[error("invalid show: {0}")]
    Invalid(#[from] ModelError),
}

/// The part of every show document that names its format version.
#[derive(Encode, Decode)]
#[cbor(map)]
struct Header {
    #[n(0)]
    format: u16,
}

/// The scenes of a format 1 document: their bodies were inline.
#[derive(Decode)]
#[cbor(map)]
struct InlineScenes {
    #[n(11)]
    scenes: Vec<InlineScene>,
}

/// The body of a format 1 scene: scene keys 5 and 8 to 10.
#[derive(Decode)]
#[cbor(map)]
struct InlineScene {
    #[n(5)]
    values: Vec<Setting>,
    #[cbor(n(8), default)]
    preamps: Vec<PreampSetting>,
    #[cbor(n(9), default)]
    names: Vec<NameSetting>,
    #[cbor(n(10), default)]
    members: Vec<MemberSetting>,
}

/// Loads a show document of any supported format version, migrates it to
/// [`FORMAT_VERSION`] and validates it, its scene data too
/// ([`Show::check_scene_data`]).
///
/// Version 1 held each scene's body inline (scene keys 5 and 8 to 10).
/// It decodes as the current show, whose scene decoder skips those keys,
/// then its bodies go to the show's scene data.
///
/// # Errors
///
/// [`LoadError`].
pub fn load_show(bytes: &[u8]) -> Result<Show, LoadError> {
    let mut show = decode_show(bytes)?;
    show.check_scene_data()?;
    show.validate()?;
    Ok(show)
}

/// Decodes a show document of any supported format version and migrates
/// it, with no validation. The engine's store uses it for its running
/// show, whose scene data is beside the document; [`load_show`] for all
/// else.
///
/// # Errors
///
/// [`LoadError::Cbor`] and [`LoadError::Format`], and
/// [`LoadError::Invalid`] if a format 1 scene body is too large.
pub fn decode_show(bytes: &[u8]) -> Result<Show, LoadError> {
    let header: Header = cbor::decode(bytes)?;
    let mut show: Show = match header.format {
        1 | FORMAT_VERSION => cbor::decode(bytes)?,
        other => return Err(LoadError::Format(other)),
    };
    // Scene actions set a state that is not a number; a toggle or a
    // level, which a show of an earlier build may hold, loads as no action
    // (`scene_actions`).
    for scene in &mut show.scenes {
        scene.actions.retain(crate::scene_actions::scene_can_run);
        crate::scene_actions::last_of_each_target(&mut scene.actions);
    }
    // With an active cue list the next scene is the next cue's: a document
    // whose pointers disagree loads with them made true.
    show.fix_cue_pointers(None);
    if header.format == 1 {
        let inline: InlineScenes = cbor::decode(bytes)?;
        for (scene, body) in show.scenes.iter_mut().zip(inline.scenes) {
            let content = SceneContent {
                values: body.values,
                preamps: body.preamps,
                names: body.names,
                members: body.members,
            };
            (scene.body, scene.counts) = content.write(&mut show.scene_data)?;
        }
    }
    Ok(show)
}
