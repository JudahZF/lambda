//! The browser's saved tokens, one per engine address, in `localStorage`.
//! The browser checks the engine's certificate, so there is no pin here
//! ("Web client" in `docs/remote-control.md`).

use std::fmt::Write;

use lambda_protocol::ClientToken;
use web_sys::Storage;

const PREFIX: &str = "lambda-token:";

fn storage() -> Option<Storage> {
    web_sys::window()?.local_storage().ok()?
}

/// The saved token for `address`.
pub fn load(address: &str) -> Option<ClientToken> {
    let text = storage()?.get_item(&format!("{PREFIX}{address}")).ok()??;
    let bytes: Vec<u8> = (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(text.get(at..at + 2)?, 16).ok())
        .collect::<Option<_>>()?;
    bytes.try_into().ok().map(ClientToken)
}

/// Saves the token for `address`.
///
/// # Errors
///
/// The browser has no storage for this page, or refused the write.
pub fn save(address: &str, token: &ClientToken) -> Result<(), ()> {
    let text = token
        .0
        .iter()
        .fold(String::with_capacity(64), |mut text, byte| {
            // Formatting into a String cannot fail.
            let _ = write!(text, "{byte:02x}");
            text
        });
    storage()
        .ok_or(())?
        .set_item(&format!("{PREFIX}{address}"), &text)
        .map_err(|_| ())
}

/// Removes the token for `address`.
pub fn forget(address: &str) {
    if let Some(storage) = storage() {
        let _ = storage.remove_item(&format!("{PREFIX}{address}"));
    }
}

/// The addresses with a saved token, sorted.
pub fn saved() -> Vec<String> {
    let Some(storage) = storage() else {
        return Vec::new();
    };
    let count = storage.length().unwrap_or(0);
    let mut addresses: Vec<String> = (0..count)
        .filter_map(|index| storage.key(index).ok()?)
        .filter_map(|key| key.strip_prefix(PREFIX).map(str::to_owned))
        .collect();
    addresses.sort_unstable();
    addresses
}
