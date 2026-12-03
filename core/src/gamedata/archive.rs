//! Readers for the game's archive formats (ADR 0003).
//!
//! `data*.bhd`/`.bdt` pairs are indexed by path hash. The BHD5 header is
//! RSA-encrypted with one of the public keys embedded as PEM in
//! `nightreign.exe`; entries in the BDT are AES-128-ECB over key-given ranges.
//! Entries are DCX containers (Kraken or zstd) holding BND4 binders.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use aes::Aes128;
use aes::cipher::block_padding::NoPadding;
use aes::cipher::{BlockDecryptMut, KeyInit};
use num_bigint::BigUint;

/// Errors raised while reading game archives.
#[derive(Debug, thiserror::Error)]
pub enum ArchiveError {
    /// An I/O operation on a game file failed.
    #[error("cannot read {path}: {source}")]
    Io {
        /// File that failed.
        path: PathBuf,
        /// Underlying error.
        source: std::io::Error,
    },
    /// No RSA public key was found in the executable.
    #[error("no RSA public key found in {0}")]
    NoKeys(PathBuf),
    /// No known key decrypts this BHD header.
    #[error("no embedded RSA key decrypts {0}")]
    BhdKey(PathBuf),
    /// No archive index contains the requested path.
    #[error("{0} not found in the game archives")]
    NotFound(String),
    /// Malformed data.
    #[error("{what}: {detail}")]
    Format {
        /// What was being parsed.
        what: &'static str,
        /// What is wrong.
        detail: String,
    },
}

fn bad(what: &'static str, detail: impl Into<String>) -> ArchiveError {
    ArchiveError::Format {
        what,
        detail: detail.into(),
    }
}

/// Bounds-checked little-endian reads.
pub(crate) fn slice(data: &[u8], at: usize, len: usize) -> Option<&[u8]> {
    data.get(at..at.checked_add(len)?)
}

pub(crate) fn le_i32(data: &[u8], at: usize) -> Option<i32> {
    Some(i32::from_le_bytes(slice(data, at, 4)?.try_into().ok()?))
}

pub(crate) fn le_i64(data: &[u8], at: usize) -> Option<i64> {
    Some(i64::from_le_bytes(slice(data, at, 8)?.try_into().ok()?))
}

pub(crate) fn le_u64(data: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(slice(data, at, 8)?.try_into().ok()?))
}

fn be_u32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(slice(data, at, 4)?.try_into().ok()?))
}

// ---------------------------------------------------------------- RSA / PEM

/// An RSA public key (modulus and exponent).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RsaPublicKey {
    n: BigUint,
    e: BigUint,
}

impl RsaPublicKey {
    /// Parses a DER PKCS#1 `RSAPublicKey` (`SEQUENCE { n, e }`).
    pub fn from_der(der: &[u8]) -> Result<Self, ArchiveError> {
        let err = || bad("RSA key", "invalid PKCS#1 DER");
        let (tag, body, _) = der_item(der).ok_or_else(err)?;
        if tag != 0x30 {
            return Err(err());
        }
        let (t1, n, rest) = der_item(body).ok_or_else(err)?;
        let (t2, e, _) = der_item(rest).ok_or_else(err)?;
        if t1 != 0x02 || t2 != 0x02 {
            return Err(err());
        }
        Ok(Self {
            n: BigUint::from_bytes_be(n),
            e: BigUint::from_bytes_be(e),
        })
    }

    /// Modulus size in bytes (the RSA block size).
    pub fn block_len(&self) -> usize {
        self.n.bits().div_ceil(8) as usize
    }

    /// Raw public-key operation on one block, left-padded to the block size.
    fn apply(&self, block: &[u8]) -> Vec<u8> {
        let out = BigUint::from_bytes_be(block)
            .modpow(&self.e, &self.n)
            .to_bytes_be();
        let mut padded = vec![0u8; self.block_len().saturating_sub(out.len())];
        padded.extend_from_slice(&out);
        padded
    }

    /// Decrypts a BHD header: raw public-key operation per block, dropping the
    /// first byte of every output block.
    pub fn decrypt_blocks(&self, data: &[u8]) -> Vec<u8> {
        let size = self.block_len();
        let mut out = Vec::with_capacity(data.len());
        for block in data.chunks_exact(size) {
            out.extend_from_slice(self.apply(block).get(1..).unwrap_or_default());
        }
        out
    }
}

