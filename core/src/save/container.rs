//! BND4 save container: AES-128-CBC entries with an MD5 checksum (ADR 0002).
//!
//! [`Container::from_bytes`] decrypts every entry. [`Container::to_bytes`]
//! re-encrypts only entries obtained through [`Container::entry_mut`] (with
//! their original IV, checksum recomputed); every other byte is copied from
//! the input, so an unmodified container round-trips byte-exact.

use aes::Aes128;
use aes::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit, block_padding::NoPadding};

/// Public Nightreign save key.
const KEY: [u8; 16] = [
    0x18, 0xF6, 0x32, 0x66, 0x05, 0xBD, 0x17, 0x8A, 0x55, 0x24, 0x52, 0x3A, 0xC0, 0xA0, 0xC6, 0x09,
];
const HEADER_LEN: usize = 64;
const ENTRY_HEADER_LEN: usize = 32;
const ENTRY_MAGIC: [u8; 8] = [0x40, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF];
const IV_LEN: usize = 16;
/// Decrypted bytes after the checksummed region: 16 checksum + 12 padding.
const TRAILER_LEN: usize = 28;
const CHECKSUM_LEN: usize = 16;
/// Smallest decrypted entry: 4 prefix bytes plus the trailer.
const MIN_DECRYPTED_LEN: usize = 4 + TRAILER_LEN;

/// Errors raised while parsing a save container.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ContainerError {
    #[error("not a BND4 container")]
    NotBnd4,
    #[error("container truncated: need {needed} bytes, have {have}")]
    Truncated { needed: usize, have: usize },
    #[error("invalid entry count {0}")]
    BadEntryCount(i32),
    #[error("entry {index} has a bad header: {reason}")]
    BadEntryHeader { index: usize, reason: &'static str },
    #[error("entry {index} has an inconsistent size {size}")]
    BadEntrySize { index: usize, size: i32 },
    #[error("entry {index} data range {offset}..{end} lies outside the file ({len} bytes)")]
    EntryOutOfBounds {
        index: usize,
        offset: usize,
        end: usize,
        len: usize,
    },
    #[error("entry {index} ({name}) overlaps another entry")]
    EntryOverlap { index: usize, name: String },
}

#[derive(Debug, Clone)]
struct Entry {
    name: String,
    /// Offset of the entry's data (IV first) in the raw file.
    offset: usize,
    iv: [u8; IV_LEN],
    /// Decrypted payload (`size - 16` bytes).
    data: Vec<u8>,
    dirty: bool,
}

/// A decrypted BND4 save container.
#[derive(Debug, Clone)]
pub struct Container {
    raw: Vec<u8>,
    entries: Vec<Entry>,
}

fn le_i32(b: &[u8], at: usize) -> i32 {
    i32::from_le_bytes(b[at..at + 4].try_into().expect("4 bytes"))
}

impl Container {
    /// Parse and decrypt `bytes`.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, ContainerError> {
        if bytes.len() < 4 || &bytes[..4] != b"BND4" {
            return Err(ContainerError::NotBnd4);
        }
        if bytes.len() < HEADER_LEN {
            return Err(ContainerError::Truncated {
                needed: HEADER_LEN,
                have: bytes.len(),
            });
        }
        let count = le_i32(&bytes, 0x0c);
        if !(0..=4096).contains(&count) {
            return Err(ContainerError::BadEntryCount(count));
        }
        let count = count as usize;
        let table_end = HEADER_LEN + count * ENTRY_HEADER_LEN;
        if bytes.len() < table_end {
            return Err(ContainerError::Truncated {
                needed: table_end,
                have: bytes.len(),
            });
        }

