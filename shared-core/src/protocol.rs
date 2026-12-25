//! Shared wire primitives: SHA-256 asset hashes, RFC 9530 `Content-Digest`,
//! canonical JSON version vectors, media types, and fixed-part upload layout.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::str::FromStr;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use loro::VersionVector;
use serde::de::{self, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest as _, Sha256};

use crate::{Error, Result};

pub const DEFAULT_PART_SIZE: u64 = 8 * 1024 * 1024;
pub const MAX_PDF_BYTES: u64 = 200 * 1024 * 1024;
pub const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;

/// Content-addressed 32-byte SHA-256 digest, formatted as 64 lowercase hex characters.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AssetHash([u8; 32]);

impl AssetHash {
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn try_from_slice(bytes: &[u8]) -> Result<Self> {
        let arr: [u8; 32] = bytes
            .try_into()
            .map_err(|_| Error::Invalid("SHA-256 length"))?;
        Ok(Self(arr))
    }

    pub fn digest(bytes: &[u8]) -> Self {
        let sum = Sha256::digest(bytes);
        let mut out = [0u8; 32];
        out.copy_from_slice(&sum);
        Self(out)
    }

    pub fn parse(hex: &str) -> Result<Self> {
        if hex.len() != 64 {
            return Err(Error::Invalid("asset hash"));
        }
        let mut out = [0u8; 32];
        for (i, chunk) in hex.as_bytes().chunks_exact(2).enumerate() {
            let hi = lower_hex_nibble(chunk[0]).ok_or(Error::Invalid("asset hash"))?;
            let lo = lower_hex_nibble(chunk[1]).ok_or(Error::Invalid("asset hash"))?;
            out[i] = (hi << 4) | lo;
        }
        Ok(Self(out))
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn to_hex(&self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(64);
        for &byte in &self.0 {
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
        out
    }
}

fn lower_hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

impl fmt::Display for AssetHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl fmt::Debug for AssetHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AssetHash({})", self)
    }
}

impl FromStr for AssetHash {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        Self::parse(s)
    }
}

impl Serialize for AssetHash {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for AssetHash {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Self::parse(&s).map_err(de::Error::custom)
    }
}

/// RFC 9530 `Content-Digest` SHA-256 value (`sha-256=:<Base64>:`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContentDigest(AssetHash);

impl ContentDigest {
    pub fn of(bytes: &[u8]) -> Self {
        Self(AssetHash::digest(bytes))
    }

    pub const fn from_hash(hash: AssetHash) -> Self {
        Self(hash)
    }

    pub const fn hash(self) -> AssetHash {
        self.0
    }

    pub fn parse_header(header: &str) -> Result<Self> {
        let mut found: Option<AssetHash> = None;
        let mut seen_keys = HashSet::new();
        for raw_member in header.split(',') {
            let member = raw_member.trim_matches([' ', '\t']);
            if member.is_empty() {
                return Err(Error::Invalid("Content-Digest header"));
            }
            let Some((raw_key, raw_val)) = member.split_once('=') else {
                return Err(Error::Invalid("Content-Digest header"));
            };
            let key = raw_key.trim_matches([' ', '\t']);
            if key.is_empty()
                || !key.bytes().all(|b| {
                    b.is_ascii_lowercase()
                        || b.is_ascii_digit()
                        || matches!(b, b'_' | b'-' | b'.' | b'*')
                })
                || !seen_keys.insert(key)
            {
                return Err(Error::Invalid("Content-Digest key"));
            }
            // Strip optional structured-field parameters (;param=...) after byte sequence `:...:`.
            let val_part = raw_val
                .trim_matches([' ', '\t'])
                .split(';')
                .next()
                .unwrap_or("")
                .trim_matches([' ', '\t']);
            let Some(b64) = val_part.strip_prefix(':').and_then(|s| s.strip_suffix(':')) else {
                return Err(Error::Invalid("Content-Digest byte sequence"));
            };
            let decoded = BASE64
                .decode(b64)
                .map_err(|_| Error::Invalid("Content-Digest base64"))?;
            if key == "sha-256" {
                found = Some(AssetHash::try_from_slice(&decoded)?);
            }
        }
        found
            .map(Self)
            .ok_or(Error::Invalid("Content-Digest sha-256"))
    }

    pub fn verify_header(header: &str, body: &[u8]) -> Result<AssetHash> {
        let expected = Self::parse_header(header)?;
        let actual = Self::of(body);
        if expected != actual {
            return Err(Error::Invalid("Content-Digest mismatch"));
        }
        Ok(actual.hash())
    }

    pub fn to_header_value(&self) -> String {
        format!("sha-256=:{}:", BASE64.encode(self.0.as_bytes()))
    }
}

impl fmt::Display for ContentDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_header_value())
    }
}

/// Partial order on version vectors: `a <= b` iff every peer counter in `a` is covered by `b`.
pub fn version_leq(a: &VersionVector, b: &VersionVector) -> bool {
    a.iter()
        .all(|(peer, &ca)| ca <= 0 || b.get(peer).copied().unwrap_or(0) >= ca)
}

/// Semantic equality of version vectors ignoring explicit zero components.
pub fn version_eq(a: &VersionVector, b: &VersionVector) -> bool {
    version_leq(a, b) && version_leq(b, a)
}

/// Canonical JSON-serializable version vector (`{"21":"10","37":"5"}`).
///
/// Rejects negative counters, `u64::MAX` peer IDs, non-canonical decimal strings,
/// and duplicate keys on deserialization. Zero counters are normalized away.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WireVersion(BTreeMap<u64, i32>);