/// Returns `(tag, content, remainder)` of the first DER item.
fn der_item(der: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let tag = *der.first()?;
    let first = *der.get(1)?;
    let (len, header) = if first < 0x80 {
        (first as usize, 2)
    } else {
        let count = (first & 0x7f) as usize;
        if count == 0 || count > 4 {
            return None;
        }
        let len = slice(der, 2, count)?
            .iter()
            .fold(0usize, |acc, &b| (acc << 8) | b as usize);
        (len, 2 + count)
    };
    let content = slice(der, header, len)?;
    Some((tag, content, der.get(header + len..)?))
}

fn base64_decode(text: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for &c in text {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => return None,
        };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// Extracts every `-----BEGIN RSA PUBLIC KEY-----` block embedded in `exe`,
/// in file order.
pub fn extract_rsa_keys(exe: &[u8]) -> Vec<RsaPublicKey> {
    const BEGIN: &[u8] = b"-----BEGIN RSA PUBLIC KEY-----";
    const END: &[u8] = b"-----END RSA PUBLIC KEY-----";
    let mut keys = Vec::new();
    let mut pos = 0;
    while let Some(start) = find(exe, BEGIN, pos) {
        let body_start = start + BEGIN.len();
        let Some(end) = find(exe, END, body_start) else {
            break;
        };
        if let Some(key) = exe
            .get(body_start..end)
            .and_then(base64_decode)
            .and_then(|der| RsaPublicKey::from_der(&der).ok())
        {
            keys.push(key);
        }
        pos = end + END.len();
    }
    keys
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    let first = *needle.first()?;
    let mut at = from;
    while let Some(rel) = hay.get(at..)?.iter().position(|&b| b == first) {
        let cand = at + rel;
        if hay.get(cand..cand + needle.len()) == Some(needle) {
            return Some(cand);
        }
        at = cand + 1;
    }
    None
}

// ------------------------------------------------------------------- BHD5

/// Hash of an archive path: `h = h * 0x85 + c` over the lower-cased path,
/// which must start with `/`.
pub fn path_hash(path: &str) -> u64 {
    path.to_ascii_lowercase()
        .bytes()
        .fold(0u64, |h, c| h.wrapping_mul(0x85).wrapping_add(c as u64))
}

fn normalize_path(path: &str) -> String {
    if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    }
}

/// Where one file lives inside a BDT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryLocation {
    /// Offset in the BDT.
    pub offset: u64,
    /// Stored (padded) size.
    pub padded_size: u32,
    /// Real size, 0 when unknown.
    pub unpadded_size: u32,
    /// Offset in the BHD of the AES key record, 0 or negative if unencrypted.
    pub aes_offset: i64,
}

/// A decrypted, parsed BHD5 index.
#[derive(Debug)]
pub struct Bhd5 {
    entries: HashMap<u64, EntryLocation>,
    raw: Vec<u8>,
}

const BHD_MAGIC: &[u8; 4] = b"BHD5";
const FILE_HEADER_SIZE: usize = 0x28;

impl Bhd5 {
    /// Parses a decrypted BHD5 image.
    pub fn parse(raw: Vec<u8>) -> Result<Self, ArchiveError> {
        let err = || bad("BHD5", "truncated header");
        if raw.get(..4) != Some(BHD_MAGIC) {
            return Err(bad("BHD5", "bad magic"));
        }
        let bucket_count = le_i32(&raw, 0x10).ok_or_else(err)?;
        let bucket_off = le_i32(&raw, 0x14).ok_or_else(err)?;
        let mut entries = HashMap::new();
        for b in 0..usize::try_from(bucket_count).map_err(|_| err())? {
            let at = usize::try_from(bucket_off).map_err(|_| err())? + b * 8;
            let count = le_i32(&raw, at).ok_or_else(err)?;
            let off = le_i32(&raw, at + 4).ok_or_else(err)?;
            let off = usize::try_from(off).map_err(|_| err())?;
            for f in 0..usize::try_from(count).map_err(|_| err())? {
                let h = off + f * FILE_HEADER_SIZE;
                let hash = le_u64(&raw, h).ok_or_else(err)?;
                let loc = EntryLocation {
                    padded_size: le_i32(&raw, h + 8).ok_or_else(err)? as u32,
                    unpadded_size: le_i32(&raw, h + 12).ok_or_else(err)? as u32,
                    offset: le_u64(&raw, h + 16).ok_or_else(err)?,
                    aes_offset: le_i64(&raw, h + 32).ok_or_else(err)?,
                };
                entries.insert(hash, loc);
            }
        }
        Ok(Self { entries, raw })
    }

