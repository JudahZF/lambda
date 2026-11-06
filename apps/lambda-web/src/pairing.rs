//! The pairing messages on `/pair` ("Pairing CBOR schema" in
//! `docs/remote-control.md`). `lambda-client` has the same tags, but it
//! needs Tokio, which does not run in a browser.

use lambda_model::cbor;
use lambda_protocol::ClientToken;
use lambda_ui::{ConnectError, PairingCode};

const PAIR_REQUEST: u8 = 0;
const PAIR_CODE: u8 = 1;
const PAIR_OK: u8 = 2;
const PAIR_FAILED: u8 = 3;
const PAIR_READY: u8 = 4;
const WRONG_CODE: u8 = 0;
const LOCKED: u8 = 1;
const EXPIRED: u8 = 2;

/// `pair-request` with the client name.
pub fn request(name: &str) -> Vec<u8> {
    cbor::encode(&(PAIR_REQUEST, name))
}

/// `pair-code`.
pub fn code(code: PairingCode) -> Vec<u8> {
    cbor::encode(&(PAIR_CODE, code.to_string()))
}

/// What the engine answers on `/pair`.
#[derive(Debug, PartialEq, Eq)]
pub enum Reply {
    /// `pair-ready`: send the code now.
    Ready,
    /// `pair-ok`: the token for later connections.
    Paired(ClientToken),
    /// `pair-failed`, with the reason.
    Failed(ConnectError),
}

/// Decodes a reply.
///
/// # Errors
///
/// [`ConnectError::Protocol`] for a message that is not a reply.
pub fn reply(bytes: &[u8]) -> Result<Reply, ConnectError> {
    let mut decoder = minicbor::Decoder::new(bytes);
    let tag = decoder
        .array()
        .ok()
        .and_then(|_| decoder.u8().ok())
        .ok_or(ConnectError::Protocol)?;
    match tag {
        PAIR_READY => cbor::decode::<(u8, u16)>(bytes).map(|_| Reply::Ready),
        PAIR_OK => cbor::decode::<(u8, ClientToken, ClientToken)>(bytes)
            .map(|(_, token, _)| Reply::Paired(token)),
        PAIR_FAILED => cbor::decode::<(u8, u8)>(bytes).map(|(_, reason)| {
            Reply::Failed(match reason {
                WRONG_CODE => ConnectError::WrongCode,
                LOCKED => ConnectError::PairingLocked,
                EXPIRED => ConnectError::PairingExpired,
                _ => ConnectError::Storage,
            })
        }),
        _ => return Err(ConnectError::Protocol),
    }
    .map_err(|_| ConnectError::Protocol)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_client::wire;

    /// The tags are the server's tags.
    #[test]
    fn the_tags_match_the_shared_wire_format() {
        assert_eq!(
            [PAIR_REQUEST, PAIR_CODE, PAIR_OK, PAIR_FAILED, PAIR_READY],
            [
                wire::PAIR_REQUEST,
                wire::PAIR_CODE,
                wire::PAIR_OK,
                wire::PAIR_FAILED,
                wire::PAIR_READY
            ]
        );
        assert_eq!(
            [WRONG_CODE, LOCKED, EXPIRED],
            [wire::WRONG_CODE, wire::LOCKED, wire::EXPIRED]
        );
    }

    /// The messages decode as the server reads them, and the server's
    /// replies decode here (`lambda-host` `server::authenticate`).
    #[test]
    fn messages_round_trip_with_the_server_shapes() {
        let (tag, name): (u8, String) = cbor::decode(&request("Lambda web")).unwrap();
        assert_eq!((tag, name.as_str()), (wire::PAIR_REQUEST, "Lambda web"));
        let code_text: PairingCode = "123456".parse().unwrap();
        let (tag, digits): (u8, String) = cbor::decode(&code(code_text)).unwrap();
        assert_eq!((tag, digits.as_str()), (wire::PAIR_CODE, "123456"));

        let ready = cbor::encode(&(wire::PAIR_READY, 300_u16));
        assert_eq!(reply(&ready), Ok(Reply::Ready));
        let ok = cbor::encode(&(wire::PAIR_OK, ClientToken([1; 32]), ClientToken([2; 32])));
        assert_eq!(reply(&ok), Ok(Reply::Paired(ClientToken([1; 32]))));
        for (reason, error) in [
            (wire::WRONG_CODE, ConnectError::WrongCode),
            (wire::LOCKED, ConnectError::PairingLocked),
            (wire::EXPIRED, ConnectError::PairingExpired),
            (wire::STORE_FAILED, ConnectError::Storage),
        ] {
            let failed = cbor::encode(&(wire::PAIR_FAILED, reason));
            assert_eq!(reply(&failed), Ok(Reply::Failed(error)));
        }
        assert_eq!(reply(&[0xff]), Err(ConnectError::Protocol));
        assert_eq!(
            reply(&cbor::encode(&(9_u8, 0_u8))),
            Err(ConnectError::Protocol)
        );
    }
}
