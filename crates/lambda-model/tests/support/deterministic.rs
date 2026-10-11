//! A test check of the deterministic encoding of RFC 8949 section 4.2.1:
//! shortest-form heads, definite lengths, map keys in ascending bytewise
//! order, and floats in their shortest exact form. `lambda-protocol` tests
//! include this file too.

use minicbor::data::Type;
use minicbor::decode::Decoder;

/// Checks that `bytes` is one deterministically encoded data item.
pub fn assert_deterministic(bytes: &[u8]) {
    let mut d = Decoder::new(bytes);
    if let Err(message) = item(&mut d, bytes) {
        panic!("not deterministic at byte {}: {message}", d.position());
    }
    assert_eq!(d.position(), bytes.len(), "bytes follow the data item");
}

fn item(d: &mut Decoder<'_>, bytes: &[u8]) -> Result<(), String> {
    let start = d.position();
    let head = bytes[start];
    if head >> 5 != 7 {
        let minimum: u64 = match head & 0x1f {
            24 => 24,
            25 => 1 << 8,
            26 => 1 << 16,
            27 => 1 << 32,
            31 => return Err("indefinite length".into()),
            _ => 0,
        };
        let width = match head & 0x1f {
            24 => 1,
            25 => 2,
            26 => 4,
            27 => 8,
            _ => 0,
        };
        let argument = bytes[start + 1..start + 1 + width]
            .iter()
            .fold(0u64, |acc, b| acc << 8 | u64::from(*b));
        if width > 0 && argument < minimum {
            return Err("head is not in shortest form".into());
        }
    }
    match d.datatype().map_err(|e| e.to_string())? {
        Type::Map => {
            let len = d.map().map_err(|e| e.to_string())?.unwrap_or(0);
            let mut previous: Option<Vec<u8>> = None;
            for _ in 0..len {
                let key_start = d.position();
                item(d, bytes)?;
                let key = bytes[key_start..d.position()].to_vec();
                if previous.as_ref().is_some_and(|p| key <= *p) {
                    return Err("map keys are not in ascending order".into());
                }
                previous = Some(key);
                item(d, bytes)?;
            }
            Ok(())
        }
        Type::Array => {
            let len = d.array().map_err(|e| e.to_string())?.unwrap_or(0);
            (0..len).try_for_each(|_| item(d, bytes))
        }
        Type::Tag => Err("unexpected tag".into()),
        Type::F16 | Type::F32 => {
            let value = d.f32().map_err(|e| e.to_string())?;
            let mut shortest = Vec::new();
            let mut e = minicbor::Encoder::new(&mut shortest);
            lambda_model::cbor::float::encode(&value, &mut e, &mut ())
                .map_err(|e| e.to_string())?;
            if bytes[start..d.position()] == shortest[..] {
                Ok(())
            } else {
                Err("float is not in shortest form".into())
            }
        }
        Type::F64 => Err("double-precision float".into()),
        _ => d.skip().map_err(|e| e.to_string()),
    }
}