    /// Location of the file with this path hash.
    pub fn locate(&self, hash: u64) -> Option<EntryLocation> {
        self.entries.get(&hash).copied()
    }

    /// Number of indexed files.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the index has no files.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Decrypts `data` (the stored bytes of `loc`) in place with the AES key
    /// and ranges recorded in the BHD, if any.
    fn decrypt_entry(&self, loc: &EntryLocation, data: &mut [u8]) -> Result<(), ArchiveError> {
        let err = || bad("BHD5", "truncated AES record");
        if loc.aes_offset <= 0 {
            return Ok(());
        }
        let at = loc.aes_offset as usize;
        let key: [u8; 16] = slice(&self.raw, at, 16)
            .ok_or_else(err)?
            .try_into()
            .map_err(|_| err())?;
        let ranges = le_i32(&self.raw, at + 16).ok_or_else(err)?;
        for r in 0..usize::try_from(ranges).map_err(|_| err())? {
            let start = le_i64(&self.raw, at + 20 + r * 16).ok_or_else(err)?;
            let end = le_i64(&self.raw, at + 28 + r * 16).ok_or_else(err)?;
            if start < 0 || end <= start {
                continue;
            }
            let (start, end) = (start as usize, (end as usize).min(data.len()));
            if start >= end {
                continue;
            }
            let len = (end - start) / 16 * 16;
            let region = data
                .get_mut(start..start + len)
                .ok_or_else(|| bad("BDT", "AES range outside entry"))?;
            ecb::Decryptor::<Aes128>::new(&key.into())
                .decrypt_padded_mut::<NoPadding>(region)
                .map_err(|_| bad("BDT", "AES decrypt failed"))?;
        }
        Ok(())
    }
}

/// Decrypts a BHD file with the first key that yields the BHD5 magic. A header
/// that is already plain is returned as is.
pub fn decrypt_bhd(raw: &[u8], keys: &[RsaPublicKey]) -> Option<Vec<u8>> {
    if raw.get(..4) == Some(BHD_MAGIC) {
        return Some(raw.to_vec());
    }
    keys.iter().find_map(|key| {
        let size = key.block_len();
        let head = key.decrypt_blocks(raw.get(..size)?);
        (head.get(..4) == Some(BHD_MAGIC)).then(|| key.decrypt_blocks(raw))
    })
}

/// The game's `.bhd`/`.bdt` pairs, indexed and ready to serve files.
#[derive(Debug)]
pub struct GameArchives {
    sources: Vec<(Bhd5, PathBuf)>,
}

const ARCHIVE_STEMS: [&str; 7] = [
    "data0",
    "data1",
    "data2",
    "data3",
    "dlc01",
    "sd/sd",
    "sd/sd_dlc01",
];

impl GameArchives {
    /// Opens every archive under the `Game` folder, using the RSA keys from
    /// `nightreign.exe`. Pairs that are absent are skipped.
    pub fn open(game_dir: &Path) -> Result<Self, ArchiveError> {
        let read = |p: &Path| {
            std::fs::read(p).map_err(|source| ArchiveError::Io {
                path: p.to_owned(),
                source,
            })
        };
        let exe = game_dir.join("nightreign.exe");
        let keys = extract_rsa_keys(&read(&exe)?);
        if keys.is_empty() {
            return Err(ArchiveError::NoKeys(exe));
        }
        let mut sources = Vec::new();
        for stem in ARCHIVE_STEMS {
            let bhd = game_dir.join(format!("{stem}.bhd"));
            let bdt = game_dir.join(format!("{stem}.bdt"));
            if !bhd.is_file() || !bdt.is_file() {
                continue;
            }
            let plain = decrypt_bhd(&read(&bhd)?, &keys).ok_or(ArchiveError::BhdKey(bhd))?;
            sources.push((Bhd5::parse(plain)?, bdt));
        }
        Ok(Self { sources })
    }