impl WireVersion {
    pub fn new() -> Self {
        Self(BTreeMap::new())
    }

    pub fn from_vv(vv: &VersionVector) -> Result<Self> {
        let mut map = BTreeMap::new();
        for (&peer, &counter) in vv.iter() {
            if peer == u64::MAX || counter < 0 {
                return Err(Error::Invalid("version vector"));
            }
            if counter > 0 {
                map.insert(peer, counter);
            }
        }
        Ok(Self(map))
    }

    pub fn to_vv(&self) -> VersionVector {
        let mut vv = VersionVector::new();
        for (&peer, &counter) in &self.0 {
            vv.insert(peer, counter);
        }
        vv
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn get(&self, peer: u64) -> i32 {
        self.0.get(&peer).copied().unwrap_or(0)
    }

    pub fn leq(&self, other: &Self) -> bool {
        self.0
            .iter()
            .all(|(&peer, &count)| other.get(peer) >= count)
    }

    pub fn components(&self) -> &BTreeMap<u64, i32> {
        &self.0
    }

    pub fn to_json_string(&self) -> Result<String> {
        serde_json::to_string(self).map_err(|_| Error::Invalid("version vector JSON"))
    }

    pub fn from_json_str(json: &str) -> Result<Self> {
        serde_json::from_str(json).map_err(|_| Error::Invalid("version vector JSON"))
    }
}

fn parse_canonical_u64(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if s.len() > 1 && s.starts_with('0') {
        return None;
    }
    let val: u64 = s.parse().ok()?;
    (val != u64::MAX).then_some(val)
}

fn parse_canonical_counter(s: &str) -> Option<i32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if s.len() > 1 && s.starts_with('0') {
        return None;
    }
    s.parse::<i32>().ok().filter(|&v| v >= 0)
}

impl Serialize for WireVersion {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (&peer, &counter) in &self.0 {
            if counter > 0 {
                map.serialize_entry(&peer.to_string(), &counter.to_string())?;
            }
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for WireVersion {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct WireVersionVisitor;

        impl<'de> Visitor<'de> for WireVersionVisitor {
            type Value = WireVersion;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a version vector map of decimal strings")
            }

            fn visit_map<M: MapAccess<'de>>(
                self,
                mut access: M,
            ) -> std::result::Result<Self::Value, M::Error> {
                let mut seen = HashSet::new();
                let mut out = BTreeMap::new();
                while let Some((raw_peer, raw_counter)) = access.next_entry::<String, String>()? {
                    let peer = parse_canonical_u64(&raw_peer)
                        .ok_or_else(|| de::Error::custom("invalid version vector peer ID"))?;
                    if !seen.insert(peer) {
                        return Err(de::Error::custom("duplicate peer ID in version vector"));
                    }
                    let counter = parse_canonical_counter(&raw_counter)
                        .ok_or_else(|| de::Error::custom("invalid version vector counter"))?;
                    if counter > 0 {
                        out.insert(peer, counter);
                    }
                }
                Ok(WireVersion(out))
            }
        }

        deserializer.deserialize_map(WireVersionVisitor)
    }
}

/// Supported asset media types for v1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MediaType {
    Pdf,
    Png,
    Jpeg,
    Webp,
}

impl MediaType {
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "application/pdf" => Ok(Self::Pdf),
            "image/png" => Ok(Self::Png),
            "image/jpeg" => Ok(Self::Jpeg),
            "image/webp" => Ok(Self::Webp),
            _ => Err(Error::Invalid("media type")),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pdf => "application/pdf",
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
        }
    }

    pub const fn extension(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
        }
    }

    pub const fn is_image(self) -> bool {
        !matches!(self, Self::Pdf)
    }

    pub const fn max_size_bytes(self) -> u64 {
        match self {
            Self::Pdf => MAX_PDF_BYTES,
            Self::Png | Self::Jpeg | Self::Webp => MAX_IMAGE_BYTES,
        }
    }
}

impl fmt::Display for MediaType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for MediaType {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for MediaType {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Self::parse(&s).map_err(de::Error::custom)
    }
}

/// Fixed-part upload layout shared by clients and server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UploadLayout {
    media_type: MediaType,
    total_size: u64,
    part_size: u64,
    part_count: u32,
}

impl UploadLayout {
    pub fn new(media_type: MediaType, total_size: u64, part_size: u64) -> Result<Self> {
        if total_size == 0 || part_size == 0 {
            return Err(Error::Invalid("upload size"));
        }
        let limit = media_type.max_size_bytes();
        if total_size > limit {
            return Err(Error::FileTooLarge {
                size: total_size,
                limit,
            });
        }
        let count = total_size.div_ceil(part_size);
        let part_count = u32::try_from(count).map_err(|_| Error::Invalid("part count"))?;
        Ok(Self {
            media_type,
            total_size,
            part_size,
            part_count,
        })
    }

    pub const fn media_type(self) -> MediaType {
        self.media_type
    }

    pub const fn total_size(self) -> u64 {
        self.total_size
    }

    pub const fn part_size(self) -> u64 {
        self.part_size
    }

    pub const fn part_count(self) -> u32 {
        self.part_count
    }

    /// 1-based part number -> `(byte_offset, expected_part_len)`.
    pub fn part_bounds(self, part_number: u32) -> Result<(u64, u64)> {
        if part_number == 0 || part_number > self.part_count {
            return Err(Error::Invalid("part number"));
        }
        let offset = u64::from(part_number - 1) * self.part_size;
        let len = (self.total_size - offset).min(self.part_size);
        Ok((offset, len))
    }
}
