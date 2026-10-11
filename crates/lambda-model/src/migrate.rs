//! Loading a show document, with migration from older format versions.

use minicbor::{Decode, Encode};

use crate::cbor::{self, CborError};
use crate::error::ModelError;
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

/// Loads a show document of any supported format version, migrates it to
/// [`FORMAT_VERSION`] and validates it.
///
/// To add version 2: keep the version 1 types as `v1` types, decode them
/// here, and convert them to the current [`Show`].
///
/// # Errors
///
/// [`LoadError`].
pub fn load_show(bytes: &[u8]) -> Result<Show, LoadError> {
    let header: Header = cbor::decode(bytes)?;
    let show: Show = match header.format {
        FORMAT_VERSION => cbor::decode(bytes)?,
        other => return Err(LoadError::Format(other)),
    };
    show.validate()?;
    Ok(show)
}
