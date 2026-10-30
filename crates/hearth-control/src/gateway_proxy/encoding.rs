//! Inspection copies only. Original request bytes always remain untouched.
use super::*;
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};
use std::fmt;
use std::io::Read;

pub(super) fn inspect(
    headers: &HeaderMap,
    bytes: &[u8],
    limits: &GatewayLimits,
) -> std::result::Result<Vec<u8>, StatusCode> {
    let encodings: Vec<_> = headers.get_all("content-encoding").iter().collect();
    let identity = || {
        if bytes.len() > limits.decoded_body_bytes {
            Err(StatusCode::PAYLOAD_TOO_LARGE)
        } else {
            Ok(bytes.to_vec())
        }
    };
    if encodings.is_empty() {
        return identity();
    }
    if encodings.len() != 1 {
        return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
    let encoding = encodings[0]
        .to_str()
        .map_err(|_| StatusCode::UNSUPPORTED_MEDIA_TYPE)?
        .trim();
    if encoding.eq_ignore_ascii_case("identity") {
        return identity();
    }
    if !encoding.eq_ignore_ascii_case("zstd") {
        return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
    let declared = header(bytes, limits)?;
    // Header validation precedes the decoder constructor: that constructor
    // allocates its declared window before checking the library's own ceiling.
    let mut decoder =
        ruzstd::decoding::StreamingDecoder::new(bytes).map_err(|_| StatusCode::BAD_REQUEST)?;
    let mut decoded = Vec::new();
    (&mut decoder)
        .take((limits.decoded_body_bytes + 1) as u64)
        .read_to_end(&mut decoded)
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    if decoded.len() > limits.decoded_body_bytes {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    if declared.is_some_and(|n| n != decoded.len() as u64) {
        return Err(StatusCode::BAD_REQUEST);
    }
    if let Some(checksum) = decoder.decoder.get_checksum_from_data()
        && decoder.decoder.get_calculated_checksum() != Some(checksum)
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    if !decoder.into_inner().is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(decoded)
}

fn integer(bytes: &[u8], cursor: &mut usize, size: usize) -> std::result::Result<u64, StatusCode> {
    let end = cursor.checked_add(size).ok_or(StatusCode::BAD_REQUEST)?;
    let value = bytes
        .get(*cursor..end)
        .ok_or(StatusCode::BAD_REQUEST)?
        .iter()
        .enumerate()
        .fold(0_u64, |value, (index, byte)| {
            value | (u64::from(*byte) << (index * 8))
        });
    *cursor = end;
    Ok(value)
}
/// RFC 8878 frame header, at most 18 bytes. All sizes are checked in u64
/// before conversion/allocation. Multi-frame/skippable archives are unsupported.
fn header(bytes: &[u8], limits: &GatewayLimits) -> std::result::Result<Option<u64>, StatusCode> {
    if bytes.get(..4) != Some(&[0x28, 0xb5, 0x2f, 0xfd]) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let descriptor = *bytes.get(4).ok_or(StatusCode::BAD_REQUEST)?;
    if descriptor & 0x18 != 0 {
        return Err(StatusCode::BAD_REQUEST);
    }
    let single = descriptor & 0x20 != 0;
    let mut cursor = 5;
    let mut window = None;
    if !single {
        let byte = integer(bytes, &mut cursor, 1)?;
        let base = 1_u64
            .checked_shl(10 + (byte >> 3) as u32)
            .ok_or(StatusCode::PAYLOAD_TOO_LARGE)?;
        window = Some(
            base.checked_add((base / 8) * (byte & 7))
                .ok_or(StatusCode::PAYLOAD_TOO_LARGE)?,
        );
    }
    let dictionary = integer(bytes, &mut cursor, [0, 1, 2, 4][(descriptor & 3) as usize])?;
    if dictionary != 0 {
        return Err(StatusCode::BAD_REQUEST);
    }
    let flag = descriptor >> 6;
    let size = match flag {
        0 => usize::from(single),
        1 => 2,
        2 => 4,
        _ => 8,
    };
    let declared = if size == 0 {
        None
    } else {
        let raw = integer(bytes, &mut cursor, size)?;
        Some(if flag == 1 {
            raw.checked_add(256).ok_or(StatusCode::PAYLOAD_TOO_LARGE)?
        } else {
            raw
        })
    };
    if single {
        window = declared;
    }
    if window
        .is_none_or(|n| n > limits.zstd_window_bytes as u64 || n > limits.decoded_body_bytes as u64)
        || declared.is_some_and(|n| n > limits.decoded_body_bytes as u64)
    {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    Ok(declared)
}

pub(super) fn object(bytes: &[u8]) -> std::result::Result<Value, StatusCode> {
    serde_json::from_slice::<TopObject>(bytes)
        .map(|object| Value::Object(object.0))
        .map_err(|_| StatusCode::BAD_REQUEST)
}
struct TopObject(Map<String, Value>);
impl<'de> Deserialize<'de> for TopObject {
    fn deserialize<D: Deserializer<'de>>(decoder: D) -> std::result::Result<Self, D::Error> {
        decoder.deserialize_map(TopVisitor)
    }
}
struct TopVisitor;
impl<'de> Visitor<'de> for TopVisitor {
    type Value = TopObject;
    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("unambiguous request object")
    }
    fn visit_map<A: MapAccess<'de>>(
        self,
        mut access: A,
    ) -> std::result::Result<Self::Value, A::Error> {
        let mut fields = Map::new();
        while let Some(name) = access.next_key::<String>()? {
            if fields.contains_key(&name) {
                return Err(de::Error::custom("duplicate request field"));
            }
            fields.insert(name, access.next_value::<Value>()?);
        }
        Ok(TopObject(fields))
    }
}
