//! Channel templates: insert contents applied when a channel is created.

use lambda_catalogue::FxKind;
use minicbor::{Decode, Encode};

use crate::edit::{Edit, InsertSlot};
use crate::error::ModelError;
use crate::fx::{FxInstance, ParamValues};
use crate::id::{FxId, StripRef, TemplateId};
use crate::strip::Channel;

/// The most insert positions that a template can fill: the positions of a
/// strip, [`crate::STRIP_INSERTS`].
pub const MAX_TEMPLATE_INSERTS: usize = 8;

/// The content of one insert position of a template. CDDL `template-fx`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct TemplateFx {
    /// Key 0: the FX kind.
    #[cbor(n(0), with = "crate::cbor::fx_kind")]
    pub kind: FxKind,
    /// Key 1: the parameter values. Missing values take the catalogue
    /// default.
    #[n(1)]
    pub params: ParamValues,
    /// Key 2: true if the new FX instance is bypassed. Absent in the
    /// document while false, so older templates load unchanged.
    #[cbor(n(2), default, skip_if = "std::ops::Not::not")]
    pub bypass: bool,
    /// Key 4: true if the new FX instance is disabled. Absent in the
    /// document while false. Key 3 is free: `preset-fx` uses it for the
    /// plug-in data, and both types use key 4 for this flag.
    #[cbor(n(4), default, skip_if = "std::ops::Not::not")]
    pub disabled: bool,
    /// Key 5: true if the new FX instance has latency compensation off
    /// ([`FxInstance::uncompensated`]). Absent while false; `preset-fx`
    /// uses the same key.
    #[cbor(n(5), default, skip_if = "std::ops::Not::not")]
    pub uncompensated: bool,
}

/// A named list of insert contents, for example HPF, gate, 4-band EQ and
/// compressor. CDDL `template`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct ChannelTemplate {
    /// Key 0: the ID.
    #[n(0)]
    pub id: TemplateId,
    /// Key 1: the operator name.
    #[n(1)]
    pub name: String,
    /// Key 2: the contents of insert positions 0, 1, … At most
    /// [`MAX_TEMPLATE_INSERTS`].
    #[n(2)]
    pub inserts: Vec<Option<TemplateFx>>,
}

impl ChannelTemplate {
    /// The edits that add `channel` at position `at` and fill its inserts
    /// from this template, each FX instance bypassed, disabled and
    /// compensated as its template position says. `new_id` makes the ID of each new FX instance.
    /// The channel's own inserts must be empty.
    ///
    /// # Errors
    ///
    /// [`ModelError::TemplateTooLong`] when the template fills a position
    /// that the channel does not have.
    pub fn edits(
        &self,
        channel: Channel,
        at: u32,
        mut new_id: impl FnMut() -> FxId,
    ) -> Result<Vec<Edit>, ModelError> {
        let filled = self.inserts.iter().rposition(Option::is_some);
        if filled.is_some_and(|last| last >= channel.inserts.len()) {
            return Err(ModelError::TemplateTooLong {
                template: self.id,
                positions: u32::try_from(self.inserts.len()).unwrap_or(u32::MAX),
            });
        }
        let strip = StripRef::Channel(channel.id);
        let width = channel.width;
        let mut edits = vec![Edit::AddChannel { channel, at }];
        for (index, content) in (0u8..).zip(&self.inserts) {
            let Some(content) = content else { continue };
            let mut fx = FxInstance::new(new_id(), content.kind, width);
            fx.params.0.extend(&content.params.0);
            fx.bypass = content.bypass;
            fx.disabled = content.disabled;
            fx.uncompensated = content.uncompensated;
            edits.push(Edit::CreateFx {
                fx,
                slot: InsertSlot { strip, index },
            });
        }
        Ok(edits)
    }
}