    /// Reads and decrypts one file (still DCX-compressed if it was stored so).
    pub fn read(&self, path: &str) -> Result<Vec<u8>, ArchiveError> {
        let path = normalize_path(path);
        let hash = path_hash(&path);
        let (bhd, bdt) = self
            .sources
            .iter()
            .find_map(|(bhd, bdt)| bhd.locate(hash).map(|_| (bhd, bdt)))
            .ok_or_else(|| ArchiveError::NotFound(path.clone()))?;
        let loc = bhd.locate(hash).expect("located above");
        let io = |source| ArchiveError::Io {
            path: bdt.clone(),
            source,
        };
        let mut file = File::open(bdt).map_err(io)?;
        file.seek(SeekFrom::Start(loc.offset)).map_err(io)?;
        let mut data = vec![0u8; loc.padded_size as usize];
        file.read_exact(&mut data).map_err(io)?;
        bhd.decrypt_entry(&loc, &mut data)?;
        if loc.unpadded_size > 0 {
            data.truncate(loc.unpadded_size as usize);
        }
        Ok(data)
    }
}

// -------------------------------------------------------------------- DCX

/// Whether `data` starts with a DCX header.
pub fn is_dcx(data: &[u8]) -> bool {
    data.get(..4) == Some(b"DCX\0")
}

/// Decompresses a DCX container (Kraken or zstd payload).
pub fn decompress_dcx(data: &[u8]) -> Result<Vec<u8>, ArchiveError> {
    const PAYLOAD: usize = 0x4c;
    let err = || bad("DCX", "truncated header");
    if !is_dcx(data) {
        return Err(bad("DCX", "bad magic"));
    }
    let out_len = be_u32(data, 0x1c).ok_or_else(err)? as usize;
    let in_len = be_u32(data, 0x20).ok_or_else(err)? as usize;
    let payload = slice(data, PAYLOAD, in_len).ok_or_else(|| bad("DCX", "payload truncated"))?;
    match slice(data, 0x28, 4).ok_or_else(err)? {
        b"KRAK" => {
            let mut out = vec![0u8; out_len];
            let n = oozextract::Extractor::new()
                .read_from_slice(payload, &mut out)
                .map_err(|e| bad("DCX", format!("Kraken: {e:?}")))?;
            if n != out_len {
                return Err(bad(
                    "DCX",
                    format!("Kraken produced {n} of {out_len} bytes"),
                ));
            }
            Ok(out)
        }
        b"ZSTD" => {
            zstd::bulk::decompress(payload, out_len).map_err(|e| bad("DCX", format!("zstd: {e}")))
        }
        other => Err(bad("DCX", format!("unsupported codec {other:?}"))),
    }
}

// ------------------------------------------------------------------- BND4

/// One file inside a BND4 binder.
#[derive(Debug, Clone)]
pub struct Bnd4Entry {
    /// Entry id (0 when the binder stores none).
    pub id: i32,
    /// Entry name, empty when the binder stores none.
    pub name: String,
    /// File bytes.
    pub data: Vec<u8>,
}

/// Parses a decompressed BND4 binder (uncompressed entries only).
pub fn read_bnd4(data: &[u8]) -> Result<Vec<Bnd4Entry>, ArchiveError> {
    let err = || bad("BND4", "truncated");
    if data.get(..4) != Some(b"BND4") {
        return Err(bad("BND4", "bad magic"));
    }
    let count = usize::try_from(le_i32(data, 0x0c).ok_or_else(err)?).map_err(|_| err())?;
    let header_size = le_i64(data, 0x10).ok_or_else(err)? as usize;
    let entry_size = le_i64(data, 0x20).ok_or_else(err)? as usize;
    let unicode = *data.get(0x30).ok_or_else(err)? != 0;
    let format = *data.get(0x31).ok_or_else(err)?;
    let (has_ids, has_names) = (format & 0x40 != 0, format & 0x14 != 0);
    let (long_offsets, compressed) = (format & 0x08 != 0, format & 0x20 != 0);

    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let at = header_size + i * entry_size;
        let mut p = at + 8;
        let size = le_i64(data, p).ok_or_else(err)? as usize;
        p += 8;
        if compressed {
            p += 8;
        }
        let offset = if long_offsets {
            let v = le_i64(data, p).ok_or_else(err)?;
            p += 8;
            v as usize
        } else {
            let v = le_i32(data, p).ok_or_else(err)?;
            p += 4;
            v as usize
        };
        let id = if has_ids {
            let v = le_i32(data, p).ok_or_else(err)?;
            p += 4;
            v
        } else {
            0
        };
        let name = if has_names {
            read_name(data, le_i32(data, p).ok_or_else(err)? as usize, unicode)?
        } else {
            String::new()
        };
        let bytes = slice(data, offset, size).ok_or_else(err)?;
        entries.push(Bnd4Entry {
            id,
            name,
            data: bytes.to_vec(),
        });
    }
    Ok(entries)
}