        let mut entries = Vec::with_capacity(count);
        for index in 0..count {
            let h = HEADER_LEN + index * ENTRY_HEADER_LEN;
            if bytes[h..h + 8] != ENTRY_MAGIC {
                return Err(ContainerError::BadEntryHeader {
                    index,
                    reason: "bad entry magic",
                });
            }
            let size = le_i32(&bytes, h + 8);
            let offset = le_i32(&bytes, h + 0x10);
            let name_offset = le_i32(&bytes, h + 0x14);
            let min = (IV_LEN + MIN_DECRYPTED_LEN) as i32;
            if size < min || !(size as usize - IV_LEN).is_multiple_of(16) {
                return Err(ContainerError::BadEntrySize { index, size });
            }
            if offset < 0 || name_offset < 0 {
                return Err(ContainerError::BadEntryHeader {
                    index,
                    reason: "negative offset",
                });
            }
            let (size, offset) = (size as usize, offset as usize);
            let end = offset + size;
            if end > bytes.len() {
                return Err(ContainerError::EntryOutOfBounds {
                    index,
                    offset,
                    end,
                    len: bytes.len(),
                });
            }
            let name =
                read_name(&bytes, name_offset as usize).ok_or(ContainerError::BadEntryHeader {
                    index,
                    reason: "name outside the file",
                })?;
            let iv: [u8; IV_LEN] = bytes[offset..offset + IV_LEN].try_into().expect("16 bytes");
            let mut data = bytes[offset + IV_LEN..end].to_vec();
            cbc::Decryptor::<Aes128>::new(&KEY.into(), &iv.into())
                .decrypt_padded_mut::<NoPadding>(&mut data)
                .expect("length is a multiple of the block size");
            entries.push(Entry {
                name,
                offset,
                iv,
                data,
                dirty: false,
            });
        }

        let mut spans: Vec<(usize, usize, usize)> = entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e.offset, e.offset + IV_LEN + e.data.len(), i))
            .collect();
        spans.sort_unstable();
        for w in spans.windows(2) {
            if w[1].0 < w[0].1 {
                let index = w[1].2;
                return Err(ContainerError::EntryOverlap {
                    index,
                    name: entries[index].name.clone(),
                });
            }
        }

        Ok(Self {
            raw: bytes,
            entries,
        })
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Decrypted bytes of entry `index` (including checksum and padding).
    pub fn entry(&self, index: usize) -> Option<&[u8]> {
        self.entries.get(index).map(|e| e.data.as_slice())
    }

    /// Iterator over all decrypted entries.
    pub fn entries(&self) -> impl ExactSizeIterator<Item = &[u8]> {
        self.entries.iter().map(|e| e.data.as_slice())
    }

    /// Entry name from the BND4 name table (e.g. `USER_DATA000`).
    pub fn entry_name(&self, index: usize) -> Option<&str> {
        self.entries.get(index).map(|e| e.name.as_str())
    }

    /// Mutable decrypted bytes; marks the entry dirty so [`Self::to_bytes`]
    /// recomputes its checksum and re-encrypts it. The length is fixed.
    pub fn entry_mut(&mut self, index: usize) -> Option<&mut [u8]> {
        let e = self.entries.get_mut(index)?;
        e.dirty = true;
        Some(e.data.as_mut_slice())
    }

    /// Indices of entries whose stored checksum does not match their content.
    pub fn verify_checksums(&self) -> Vec<usize> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                let n = e.data.len();
                md5(&e.data[4..n - TRAILER_LEN]) != e.data[n - TRAILER_LEN..n - 12]
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// Serialise. Dirty entries get a fresh checksum and are re-encrypted with
    /// their original IV; all other bytes are copied from the input.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = self.raw.clone();
        for e in self.entries.iter().filter(|e| e.dirty) {
            let mut data = e.data.clone();
            let n = data.len();
            let sum = md5(&data[4..n - TRAILER_LEN]);
            data[n - TRAILER_LEN..n - TRAILER_LEN + CHECKSUM_LEN].copy_from_slice(&sum);
            let enc = cbc::Encryptor::<Aes128>::new(&KEY.into(), &e.iv.into());
            enc.encrypt_padded_mut::<NoPadding>(&mut data, n)
                .expect("length is a multiple of the block size");
            let start = e.offset + IV_LEN;
            out[start..start + n].copy_from_slice(&data);
        }
        out
    }
}

