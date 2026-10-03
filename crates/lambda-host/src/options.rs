//! Shared command-line values for host settings.

/// Parses one Tunnel path address. The default prefix is 24.
///
/// # Errors
/// The address or prefix is invalid.
pub fn tunnel_interface(text: &str) -> Result<tunnel_types::Interface, String> {
    let (ip, prefix) = text.split_once('/').unwrap_or((text, "24"));
    let address = ip
        .parse()
        .map_err(|_| "--tunnel-interface needs an IPv4 address")?;
    let prefix = prefix
        .parse::<u8>()
        .ok()
        .filter(|prefix| *prefix <= 32)
        .ok_or("the interface prefix must be 0 to 32")?;
    Ok(tunnel_types::Interface { address, prefix })
}

/// Parses an admission budget in percent.
///
/// # Errors
/// The budget is outside 1 to 100.
pub fn budget(text: &str) -> Result<u8, String> {
    text.parse::<u8>()
        .ok()
        .filter(|percent| (1..=100).contains(percent))
        .ok_or_else(|| "--budget must be between 1 and 100".into())
}