fn read_name(data: &[u8], at: usize, unicode: bool) -> Result<String, ArchiveError> {
    let tail = data.get(at..).ok_or_else(|| bad("BND4", "name offset"))?;
    if unicode {
        let units: Vec<u16> = tail
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&u| u != 0)
            .collect();
        Ok(String::from_utf16_lossy(&units))
    } else {
        let bytes: Vec<u8> = tail.iter().copied().take_while(|&b| b != 0).collect();
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_matches_recurrence() {
        assert_eq!(path_hash("/a"), path_hash("/A"));
        assert_eq!(path_hash("/a"), 0x2f * 0x85 + 0x61);
    }

    #[test]
    fn base64_and_der_roundtrip() {
        // SEQUENCE { INTEGER 0x00ff0101 (n = 0xff0101), INTEGER 3 }
        let der = [
            0x30, 0x09, 0x02, 0x04, 0x00, 0xff, 0x01, 0x01, 0x02, 0x01, 0x03,
        ];
        let key = RsaPublicKey::from_der(&der).unwrap();
        assert_eq!(key.block_len(), 3);
        assert_eq!(key.e, BigUint::from(3u8));
        let text = b"MAkCBAD/AQECAQM=";
        assert_eq!(base64_decode(text).unwrap(), der);
        let mut exe = b"junk".to_vec();
        exe.extend_from_slice(b"-----BEGIN RSA PUBLIC KEY-----\r\n");
        exe.extend_from_slice(text);
        exe.extend_from_slice(b"\n-----END RSA PUBLIC KEY-----\0tail");
        assert_eq!(extract_rsa_keys(&exe), vec![key]);
    }

    #[test]
    fn rsa_block_decrypt_drops_first_byte() {
        // n = 3233 (61*53), e = 17, d = 2753: public op on c gives m^e.
        let der = [0x30, 0x07, 0x02, 0x02, 0x0c, 0xa1, 0x02, 0x01, 0x11];
        let key = RsaPublicKey::from_der(&der).unwrap();
        assert_eq!(key.block_len(), 2);
        // Block [0x00, 0x02] decrypts to 2^17 mod 3233 (two bytes, first dropped).
        let expected = (BigUint::from(2u8).modpow(&BigUint::from(17u8), &BigUint::from(3233u32)))
            .to_bytes_be();
        let out = key.decrypt_blocks(&[0x00, 0x02]);
        assert_eq!(out, expected[expected.len() - 1..].to_vec());
    }

    fn synthetic_bhd(aes_key: Option<[u8; 16]>) -> Vec<u8> {
        let mut raw = vec![0u8; 0x100];
        raw[..4].copy_from_slice(b"BHD5");
        raw[0x10..0x14].copy_from_slice(&1i32.to_le_bytes());
        raw[0x14..0x18].copy_from_slice(&0x20i32.to_le_bytes());
        raw[0x20..0x24].copy_from_slice(&1i32.to_le_bytes());
        raw[0x24..0x28].copy_from_slice(&0x40i32.to_le_bytes());
        let h = 0x40;
        raw[h..h + 8].copy_from_slice(&path_hash("/x").to_le_bytes());
        raw[h + 8..h + 12].copy_from_slice(&32i32.to_le_bytes());
        raw[h + 12..h + 16].copy_from_slice(&20i32.to_le_bytes());
        raw[h + 16..h + 24].copy_from_slice(&8u64.to_le_bytes());
        let aes = if aes_key.is_some() { 0x80i64 } else { 0 };
        raw[h + 32..h + 40].copy_from_slice(&aes.to_le_bytes());
        if let Some(k) = aes_key {
            raw[0x80..0x90].copy_from_slice(&k);
            raw[0x90..0x94].copy_from_slice(&1i32.to_le_bytes());
            raw[0x94..0x9c].copy_from_slice(&0i64.to_le_bytes());
            raw[0x9c..0xa4].copy_from_slice(&20i64.to_le_bytes());
        }
        raw
    }

    #[test]
    fn bhd_indexes_and_decrypts_ranges() {
        use aes::cipher::BlockEncryptMut;
        let key = [7u8; 16];
        let bhd = Bhd5::parse(synthetic_bhd(Some(key))).unwrap();
        assert_eq!(bhd.len(), 1);
        let loc = bhd.locate(path_hash("/x")).unwrap();
        assert_eq!(
            (loc.offset, loc.padded_size, loc.unpadded_size),
            (8, 32, 20)
        );

        let plain: Vec<u8> = (0..32).collect();
        let mut stored = plain.clone();
        // Range 0..20 is truncated to 16 bytes; the rest stays clear.
        ecb::Encryptor::<Aes128>::new(&key.into())
            .encrypt_padded_mut::<NoPadding>(&mut stored[..16], 16)
            .unwrap();
        assert_ne!(stored[..16], plain[..16]);
        bhd.decrypt_entry(&loc, &mut stored).unwrap();
        assert_eq!(stored, plain);
    }

    #[test]
    fn bhd_decrypt_passthrough_and_wrong_key() {
        let raw = synthetic_bhd(None);
        assert_eq!(decrypt_bhd(&raw, &[]).unwrap(), raw);
        assert!(decrypt_bhd(&[0u8; 512], &[]).is_none());
    }

    #[test]
    fn dcx_zstd_roundtrip() {
        let payload = b"hello hello hello hello";
        let comp = zstd::bulk::compress(payload, 3).unwrap();
        let mut dcx = vec![0u8; 0x4c];
        dcx[..4].copy_from_slice(b"DCX\0");
        dcx[0x1c..0x20].copy_from_slice(&(payload.len() as u32).to_be_bytes());
        dcx[0x20..0x24].copy_from_slice(&(comp.len() as u32).to_be_bytes());
        dcx[0x28..0x2c].copy_from_slice(b"ZSTD");
        dcx.extend_from_slice(&comp);
        assert_eq!(decompress_dcx(&dcx).unwrap(), payload);
        assert!(decompress_dcx(&dcx[..0x50]).is_err());
    }

    #[test]
    fn bnd4_reads_ids_and_names() {
        // Two entries, entry size 36, ids + UTF-16 names, 32-bit offsets.
        let mut b = vec![0u8; 0x40 + 2 * 36];
        b[..4].copy_from_slice(b"BND4");
        b[0x0c..0x10].copy_from_slice(&2i32.to_le_bytes());
        b[0x10..0x18].copy_from_slice(&0x40i64.to_le_bytes());
        b[0x20..0x28].copy_from_slice(&36i64.to_le_bytes());
        b[0x30] = 1;
        b[0x31] = 0x74; // names, compression field, ids; 32-bit offsets
        let name_at = b.len();
        for n in ["A.fmg", "B.fmg"] {
            for u in n.encode_utf16() {
                b.extend_from_slice(&u.to_le_bytes());
            }
            b.extend_from_slice(&[0, 0]);
        }
        let b_name = name_at + 12;
        let data_at = b.len();
        b.extend_from_slice(b"onetwo!!");
        for (i, (id, off, len, name)) in
            [(10i32, data_at, 3, name_at), (20, data_at + 3, 5, b_name)]
                .into_iter()
                .enumerate()
        {
            let e = 0x40 + i * 36;
            b[e + 8..e + 16].copy_from_slice(&(len as i64).to_le_bytes());
            b[e + 24..e + 28].copy_from_slice(&(off as i32).to_le_bytes());
            b[e + 28..e + 32].copy_from_slice(&id.to_le_bytes());
            b[e + 32..e + 36].copy_from_slice(&(name as i32).to_le_bytes());
        }
        let entries = read_bnd4(&b).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!((entries[0].id, entries[0].name.as_str()), (10, "A.fmg"));
        assert_eq!(entries[0].data, b"one");
        assert_eq!((entries[1].id, entries[1].name.as_str()), (20, "B.fmg"));
        assert_eq!(entries[1].data, b"two!!");
    }

    #[test]
    fn real_install_serves_item_bundle() {
        let Ok(dir) = std::env::var("NR_GAME_DIR") else {
            return;
        };
        let archives = GameArchives::open(Path::new(&dir)).unwrap();
        let raw = archives.read("/msg/engus/item_dlc01.msgbnd.dcx").unwrap();
        let bnd = read_bnd4(&decompress_dcx(&raw).unwrap()).unwrap();
        assert!(bnd.iter().any(|e| e.name.contains("AntiqueName")));
        let missing = archives.read("/msg/engus/nope.msgbnd.dcx").unwrap_err();
        assert!(missing.to_string().contains("/msg/engus/nope.msgbnd.dcx"));
    }
}