fn read_name(bytes: &[u8], at: usize) -> Option<String> {
    let mut units = Vec::new();
    let mut p = at;
    loop {
        let pair = bytes.get(p..p + 2)?;
        let u = u16::from_le_bytes([pair[0], pair[1]]);
        if u == 0 {
            break;
        }
        units.push(u);
        p += 2;
    }
    Some(String::from_utf16_lossy(&units))
}

/// MD5 (RFC 1321); the save format's checksum.
fn md5(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let k: Vec<u32> = (0..64)
        .map(|i| ((i as f64 + 1.0).sin().abs() * 4294967296.0) as u32)
        .collect();
    let mut st: [u32; 4] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476];

    let mut tail = data[data.len() - data.len() % 64..].to_vec();
    tail.push(0x80);
    while tail.len() % 64 != 56 {
        tail.push(0);
    }
    tail.extend_from_slice(&((data.len() as u64).wrapping_mul(8)).to_le_bytes());

    let full = &data[..data.len() - data.len() % 64];
    for chunk in full.chunks_exact(64).chain(tail.chunks_exact(64)) {
        let m: Vec<u32> = chunk
            .chunks_exact(4)
            .map(|w| u32::from_le_bytes(w.try_into().expect("4 bytes")))
            .collect();
        let [mut a, mut b, mut c, mut d] = st;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        st[0] = st[0].wrapping_add(a);
        st[1] = st[1].wrapping_add(b);
        st[2] = st[2].wrapping_add(c);
        st[3] = st[3].wrapping_add(d);
    }
    let mut out = [0u8; 16];
    for (i, v) in st.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn md5_vectors() {
        assert_eq!(hex(&md5(b"")), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(hex(&md5(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
        let long = vec![b'a'; 1000];
        assert_eq!(hex(&md5(&long)), "cabe45dcc9ae5b66ba86600cca6b8ba8");
    }

    /// Build a container: each entry gets `len` decrypted bytes with a valid
    /// checksum and a distinct IV.
    fn synthetic(lens: &[usize]) -> Vec<u8> {
        let n = lens.len();
        let names_at = HEADER_LEN + n * ENTRY_HEADER_LEN;
        let name_len = 2 * 13; // "USER_DATA00x" + NUL
        let mut data_at = names_at + n * name_len;
        let mut out = vec![0u8; data_at];
        out[..4].copy_from_slice(b"BND4");
        out[0x0c..0x10].copy_from_slice(&(n as i32).to_le_bytes());
        for (i, &len) in lens.iter().enumerate() {
            let mut dec: Vec<u8> = (0..len).map(|j| (i * 31 + j * 7) as u8).collect();
            let sum = md5(&dec[4..len - TRAILER_LEN]);
            dec[len - TRAILER_LEN..len - 12].copy_from_slice(&sum);
            let iv: [u8; 16] = std::array::from_fn(|j| (i * 16 + j + 1) as u8);
            cbc::Encryptor::<Aes128>::new(&KEY.into(), &iv.into())
                .encrypt_padded_mut::<NoPadding>(&mut dec, len)
                .unwrap();
            let h = HEADER_LEN + i * ENTRY_HEADER_LEN;
            out[h..h + 8].copy_from_slice(&ENTRY_MAGIC);
            out[h + 8..h + 12].copy_from_slice(&((len + 16) as i32).to_le_bytes());
            out[h + 0x10..h + 0x14].copy_from_slice(&(data_at as i32).to_le_bytes());
            let no = names_at + i * name_len;
            out[h + 0x14..h + 0x18].copy_from_slice(&(no as i32).to_le_bytes());
            let name = format!("USER_DATA{i:03}");
            for (k, u) in name.encode_utf16().enumerate().take(12) {
                out[no + 2 * k..no + 2 * k + 2].copy_from_slice(&u.to_le_bytes());
            }
            out.extend_from_slice(&iv);
            out.extend_from_slice(&dec);
            data_at += 16 + len;
        }
        out
    }

    #[test]
    fn untouched_round_trip_is_byte_exact() {
        let raw = synthetic(&[64, 128, 48]);
        let c = Container::from_bytes(raw.clone()).unwrap();
        assert_eq!(c.len(), 3);
        assert_eq!(c.entry_name(1), Some("USER_DATA001"));
        assert!(c.verify_checksums().is_empty());
        assert_eq!(c.to_bytes(), raw);
    }

    #[test]
    fn mutation_changes_only_that_entry_and_fixes_checksum() {
        let raw = synthetic(&[64, 128, 48]);
        let mut c = Container::from_bytes(raw.clone()).unwrap();
        c.entry_mut(1).unwrap()[10] ^= 0xFF;
        // Stale checksum is reported before serialisation is irrelevant; after:
        let out = c.to_bytes();
        let c2 = Container::from_bytes(out.clone()).unwrap();
        assert!(c2.verify_checksums().is_empty());
        assert_eq!(c2.entry(1).unwrap()[10], c.entry(1).unwrap()[10]);
        assert_eq!(
            c2.entry(0),
            Container::from_bytes(raw.clone()).unwrap().entry(0)
        );
        let before = Container::from_bytes(raw.clone()).unwrap();
        let off1 = before.entries[1].offset;
        let end1 = off1 + 16 + 128;
        assert_eq!(out[..off1], raw[..off1]);
        assert_eq!(out[end1..], raw[end1..]);
        assert_eq!(out[off1..off1 + 16], raw[off1..off1 + 16], "IV kept");
        assert_ne!(out[off1 + 16..end1], raw[off1 + 16..end1]);
    }

    #[test]
    fn detects_bad_checksum() {
        let mut c = Container::from_bytes(synthetic(&[64, 64])).unwrap();
        c.entries[1].data[5] ^= 1;
        assert_eq!(c.verify_checksums(), vec![1]);
    }

    #[test]
    fn rejects_bad_input_without_panic() {
        assert_eq!(
            Container::from_bytes(vec![]).unwrap_err(),
            ContainerError::NotBnd4
        );
        assert_eq!(
            Container::from_bytes(b"XXXX0000".to_vec()).unwrap_err(),
            ContainerError::NotBnd4
        );
        assert!(matches!(
            Container::from_bytes(b"BND4".to_vec()).unwrap_err(),
            ContainerError::Truncated { .. }
        ));
        let raw = synthetic(&[64, 64]);
        // Every truncation must be an error, never a panic.
        for cut in 0..raw.len() {
            assert!(
                Container::from_bytes(raw[..cut].to_vec()).is_err(),
                "cut {cut}"
            );
        }
        let mut bad = raw.clone();
        bad[HEADER_LEN] = 0;
        assert!(matches!(
            Container::from_bytes(bad).unwrap_err(),
            ContainerError::BadEntryHeader { index: 0, .. }
        ));
        let mut bad = raw.clone();
        bad[HEADER_LEN + 8..HEADER_LEN + 12].copy_from_slice(&81i32.to_le_bytes());
        assert!(matches!(
            Container::from_bytes(bad).unwrap_err(),
            ContainerError::BadEntrySize { index: 0, size: 81 }
        ));
        let mut bad = raw;
        bad[0x0c..0x10].copy_from_slice(&(-1i32).to_le_bytes());
        assert_eq!(
            Container::from_bytes(bad).unwrap_err(),
            ContainerError::BadEntryCount(-1)
        );
    }

    #[test]
    fn real_save_round_trips_and_verifies() {
        let Some(path) = std::env::var_os("NR_SAVE") else {
            return;
        };
        let raw = std::fs::read(path).unwrap();
        let mut c = Container::from_bytes(raw.clone()).unwrap();
        assert_eq!(c.len(), 14);
        assert!(c.verify_checksums().is_empty());
        assert_eq!(c.to_bytes(), raw);
        // Re-sealing an entry without changing it must also be byte-exact.
        c.entry_mut(0).unwrap();
        assert_eq!(c.to_bytes(), raw);
    }
}
