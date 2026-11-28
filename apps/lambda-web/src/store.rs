//! The browser's saved tokens, one per engine address, in `localStorage`.
//! The browser checks the engine's certificate, so there is no pin here
//! ("Web client" in `docs/remote-control.md`). Also the UI's touch mode and
//! display scale of this browser, and the personal mix's groups.

use std::fmt::Write;

use lambda_protocol::ClientToken;
use web_sys::Storage;

const PREFIX: &str = "lambda-token:";
/// The key of the touch mode. It has no token prefix, so [`saved`] does
/// not list it.
const TOUCH: &str = "lambda-ui:touch-mode";
/// The key of the display scale, with no token prefix either.
const SCALE: &str = "lambda-ui:display-scale";
/// The key of the personal mix's groups, as
/// `lambda_ui::screens::personal::groups_text` writes them.
const GROUPS: &str = "lambda-ui:send-groups";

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

/// The saved touch mode of the UI, if any.
pub fn load_touch() -> Option<lambda_ui::TouchMode> {
    let word = storage()?.get_item(TOUCH).ok()??;
    lambda_ui::TouchMode::from_word(&word)
}

/// Saves the touch mode of the UI. A browser with no storage keeps it for
/// this page only.
pub fn save_touch(mode: lambda_ui::TouchMode) {
    if let Some(storage) = storage() {
        let _ = storage.set_item(TOUCH, mode.word());
    }
}

/// The saved display scale of the UI, if any.
pub fn load_scale() -> Option<lambda_ui::DisplayScale> {
    let word = storage()?.get_item(SCALE).ok()??;
    lambda_ui::DisplayScale::from_word(&word)
}

/// Saves the display scale of the UI. A browser with no storage keeps it
/// for this page only.
pub fn save_scale(scale: lambda_ui::DisplayScale) {
    if let Some(storage) = storage() {
        let _ = storage.set_item(SCALE, scale.word());
    }
}

/// The saved groups of the personal mix, as text; empty when none.
pub fn load_groups() -> String {
    (storage().and_then(|storage| storage.get_item(GROUPS).ok()?)).unwrap_or_default()
}

/// Saves the groups of the personal mix. A browser with no storage keeps
/// them for this page only.
pub fn save_groups(text: &str) {
    if let Some(storage) = storage() {
        let _ = storage.set_item(GROUPS, text);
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
