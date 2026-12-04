//! Signature layer: byte-pattern scanning over the game image with a mandatory
//! uniqueness check, RTTI vtable lookup, and the game-build gate (ADR 0007).
//!
//! Everything here is pure (no OS calls) and works on a byte slice holding the
//! PE image, either as it sits on disk ([`Image::from_file`]) or as mapped in a
//! process ([`Image::from_memory`]). The mod only trusts a signature when it
//! matches exactly once ([`find_unique`]) and only runs on a build listed in
//! [`KNOWN_BUILDS`] ([`verify_build`]); anything else is a refusal, never a guess.
//!
//! Patterns are IDA style: hex bytes separated by spaces, `??` (or `?`) for a
//! wildcard byte, e.g. `48 8B 05 ?? ?? ?? ??`. Only executable sections are
//! scanned and a match never spans two sections.

use memchr::memmem;
use sha2::{Digest, Sha256};
use thiserror::Error;

// ---------------------------------------------------------------------------
// PE image
// ---------------------------------------------------------------------------

const SCN_MEM_EXECUTE: u32 = 0x2000_0000;
const MACHINE_AMD64: u16 = 0x8664;
const OPT_MAGIC_PE32_PLUS: u16 = 0x20B;
const DIR_RESOURCE: usize = 2;
const RT_VERSION: u32 = 16;
const FIXED_FILE_INFO_SIGNATURE: u32 = 0xFEEF_04BD;

/// A malformed or unsupported PE image.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum PeError {
    /// Missing or invalid DOS/NT signature.
    #[error("not a PE image")]
    NotPe,
    /// Valid PE but not 64-bit x86-64.
    #[error("unsupported PE: {0}")]
    Unsupported(&'static str),
    /// A header or a section extends past the end of the data.
    #[error("truncated PE image")]
    Truncated,
}

/// How the bytes of an [`Image`] are laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// The file as stored on disk: section data at `PointerToRawData`.
    File,
    /// The image as mapped by the loader: section data at its RVA.
    Memory,
}

/// One section header, reduced to what scanning needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// Section name (NUL-trimmed).
    pub name: String,
    /// Virtual address relative to the image base.
    pub rva: u32,
    /// Size in memory.
    pub virtual_size: u32,
    /// File offset of the raw data.
    pub raw_ptr: u32,
    /// Size of the raw data in the file.
    pub raw_size: u32,
    /// `IMAGE_SCN_*` flags.
    pub characteristics: u32,
}

impl Section {
    /// True if the section is mapped executable.
    pub fn is_executable(&self) -> bool {
        self.characteristics & SCN_MEM_EXECUTE != 0
    }
}

/// A parsed PE image borrowing its bytes.
#[derive(Debug)]
pub struct Image<'a> {
    data: &'a [u8],
    layout: Layout,
    base: u64,
    size_of_image: u32,
    sections: Vec<Section>,
    /// Resource directory (rva, size).
    resource_dir: (u32, u32),
}

fn rd_u16(d: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        d.get(o..o.checked_add(2)?)?.try_into().ok()?,
    ))
}
fn rd_u32(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        d.get(o..o.checked_add(4)?)?.try_into().ok()?,
    ))
}
fn rd_u64(d: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        d.get(o..o.checked_add(8)?)?.try_into().ok()?,
    ))
}

impl<'a> Image<'a> {
    /// Parse a PE file as stored on disk. `base` is the preferred image base.
    pub fn from_file(data: &'a [u8]) -> Result<Self, PeError> {
        Self::parse(data, Layout::File, None)
    }

    /// Parse an image mapped at `base` (the loaded module address). Absolute
    /// pointers inside the image (RTTI) are relative to this base.
    pub fn from_memory(data: &'a [u8], base: u64) -> Result<Self, PeError> {
        Self::parse(data, Layout::Memory, Some(base))
    }

    fn parse(data: &'a [u8], layout: Layout, base: Option<u64>) -> Result<Self, PeError> {
        if data.get(..2) != Some(b"MZ") {
            return Err(PeError::NotPe);
        }
        let pe = rd_u32(data, 0x3C).ok_or(PeError::Truncated)? as usize;
        if data.get(pe..pe.saturating_add(4)) != Some(b"PE\0\0") {
            return Err(PeError::NotPe);
        }
        let machine = rd_u16(data, pe + 4).ok_or(PeError::Truncated)?;
        if machine != MACHINE_AMD64 {
            return Err(PeError::Unsupported("not x86-64"));
        }
        let nsec = rd_u16(data, pe + 6).ok_or(PeError::Truncated)? as usize;
        let opt_size = rd_u16(data, pe + 20).ok_or(PeError::Truncated)? as usize;
        let opt = pe + 24;
        if rd_u16(data, opt).ok_or(PeError::Truncated)? != OPT_MAGIC_PE32_PLUS {
            return Err(PeError::Unsupported("not PE32+"));
        }
        let file_base = rd_u64(data, opt + 24).ok_or(PeError::Truncated)?;
        let size_of_image = rd_u32(data, opt + 56).ok_or(PeError::Truncated)?;
        let ndirs = rd_u32(data, opt + 108).ok_or(PeError::Truncated)? as usize;
        let resource_dir = if ndirs > DIR_RESOURCE {
            let o = opt + 112 + DIR_RESOURCE * 8;
            (
                rd_u32(data, o).ok_or(PeError::Truncated)?,
                rd_u32(data, o + 4).ok_or(PeError::Truncated)?,
            )
        } else {
            (0, 0)
        };
        let mut sections = Vec::with_capacity(nsec);
        for i in 0..nsec {
            let o = opt + opt_size + i * 40;
            let raw_name = data.get(o..o + 8).ok_or(PeError::Truncated)?;
            let end = raw_name.iter().position(|&b| b == 0).unwrap_or(8);
            let s = Section {
                name: String::from_utf8_lossy(&raw_name[..end]).into_owned(),
                virtual_size: rd_u32(data, o + 8).ok_or(PeError::Truncated)?,
                rva: rd_u32(data, o + 12).ok_or(PeError::Truncated)?,
                raw_size: rd_u32(data, o + 16).ok_or(PeError::Truncated)?,
                raw_ptr: rd_u32(data, o + 20).ok_or(PeError::Truncated)?,
                characteristics: rd_u32(data, o + 36).ok_or(PeError::Truncated)?,
            };
            sections.push(s);
        }
        let image = Image {
            data,
            layout,
            base: base.unwrap_or(file_base),
            size_of_image,
            sections,
            resource_dir,
        };
        for i in 0..image.sections.len() {
            if image.section_bytes_checked(i).is_none() {
                return Err(PeError::Truncated);
            }
        }
        Ok(image)
    }

    /// Layout of the underlying bytes.
    pub fn layout(&self) -> Layout {
        self.layout
    }

    /// Image base the absolute pointers are relative to.
    pub fn base(&self) -> u64 {
        self.base
    }

    /// `SizeOfImage` from the optional header.
    pub fn size_of_image(&self) -> u32 {
        self.size_of_image
    }

    /// The section headers in table order.
    pub fn sections(&self) -> &[Section] {
        &self.sections
    }

    /// All bytes backing the image (the whole file or the whole mapping).
    pub fn data(&self) -> &'a [u8] {
        self.data
    }

    /// RVA of the first byte of section `i`'s data and its readable bytes.
    fn section_bytes_checked(&self, i: usize) -> Option<&'a [u8]> {
        let s = &self.sections[i];
        let (start, len) = match self.layout {
            Layout::File => {
                let len = if s.virtual_size == 0 {
                    s.raw_size
                } else {
                    s.raw_size.min(s.virtual_size)
                };
                (s.raw_ptr as usize, len as usize)
            }
            Layout::Memory => {
                let len = if s.virtual_size == 0 {
                    s.raw_size
                } else {
                    s.virtual_size
                };
                (s.rva as usize, len as usize)
            }
        };
        self.data.get(start..start.checked_add(len)?)
    }

    /// Readable bytes of section `i` (file: raw data clipped to the virtual
    /// size; memory: the virtual size).
    pub fn section_bytes(&self, i: usize) -> &'a [u8] {
        self.section_bytes_checked(i).unwrap_or(&[])
    }

    /// `len` bytes at `rva`, if they lie entirely inside one section's
    /// readable data (or the headers for RVAs below the first section).
    pub fn read(&self, rva: u32, len: usize) -> Option<&'a [u8]> {
        for (i, s) in self.sections.iter().enumerate() {
            let bytes = self.section_bytes(i);
            if rva >= s.rva && ((rva - s.rva) as usize) < bytes.len().max(1) && !bytes.is_empty() {
                let off = (rva - s.rva) as usize;
                return bytes.get(off..off.checked_add(len)?);
            }
        }
        None
    }

    /// The executable section containing `rva`, if any.
    pub fn executable_section_of(&self, rva: u32) -> Option<&Section> {
        self.sections.iter().enumerate().find_map(|(i, s)| {
            let n = self.section_bytes(i).len() as u32;
            (s.is_executable() && rva >= s.rva && rva - s.rva < n).then_some(s)
        })
    }

    /// FileVersion from the version resource, formatted `a.b.c.d`, if present
    /// and parseable.
    pub fn file_version(&self) -> Option<String> {
        let (dir_rva, dir_size) = self.resource_dir;
        if dir_rva == 0 || dir_size == 0 {
            return None;
        }
        let dir = self.read(dir_rva, dir_size as usize)?;
        // Level 1: type id 16 (RT_VERSION), level 2: first name, level 3: first language.
        let entry = |dir_off: usize, want_id: Option<u32>| -> Option<u32> {
            let named = rd_u16(dir, dir_off + 12)? as usize;
            let ids = rd_u16(dir, dir_off + 14)? as usize;
            for k in 0..named + ids {
                let e = dir_off + 16 + k * 8;
                let id = rd_u32(dir, e)?;
                if want_id.is_none() || (id & 0x8000_0000 == 0 && Some(id) == want_id) {
                    return rd_u32(dir, e + 4);
                }
            }
            None
        };
        let l2 = entry(0, Some(RT_VERSION))?;
        if l2 & 0x8000_0000 == 0 {
            return None;
        }
        let l3 = entry((l2 & 0x7FFF_FFFF) as usize, None)?;
        if l3 & 0x8000_0000 == 0 {
            return None;
        }
        let data_entry = entry((l3 & 0x7FFF_FFFF) as usize, None)?;
        if data_entry & 0x8000_0000 != 0 {
            return None;
        }
        let d = data_entry as usize;
        let blob_rva = rd_u32(dir, d)?;
        let blob_size = rd_u32(dir, d + 4)? as usize;
        let blob = self.read(blob_rva, blob_size)?;
        let mut o = 0;
        while o + 16 <= blob.len() {
            if rd_u32(blob, o)? == FIXED_FILE_INFO_SIGNATURE {
                let ms = rd_u32(blob, o + 8)?;
                let ls = rd_u32(blob, o + 12)?;
                return Some(format!(
                    "{}.{}.{}.{}",
                    ms >> 16,
                    ms & 0xFFFF,
                    ls >> 16,
                    ls & 0xFFFF
                ));
            }
            o += 4;
        }
        None
    }
}

// ---------------------------------------------------------------------------
// Patterns and scanning
// ---------------------------------------------------------------------------

/// Why a signature could not be resolved.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SigError {
    /// The pattern text is not valid.
    #[error("invalid pattern: {0}")]
    BadPattern(String),
    /// No match in the scanned sections.
    #[error("not found")]
    NotFound,
    /// More than one match; a signature must be unique.
    #[error("ambiguous: {count} matches")]
    Ambiguous {
        /// Number of matches found.
        count: usize,
    },
    /// The bytes needed to resolve the match are outside the image.
    #[error("cannot read resolution bytes at RVA {0:#x}")]
    Unreadable(u32),
    /// The resolved target is outside the image or not where it must be.
    #[error("resolved target {0:#x} is not valid for this signature")]
    BadTarget(i64),
}

/// A parsed IDA-style pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    bytes: Vec<u8>,
    /// `true` where the byte must match.
    fixed: Vec<bool>,
    anchor_off: usize,
    anchor_len: usize,
}

impl Pattern {
    /// Parse `48 8B 05 ?? ?? ?? ??`. At least one non-wildcard byte is required.
    pub fn parse(text: &str) -> Result<Self, SigError> {
        let mut bytes = Vec::new();
        let mut fixed = Vec::new();
        for tok in text.split_ascii_whitespace() {
            match tok {
                "?" | "??" => {
                    bytes.push(0);
                    fixed.push(false);
                }
                t if t.len() == 2 && t.bytes().all(|c| c.is_ascii_hexdigit()) => {
                    bytes.push(u8::from_str_radix(t, 16).expect("two hex digits"));
                    fixed.push(true);
                }
                t => return Err(SigError::BadPattern(format!("bad token `{t}`"))),
            }
        }
        // Anchor: the longest run of fixed bytes (first on ties).
        let (mut best_off, mut best_len) = (0, 0);
        let mut i = 0;
        while i < fixed.len() {
            if fixed[i] {
                let start = i;
                while i < fixed.len() && fixed[i] {
                    i += 1;
                }
                if i - start > best_len {
                    best_off = start;
                    best_len = i - start;
                }
            } else {
                i += 1;
            }
        }
        if best_len == 0 {
            return Err(SigError::BadPattern("no fixed byte".into()));
        }
        Ok(Pattern {
            bytes,
            fixed,
            anchor_off: best_off,
            anchor_len: best_len,
        })
    }

    /// Pattern length in bytes.
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Never true: a pattern has at least one byte.
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    fn matches_at(&self, hay: &[u8], at: usize) -> bool {
        let Some(win) = hay.get(at..at + self.bytes.len()) else {
            return false;
        };
        win.iter()
            .zip(&self.bytes)
            .zip(&self.fixed)
            .all(|((h, b), f)| !f || h == b)
    }

    /// Offsets of every (possibly overlapping) match in `hay`, in order.
    /// Uses a vectorised substring search on the longest literal run and
    /// verifies the remaining bytes only at those candidates.
    pub fn find_all(&self, hay: &[u8]) -> Vec<usize> {
        let mut out = Vec::new();
        self.for_each_match(hay, |m| out.push(m));
        out
    }

    /// Number of matches in `hay` (overlapping included).
    pub fn count(&self, hay: &[u8]) -> usize {
        let mut n = 0;
        self.for_each_match(hay, |_| n += 1);
        n
    }

    fn for_each_match(&self, hay: &[u8], mut f: impl FnMut(usize)) {
        let anchor = &self.bytes[self.anchor_off..self.anchor_off + self.anchor_len];
        let finder = memmem::Finder::new(anchor);
        let mut from = self.anchor_off;
        while from < hay.len() {
            let Some(rel) = finder.find(&hay[from..]) else {
                break;
            };
            let anchor_at = from + rel;
            let start = anchor_at - self.anchor_off;
            if self.matches_at(hay, start) {
                f(start);
            }
            from = anchor_at + 1;
        }
    }
}

/// How a matched signature turns into the address the mod actually wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolve {
    /// The match address itself (a function start or a code location).
    None,
    /// A RIP-relative operand: `target = match + instr_len + disp32`, where the
    /// 32-bit displacement sits `disp_offset` bytes after the match start and
    /// the instruction ends `instr_len` bytes after it (a global's address).
    RipRelative {
        /// Offset of the disp32 from the match start.
        disp_offset: u8,
        /// Instruction length measured from the match start.
        instr_len: u8,
    },
    /// A `call`/`jmp rel32`: same arithmetic, the target must be executable.
    Call {
        /// Offset of the rel32 from the match start.
        disp_offset: u8,
        /// Instruction length measured from the match start.
        instr_len: u8,
    },
}

/// A named byte-pattern signature.
#[derive(Debug, Clone, Copy)]
pub struct Signature {
    /// Stable name used in logs and reports.
    pub name: &'static str,
    /// IDA-style pattern text.
    pub pattern: &'static str,
    /// How to turn the match into the wanted address.
    pub resolve: Resolve,
    /// Match RVA on the reference build, `None` if not pinned. Used by the
    /// verification tooling to catch a pattern that moved to another place.
    pub expected_rva: Option<u32>,
    /// Resolved target RVA on the reference build, `None` if not pinned.
    pub expected_target: Option<u32>,
}

/// A unique match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Match {
    /// RVA of the first pattern byte.
    pub rva: u32,
    /// Resolved RVA, `None` for [`Resolve::None`].
    pub target: Option<u32>,
}

/// `match_rva + instr_len + disp32` where the disp32 is read from the image at
/// `match_rva + disp_offset`.
pub fn resolve_rip_relative(
    image: &Image<'_>,
    match_rva: u32,
    disp_offset: u8,
    instr_len: u8,
) -> Result<u32, SigError> {
    let at = match_rva + u32::from(disp_offset);
    let raw = image.read(at, 4).ok_or(SigError::Unreadable(at))?;
    let disp = i32::from_le_bytes(raw.try_into().expect("4 bytes"));
    let target = i64::from(match_rva) + i64::from(instr_len) + i64::from(disp);
    u32::try_from(target).map_err(|_| SigError::BadTarget(target))
}

/// Scan the executable sections for `pattern`; returns every match RVA.
pub fn scan(image: &Image<'_>, pattern: &Pattern) -> Vec<u32> {
    let mut out = Vec::new();
    for (i, s) in image.sections().iter().enumerate() {
        if !s.is_executable() {
            continue;
        }
        pattern.for_each_match(image.section_bytes(i), |off| out.push(s.rva + off as u32));
    }
    out
}

/// Resolve `sig` on `image`; fails unless there is exactly one match.
pub fn find_unique(image: &Image<'_>, sig: &Signature) -> Result<Match, SigError> {
    let pattern = Pattern::parse(sig.pattern)?;
    let hits = scan(image, &pattern);
    let rva = match hits.as_slice() {
        [] => return Err(SigError::NotFound),
        [one] => *one,
        many => return Err(SigError::Ambiguous { count: many.len() }),
    };
    let target = match sig.resolve {
        Resolve::None => None,
        Resolve::RipRelative {
            disp_offset,
            instr_len,
        } => {
            let t = resolve_rip_relative(image, rva, disp_offset, instr_len)?;
            if t >= image.size_of_image() {
                return Err(SigError::BadTarget(i64::from(t)));
            }
            Some(t)
        }
        Resolve::Call {
            disp_offset,
            instr_len,
        } => {
            let t = resolve_rip_relative(image, rva, disp_offset, instr_len)?;
            if image.executable_section_of(t).is_none() {
                return Err(SigError::BadTarget(i64::from(t)));
            }
            Some(t)
        }
    };
    Ok(Match { rva, target })
}

// ---------------------------------------------------------------------------
// RTTI vtable lookup
// ---------------------------------------------------------------------------

/// A vtable found by its MSVC RTTI class name.
#[derive(Debug, Clone, Copy)]
pub struct VtableSignature {
    /// Stable name used in logs and reports.
    pub name: &'static str,
    /// Decorated-name stem: `Foo` for `.?AVFoo@@`, `Bar@Foo` for `Foo::Bar`.
    pub class: &'static str,
    /// Vtable RVA on the reference build, `None` if not pinned.
    pub expected_rva: Option<u32>,
}

/// Find the primary vtable (RVA of its first virtual) of the class whose type
/// descriptor name is `.?AV{class}@@`.
///
/// Chain followed (x64 MSVC): type descriptor name string, type descriptor
/// (name at +16), complete object locator (`pTypeDescriptor` at +12, offset 0
/// for the primary base, `pSelf` at +20), then the 8-byte absolute pointer to
/// the locator stored right before the vtable. Exactly one result is required.
pub fn find_vtable(image: &Image<'_>, class: &str) -> Result<u32, SigError> {
    let needle = format!(".?AV{class}@@\0").into_bytes();
    let finder = memmem::Finder::new(&needle);
    let data_sections: Vec<usize> = image
        .sections()
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.is_executable())
        .map(|(i, _)| i)
        .collect();

    // Type descriptors.
    let mut tds = Vec::new();
    for &i in &data_sections {
        let s = &image.sections()[i];
        let bytes = image.section_bytes(i);
        let mut from = 0;
        while let Some(rel) = finder.find(&bytes[from..]) {
            let at = from + rel;
            // The name sits 16 bytes into the type descriptor.
            if at >= 16 {
                tds.push(s.rva + at as u32 - 16);
            }
            from = at + 1;
        }
    }

    // Complete object locators referencing them.
    let mut cols = Vec::new();
    for &i in &data_sections {
        let s = &image.sections()[i];
        let bytes = image.section_bytes(i);
        let mut at = 12;
        while at + 12 <= bytes.len() {
            if (s.rva as usize + at).is_multiple_of(4) {
                let td = rd_u32(bytes, at).expect("in bounds");
                if tds.contains(&td) {
                    let col_rva = s.rva + at as u32 - 12;
                    let sig = rd_u32(bytes, at - 12).expect("in bounds");
                    let offset = rd_u32(bytes, at - 8).expect("in bounds");
                    let self_rva = rd_u32(bytes, at + 8);
                    if sig == 1 && offset == 0 && self_rva == Some(col_rva) {
                        cols.push(col_rva);
                    }
                }
            }
            at += 4;
        }
    }

    // Vtables: an absolute pointer to a locator, followed by code pointers.
    let mut vtables = Vec::new();
    for &i in &data_sections {
        let s = &image.sections()[i];
        let bytes = image.section_bytes(i);
        let mut at = 0;
        while at + 16 <= bytes.len() {
            if (s.rva as usize + at).is_multiple_of(8) {
                let p = rd_u64(bytes, at).expect("in bounds");
                let is_col = p
                    .checked_sub(image.base())
                    .and_then(|r| u32::try_from(r).ok())
                    .is_some_and(|r| cols.contains(&r));
                if is_col {
                    let first = rd_u64(bytes, at + 8).expect("in bounds");
                    let code = first
                        .checked_sub(image.base())
                        .and_then(|r| u32::try_from(r).ok())
                        .is_some_and(|r| image.executable_section_of(r).is_some());
                    if code {
                        vtables.push(s.rva + at as u32 + 8);
                    }
                }
            }
            at += 8;
        }
    }
    match vtables.as_slice() {
        [] => Err(SigError::NotFound),
        [one] => Ok(*one),
        many => Err(SigError::Ambiguous { count: many.len() }),
    }
}

// ---------------------------------------------------------------------------
// Game build gate
// ---------------------------------------------------------------------------

/// Identity of a `nightreign.exe` as found on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameBuild {
    /// FileVersion from the version resource, if present.
    pub file_version: Option<String>,
    /// File size in bytes.
    pub size: u64,
    /// SHA-256 of the whole file.
    pub sha256: [u8; 32],
}

impl GameBuild {
    /// Identify a file-layout image. Hashing needs the exact on-disk bytes, so
    /// a memory-layout image is refused.
    pub fn from_image(image: &Image<'_>) -> Result<Self, BuildError> {
        if image.layout() != Layout::File {
            return Err(BuildError::NeedsFileImage);
        }
        Ok(GameBuild {
            file_version: image.file_version(),
            size: image.data().len() as u64,
            sha256: Sha256::digest(image.data()).into(),
        })
    }

    /// Lowercase hex of [`GameBuild::sha256`].
    pub fn sha256_hex(&self) -> String {
        self.sha256.iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// A build the signatures were verified against.
#[derive(Debug, Clone, Copy)]
pub struct KnownBuild {
    /// Human-readable game version.
    pub version: &'static str,
    /// File size in bytes.
    pub size: u64,
    /// Lowercase hex SHA-256 of the file.
    pub sha256: &'static str,
}

/// Builds [`SIGNATURES`] and [`VTABLES`] were verified on (see
/// `scripts/verify-signatures.sh`). Add an entry only after that passes.
pub const KNOWN_BUILDS: &[KnownBuild] = &[KnownBuild {
    version: "1.03.3.0",
    size: 118_835_320,
    sha256: "9545e8732919bb6a63904cb73223641b3c4f9a67869be5722612acca413e8b3a",
}];

/// Why the game build is not accepted.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum BuildError {
    /// The executable is not a build the signatures were verified on.
    #[error(
        "unsupported game build (version {}, size {size}, sha256 {sha256}); \
         the mod stays inert and only supports: {supported}",
        .file_version.as_deref().unwrap_or("unknown")
    )]
    Unknown {
        /// FileVersion read from the executable, if any.
        file_version: Option<String>,
        /// File size.
        size: u64,
        /// SHA-256 as lowercase hex.
        sha256: String,
        /// The accepted versions, for the message.
        supported: String,
    },
    /// The image is a memory mapping; the build hash needs the file bytes.
    #[error("build identification needs the on-disk executable, not a mapped image")]
    NeedsFileImage,
}

/// Accept `image` only if it is one of [`KNOWN_BUILDS`].
pub fn verify_build(image: &Image<'_>) -> Result<(), BuildError> {
    verify_build_against(image, KNOWN_BUILDS)
}

/// [`verify_build`] against an explicit table.
pub fn verify_build_against(image: &Image<'_>, known: &[KnownBuild]) -> Result<(), BuildError> {
    let build = GameBuild::from_image(image)?;
    let hex = build.sha256_hex();
    if known
        .iter()
        .any(|k| k.size == build.size && k.sha256 == hex)
    {
        return Ok(());
    }
    Err(BuildError::Unknown {
        file_version: build.file_version,
        size: build.size,
        sha256: hex,
        supported: known
            .iter()
            .map(|k| k.version)
            .collect::<Vec<_>>()
            .join(", "),
    })
}

// ---------------------------------------------------------------------------
// The signature table (build 1.03.3.0)
// ---------------------------------------------------------------------------

/// Byte-pattern signatures. Sources: "community" patterns come from
/// `SplenectomY/nightreign-archipelago` (MIT) and were re-verified; "derived"
/// patterns were written for this project from the disassembly of the
/// function named in ADR 0007 (call and jump displacements wildcarded).
pub const SIGNATURES: &[Signature] = &[
    // Community, verified unique on 1.03.3.0 (ADR 0007 table, high confidence).
    // `mov rcx, [rip+disp]` loading the GameDataMan global; target is its slot.
    Signature {
        name: "GameDataMan",
        pattern: "48 8B 0D ?? ?? ?? ?? F3 48 0F 2C C0",
        resolve: Resolve::RipRelative {
            disp_offset: 3,
            instr_len: 7,
        },
        expected_rva: Some(0x1f_d598),
        expected_target: Some(0x3c0_78d0),
    },
    // Community, verified unique (high confidence). `mov rax, [rip+disp]`
    // loading the WorldChrMan global; target is its slot.
    Signature {
        name: "WorldChrMan",
        pattern: "48 8B 05 ?? ?? ?? ?? 0F 28 F1 48 85 C0",
        resolve: Resolve::RipRelative {
            disp_offset: 3,
            instr_len: 7,
        },
        expected_rva: Some(0x3e_0ace),
        expected_target: Some(0x3c0_f0a8),
    },
    // Community, verified unique (high confidence). Function start of the
    // current-hero getter: `[rcx+0x5A0]` then byte `+0xC7` (hero id).
    Signature {
        name: "CurrentHeroGetter",
        pattern: "48 8B 81 A0 05 00 00 48 85 C0 74 ?? 0F B6 80 C7 00 00 00 C3",
        resolve: Resolve::None,
        expected_rva: Some(0x66_c320),
        expected_target: None,
    },
    // Derived from ADR 0007 (RVA 0x1dfb10). get_preset(container, index):
    // `align8(container+0x30) + index*0x50` when index < `[container+0x1F78]`.
    // Function start; confidence high for identity (code shape read in full),
    // medium for the meaning of the container (runtime unverified).
    Signature {
        name: "PresetGet",
        pattern: "85 D2 78 ?? 3B 91 78 1F 00 00 7D ?? 4C 8D 41 30 48 63 C2 48 8D 0C 80 49 8B C0 48 F7 D8 48 C1 E1 04",
        resolve: Resolve::None,
        expected_rva: Some(0x1d_fb10),
        expected_target: None,
    },
    // Derived (RVA 0x1dfdc0). set vessel relics: copies 24 bytes of handles
    // into the hero's vessel record; calls a lookup (rel32 wildcarded).
    // Function start; parameter meaning INFERRED from register use.
    Signature {
        name: "VesselRelicsSet",
        pattern: "40 53 48 83 EC 20 49 8B D8 45 0F B6 C1 E8 ?? ?? ?? ?? 48 85 C0 74 ?? 0F 10 03 0F 11 40 04",
        resolve: Resolve::None,
        expected_rva: Some(0x1d_fdc0),
        expected_target: None,
    },
    // Derived (RVA 0x1dfe00). set the hero's current vessel id (tree lookup by
    // hero byte, write at node `+0x2C`). Function start; meaning INFERRED.
    Signature {
        name: "CurrentVesselSet",
        pattern: "40 53 48 83 EC 20 4C 8B 49 20 49 8B D9 49 8B 41 08 80 78 19 00 75 ?? 38 50 20 73 ?? 48 8B 40 10",
        resolve: Resolve::None,
        expected_rva: Some(0x1d_fe00),
        expected_target: None,
    },
    // Derived (RVA 0x1dfe60). set the hero's current preset index (accepts
    // -1..=99). Function start; meaning INFERRED.
    Signature {
        name: "CurrentPresetSet",
        pattern: "4C 8B 49 20 49 8B C9 49 8B 41 08 80 78 19 00 75 ?? 38 50 20 73 ?? 48 8B 40 10 EB ?? 48 8B C8",
        resolve: Resolve::None,
        expected_rva: Some(0x1d_fe60),
        expected_target: None,
    },
    // Derived (RVA 0x1df9f0). get the hero's current preset index (byte
    // `+0x29` of the tree node, sign-extended). Function start; INFERRED.
    Signature {
        name: "CurrentPresetGet",
        pattern: "4C 8B 41 20 49 8B C8 49 8B 40 08 80 78 19 00 75 ?? 38 50 20 73 ?? 48 8B 40 10 EB ?? 48 8B C8 48 8B 00 80 78 19 00 74 ?? 80 79 19 00 75 ?? 3A 51 20 72 ?? 49 3B C8 74 ?? 0F BE 41 29",
        resolve: Resolve::None,
        expected_rva: Some(0x1d_f9f0),
        expected_target: None,
    },
];

/// Vtables found through RTTI, all in the `CS` namespace (decorated stem
/// `Name@CS`; ADR 0007 "RTTI vtables"; same route as
/// Seamless Co-op). Confidence high for existence and address; the relic-screen
/// role of each class is INFERRED from its name.
#[rustfmt::skip]
pub const VTABLES: &[VtableSignature] = &[
    VtableSignature {
        name: "AntiqueStandPresetDialog",
        class: "AntiqueStandPresetDialog@CS",
        expected_rva: Some(0x2c4_d520),
    },
    VtableSignature {
        name: "AntiqueEquipDialog",
        class: "AntiqueEquipDialog@CS",
        expected_rva: Some(0x2c4_b078),
    },
    VtableSignature {
        name: "AntiquePresetNameEditDialog",
        class: "AntiquePresetNameEditDialog@CS",
        expected_rva: Some(0x2c4_caa0),
    },
    VtableSignature {
        name: "AntiqueDialogBase",
        class: "AntiqueDialogBase@CS",
        expected_rva: Some(0x2c4_a6e8),
    },
    VtableSignature {
        name: "AntiqueStandViewItemList",
        class: "AntiqueStandViewItemList@CS",
        expected_rva: Some(0x2c4_6de0),
    },
    VtableSignature {
        name: "CSAtqGaitemIns",
        class: "CSAtqGaitemIns@CS",
        expected_rva: Some(0x2c3_21d0),
    },
    VtableSignature {
        name: "CSGaitemImp",
        class: "CSGaitemImp@CS",
        expected_rva: None,
    },
    VtableSignature {
        name: "CSMenuManImp",
        class: "CSMenuManImp@CS",
        expected_rva: Some(0x2c3_ad00),
    },
    VtableSignature {
        name: "PlayerGameData",
        class: "PlayerGameData@CS",
        expected_rva: Some(0x2be_6e28),
    },
    VtableSignature {
        name: "EquipInventoryData",
        class: "EquipInventoryData@CS",
        expected_rva: Some(0x2be_4a40),
    },
    VtableSignature {
        name: "CSMenuProfileSaveLoad",
        class: "CSMenuProfileSaveLoad@CS",
        expected_rva: Some(0x2c4_33e8),
    },
];

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const EXEC: u32 = 0x6000_0020;
    const DATA: u32 = 0x4000_0040;
    const BASE: u64 = 0x1_4000_0000;

    /// Build a minimal PE32+ file. Section `i` gets RVA `0x1000 * (i + 1)`.
    /// A section named `.rsrc` becomes the resource directory.
    fn build_pe(sections: &[(&str, u32, Vec<u8>)]) -> Vec<u8> {
        let mut f = vec![0u8; 0x400];
        f[..2].copy_from_slice(b"MZ");
        f[0x3C..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        f[0x40..0x44].copy_from_slice(b"PE\0\0");
        f[0x44..0x46].copy_from_slice(&MACHINE_AMD64.to_le_bytes());
        f[0x46..0x48].copy_from_slice(&(sections.len() as u16).to_le_bytes());
        f[0x54..0x56].copy_from_slice(&240u16.to_le_bytes());
        let opt = 0x58;
        f[opt..opt + 2].copy_from_slice(&OPT_MAGIC_PE32_PLUS.to_le_bytes());
        f[opt + 24..opt + 32].copy_from_slice(&BASE.to_le_bytes());
        let size_of_image = 0x1000 * (sections.len() as u32 + 1);
        f[opt + 56..opt + 60].copy_from_slice(&size_of_image.to_le_bytes());
        f[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes());
        let mut raw = 0x400u32;
        let mut bodies = Vec::new();
        for (i, (name, ch, data)) in sections.iter().enumerate() {
            let rva = 0x1000 * (i as u32 + 1);
            let raw_size = (data.len() as u32).next_multiple_of(0x200);
            let h = opt + 240 + i * 40;
            f[h..h + name.len()].copy_from_slice(name.as_bytes());
            f[h + 8..h + 12].copy_from_slice(&(data.len() as u32).to_le_bytes());
            f[h + 12..h + 16].copy_from_slice(&rva.to_le_bytes());
            f[h + 16..h + 20].copy_from_slice(&raw_size.to_le_bytes());
            f[h + 20..h + 24].copy_from_slice(&raw.to_le_bytes());
            f[h + 36..h + 40].copy_from_slice(&ch.to_le_bytes());
            if *name == ".rsrc" {
                let d = opt + 112 + DIR_RESOURCE * 8;
                f[d..d + 4].copy_from_slice(&rva.to_le_bytes());
                f[d + 4..d + 8].copy_from_slice(&(data.len() as u32).to_le_bytes());
            }
            let mut body = data.clone();
            body.resize(raw_size as usize, 0);
            bodies.push(body);
            raw += raw_size;
        }
        for b in bodies {
            f.extend(b);
        }
        f
    }

    /// Map a file-layout PE the way the loader would.
    fn map(file: &[u8]) -> Vec<u8> {
        let img = Image::from_file(file).unwrap();
        let mut m = vec![0u8; img.size_of_image() as usize];
        m[..0x400].copy_from_slice(&file[..0x400]);
        for (i, s) in img.sections().iter().enumerate() {
            let b = img.section_bytes(i);
            m[s.rva as usize..s.rva as usize + b.len()].copy_from_slice(b);
        }
        m
    }

    fn text(code: &[u8]) -> Vec<u8> {
        let mut v = vec![0x90; 0x40];
        v.extend_from_slice(code);
        v.extend(std::iter::repeat_n(0x90, 0x40));
        v
    }

    fn sig(pattern: &'static str, resolve: Resolve) -> Signature {
        Signature {
            name: "t",
            pattern,
            resolve,
            expected_rva: None,
            expected_target: None,
        }
    }

    #[test]
    fn pattern_parsing() {
        assert!(Pattern::parse("48 8B ?? 05 ?").is_ok());
        assert!(matches!(
            Pattern::parse("48 8"),
            Err(SigError::BadPattern(_))
        ));
        assert!(matches!(Pattern::parse("4G"), Err(SigError::BadPattern(_))));
        assert!(matches!(
            Pattern::parse("?? ??"),
            Err(SigError::BadPattern(_))
        ));
        assert!(matches!(Pattern::parse(""), Err(SigError::BadPattern(_))));
    }

    #[test]
    fn wildcards_and_anchor_offsets() {
        // Anchor ("DE AD BE EF") is not at the pattern start.
        let p = Pattern::parse("?? 11 ?? DE AD BE EF").unwrap();
        let hay = [
            0u8, 0xAA, 0x11, 0xBB, 0xDE, 0xAD, 0xBE, 0xEF, 0x11, 0, 0xDE, 0xAD, 0xBE, 0xEF,
        ];
        assert_eq!(p.find_all(&hay), vec![1, 7]);
        assert_eq!(p.find_all(&hay[..7]), Vec::<usize>::new());
    }

    #[test]
    fn overlapping_matches_are_counted() {
        let p = Pattern::parse("AA AA").unwrap();
        assert_eq!(p.count(&[0xAA, 0xAA, 0xAA]), 2);
        // A match that would start before the slice start never underflows.
        let q = Pattern::parse("?? ?? AA").unwrap();
        assert_eq!(q.find_all(&[0xAA, 0, 0, 0xAA]), vec![1]);
    }

    #[test]
    fn unique_ambiguous_and_missing() {
        let mut code = vec![0x48, 0x8B, 0x05, 1, 0, 0, 0, 0xC3];
        code.extend([0x48, 0x8B, 0x0D, 2, 0, 0, 0, 0xC3]);
        let file = build_pe(&[(".text", EXEC, text(&code))]);
        let img = Image::from_file(&file).unwrap();
        let hit = find_unique(&img, &sig("48 8B 05 ?? ?? ?? ?? C3", Resolve::None)).unwrap();
        assert_eq!(
            hit,
            Match {
                rva: 0x1040,
                target: None
            }
        );
        assert_eq!(
            find_unique(&img, &sig("48 8B ?? ?? ?? ?? ?? C3", Resolve::None)),
            Err(SigError::Ambiguous { count: 2 })
        );
        assert_eq!(
            find_unique(&img, &sig("48 8B 15", Resolve::None)),
            Err(SigError::NotFound)
        );
    }

    #[test]
    fn only_executable_sections_are_scanned_and_rvas_are_translated() {
        let code = [0x48, 0x8B, 0x05, 0x10, 0, 0, 0, 0xC3];
        let file = build_pe(&[
            (".rdata", DATA, text(&code)),
            (
                ".text",
                EXEC,
                vec![0x90; 0x300].into_iter().chain(code).collect(),
            ),
        ]);
        let img = Image::from_file(&file).unwrap();
        let hit = find_unique(&img, &sig("48 8B 05 ?? ?? ?? ?? C3", Resolve::None)).unwrap();
        assert_eq!(hit.rva, 0x2000 + 0x300);
        // Present in two executable sections: ambiguous.
        let file = build_pe(&[(".text", EXEC, text(&code)), (".text", EXEC, text(&code))]);
        let img = Image::from_file(&file).unwrap();
        assert_eq!(
            find_unique(&img, &sig("48 8B 05 ?? ?? ?? ?? C3", Resolve::None)),
            Err(SigError::Ambiguous { count: 2 })
        );
    }

    #[test]
    fn matches_never_span_sections() {
        let a = vec![0x90, 0x90, 0x48, 0x8B];
        let b = vec![0x05, 0x01, 0, 0, 0, 0xC3];
        let file = build_pe(&[("a", EXEC, a), ("b", EXEC, b)]);
        let img = Image::from_file(&file).unwrap();
        assert_eq!(
            find_unique(&img, &sig("48 8B 05 ?? ?? ?? ?? C3", Resolve::None)),
            Err(SigError::NotFound)
        );
    }

    #[test]
    fn rip_relative_and_call_resolution() {
        // mov rax,[rip-0x20] at 0x1040: target = 0x1040 + 7 - 0x20.
        let mut code = vec![0x48, 0x8B, 0x05];
        code.extend((-0x20i32).to_le_bytes());
        code.push(0xC3);
        // call rel32 at 0x1048+: lands on 0x1000 (executable).
        code.extend([0xE8]);
        code.extend((0x1000i32 - (0x1048 + 5)).to_le_bytes());
        let mut body = text(&code);
        body.resize(0x200, 0x90);
        let file = build_pe(&[(".text", EXEC, body)]);
        let img = Image::from_file(&file).unwrap();
        let rip = find_unique(
            &img,
            &sig(
                "48 8B 05 ?? ?? ?? ?? C3",
                Resolve::RipRelative {
                    disp_offset: 3,
                    instr_len: 7,
                },
            ),
        )
        .unwrap();
        assert_eq!(rip.target, Some(0x1040 + 7 - 0x20));
        assert_eq!(
            resolve_rip_relative(&img, rip.rva, 3, 7),
            Ok(0x1040 + 7 - 0x20)
        );
        // `E8` is unique in this synthetic text (padding is 0x90).
        let call_rva = 0x1040 + 8;
        let t = resolve_rip_relative(&img, call_rva, 1, 5).unwrap();
        assert_eq!(t, 0x1000);
        // A `call` whose target is in a data section is rejected; an
        // executable one is accepted.
        let mut c = vec![0xE8];
        c.extend((0x2000i32 - (0x1040 + 5)).to_le_bytes());
        let file = build_pe(&[(".text", EXEC, text(&c)), (".rdata", DATA, vec![1; 16])]);
        let img = Image::from_file(&file).unwrap();
        let s = sig(
            "E8 ?? ?? ?? ??",
            Resolve::Call {
                disp_offset: 1,
                instr_len: 5,
            },
        );
        assert!(matches!(
            find_unique(&img, &s),
            Err(SigError::BadTarget(0x2000))
        ));
        let mut c = vec![0xE8];
        c.extend((0x1000i32 - (0x1040 + 5)).to_le_bytes());
        let file = build_pe(&[(".text", EXEC, text(&c))]);
        let img = Image::from_file(&file).unwrap();
        assert_eq!(find_unique(&img, &s).unwrap().target, Some(0x1000));
    }

    #[test]
    fn rip_resolution_rejects_negative_and_unreadable() {
        let code = [0x48, 0x8B, 0x05, 0x00, 0x00, 0x00, 0x80, 0xC3];
        let file = build_pe(&[(".text", EXEC, text(&code))]);
        let img = Image::from_file(&file).unwrap();
        assert!(matches!(
            find_unique(
                &img,
                &sig(
                    "48 8B 05 ?? ?? ?? ?? C3",
                    Resolve::RipRelative {
                        disp_offset: 3,
                        instr_len: 7
                    }
                )
            ),
            Err(SigError::BadTarget(_))
        ));
        assert_eq!(
            resolve_rip_relative(&img, 0x1_0000, 3, 7),
            Err(SigError::Unreadable(0x1_0003))
        );
    }

    #[test]
    fn memory_layout_gives_same_results() {
        let code = [0x48, 0x8B, 0x05, 0x10, 0, 0, 0, 0xC3];
        let file = build_pe(&[
            (".rdata", DATA, vec![1; 0x10]),
            (".text", EXEC, text(&code)),
        ]);
        let mapped = map(&file);
        let a = Image::from_file(&file).unwrap();
        let b = Image::from_memory(&mapped, 0x7FF0_0000_0000).unwrap();
        let s = sig(
            "48 8B 05 ?? ?? ?? ?? C3",
            Resolve::RipRelative {
                disp_offset: 3,
                instr_len: 7,
            },
        );
        assert_eq!(find_unique(&a, &s), find_unique(&b, &s));
        assert_eq!(b.base(), 0x7FF0_0000_0000);
    }

    #[test]
    fn rejects_malformed_images() {
        assert_eq!(Image::from_file(b"hello").unwrap_err(), PeError::NotPe);
        let mut file = build_pe(&[(".text", EXEC, vec![0x90; 0x200])]);
        let ok_len = file.len();
        file.truncate(ok_len - 0x100);
        assert_eq!(Image::from_file(&file).unwrap_err(), PeError::Truncated);
        let mut file = build_pe(&[(".text", EXEC, vec![0x90; 0x200])]);
        file[0x44] = 0x4C;
        assert!(matches!(
            Image::from_file(&file),
            Err(PeError::Unsupported(_))
        ));
    }

    fn version_rsrc(ms: u32, ls: u32, rva: u32) -> Vec<u8> {
        let mut r = vec![0u8; 0x58 + 0x40];
        let put32 =
            |r: &mut Vec<u8>, o: usize, v: u32| r[o..o + 4].copy_from_slice(&v.to_le_bytes());
        // L1 dir: one id entry (16) -> L2 at 0x18.
        r[14] = 1;
        put32(&mut r, 16, RT_VERSION);
        put32(&mut r, 20, 0x8000_0018);
        // L2 dir: one entry -> L3 at 0x30.
        r[0x18 + 14] = 1;
        put32(&mut r, 0x18 + 16, 1);
        put32(&mut r, 0x18 + 20, 0x8000_0030);
        // L3 dir: one entry -> data entry at 0x48.
        r[0x30 + 14] = 1;
        put32(&mut r, 0x30 + 16, 0x409);
        put32(&mut r, 0x30 + 20, 0x48);
        // Data entry: blob at +0x58, 0x40 bytes.
        put32(&mut r, 0x48, rva + 0x58);
        put32(&mut r, 0x4C, 0x40);
        // Blob: 40 header bytes then VS_FIXEDFILEINFO.
        put32(&mut r, 0x58 + 40, FIXED_FILE_INFO_SIGNATURE);
        put32(&mut r, 0x58 + 44, 0x0001_0000);
        put32(&mut r, 0x58 + 48, ms);
        put32(&mut r, 0x58 + 52, ls);
        r
    }

    #[test]
    fn file_version_from_resource() {
        let rsrc = version_rsrc(0x0001_0003, 0x0003_0000, 0x2000);
        let file = build_pe(&[(".text", EXEC, vec![0x90; 16]), (".rsrc", DATA, rsrc)]);
        let img = Image::from_file(&file).unwrap();
        assert_eq!(img.file_version().as_deref(), Some("1.3.3.0"));
        let none = build_pe(&[(".text", EXEC, vec![0x90; 16])]);
        assert_eq!(Image::from_file(&none).unwrap().file_version(), None);
    }

    #[test]
    fn build_gate() {
        let rsrc = version_rsrc(0x0001_0003, 0x0003_0000, 0x2000);
        let file = build_pe(&[(".text", EXEC, vec![0x90; 16]), (".rsrc", DATA, rsrc)]);
        let img = Image::from_file(&file).unwrap();
        let build = GameBuild::from_image(&img).unwrap();
        assert_eq!(build.size, file.len() as u64);
        assert_eq!(build.sha256_hex().len(), 64);
        let hex = build.sha256_hex();
        let leaked: &'static str = Box::leak(hex.clone().into_boxed_str());
        let known = [KnownBuild {
            version: "t",
            size: file.len() as u64,
            sha256: leaked,
        }];
        assert_eq!(verify_build_against(&img, &known), Ok(()));

        // One flipped byte: same size, different hash.
        let mut changed = file.clone();
        *changed.last_mut().unwrap() ^= 1;
        changed[0x400] ^= 1;
        let img2 = Image::from_file(&changed).unwrap();
        match verify_build_against(&img2, &known) {
            Err(BuildError::Unknown {
                file_version,
                size,
                sha256,
                supported,
            }) => {
                assert_eq!(file_version.as_deref(), Some("1.3.3.0"));
                assert_eq!(size, file.len() as u64);
                assert_ne!(sha256, hex);
                assert_eq!(supported, "t");
            }
            other => panic!("expected refusal, got {other:?}"),
        }
        // Right hash, wrong size is also refused.
        let wrong_size = [KnownBuild {
            version: "t",
            size: 1,
            sha256: leaked,
        }];
        assert!(verify_build_against(&img, &wrong_size).is_err());
        // The real table does not know a synthetic image.
        assert!(matches!(
            verify_build(&img),
            Err(BuildError::Unknown { .. })
        ));
        // Mapped images cannot be identified.
        let mapped = map(&file);
        let m = Image::from_memory(&mapped, BASE).unwrap();
        assert_eq!(
            verify_build_against(&m, &known),
            Err(BuildError::NeedsFileImage)
        );
    }

    #[test]
    fn sha256_known_vector() {
        let file = build_pe(&[(".text", EXEC, vec![0x90; 16])]);
        let img = Image::from_file(&file).unwrap();
        let a = GameBuild::from_image(&img).unwrap();
        assert_eq!(a.sha256, <[u8; 32]>::from(Sha256::digest(&file)));
        let abc: [u8; 32] = Sha256::digest(b"abc").into();
        let hex: String = abc.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    /// Image with `.text`, `.rdata` (COL + vtable) and `.data` (type descriptor).
    fn rtti_image(classes: &[(&str, bool)]) -> Vec<u8> {
        // RVAs: .text 0x1000, .rdata 0x2000, .data 0x3000.
        let mut rdata = vec![0u8; 0x400];
        let mut data = vec![0u8; 0x400];
        for (k, (name, with_vtable)) in classes.iter().enumerate() {
            let td = 0x3000 + (k as u32) * 0x80;
            let o = (td - 0x3000) as usize;
            data[o + 16..o + 16 + 4].copy_from_slice(b".?AV");
            data[o + 20..o + 20 + name.len()].copy_from_slice(name.as_bytes());
            data[o + 20 + name.len()..o + 20 + name.len() + 3].copy_from_slice(b"@@\0");
            let col = 0x2000 + (k as u32) * 0x80;
            let c = (col - 0x2000) as usize;
            rdata[c..c + 4].copy_from_slice(&1u32.to_le_bytes());
            rdata[c + 12..c + 16].copy_from_slice(&td.to_le_bytes());
            rdata[c + 20..c + 24].copy_from_slice(&col.to_le_bytes());
            if *with_vtable {
                let v = c + 0x40;
                rdata[v..v + 8].copy_from_slice(&(BASE + u64::from(col)).to_le_bytes());
                rdata[v + 8..v + 16].copy_from_slice(&(BASE + 0x1040).to_le_bytes());
                rdata[v + 16..v + 24].copy_from_slice(&(BASE + 0x1050).to_le_bytes());
            }
        }
        build_pe(&[
            (".text", EXEC, vec![0x90; 0x100]),
            (".rdata", DATA, rdata),
            (".data", DATA, data),
        ])
    }

    #[test]
    fn rtti_vtable_lookup() {
        let file = rtti_image(&[("Alpha", true), ("Beta", true), ("Alpha2", false)]);
        let img = Image::from_file(&file).unwrap();
        assert_eq!(find_vtable(&img, "Alpha"), Ok(0x2000 + 0x40 + 8));
        assert_eq!(find_vtable(&img, "Beta"), Ok(0x2000 + 0x80 + 0x40 + 8));
        // Type descriptor and locator exist but nothing points to the locator.
        assert_eq!(find_vtable(&img, "Alpha2"), Err(SigError::NotFound));
        // A prefix of another name must not match.
        assert_eq!(find_vtable(&img, "Alph"), Err(SigError::NotFound));
        assert_eq!(find_vtable(&img, "Gamma"), Err(SigError::NotFound));
    }

    #[test]
    fn rtti_vtable_in_mapped_image_uses_load_base() {
        let file = rtti_image(&[("Alpha", true)]);
        let mut mapped = map(&file);
        // Rebase the absolute pointers as the loader would.
        let delta: u64 = 0x1000_0000;
        let v = 0x2000 + 0x40;
        for k in 0..3 {
            let o = v + k * 8;
            let p = u64::from_le_bytes(mapped[o..o + 8].try_into().unwrap()) + delta;
            mapped[o..o + 8].copy_from_slice(&p.to_le_bytes());
        }
        let img = Image::from_memory(&mapped, BASE + delta).unwrap();
        assert_eq!(find_vtable(&img, "Alpha"), Ok(0x2048));
    }

    #[test]
    fn rtti_duplicate_vtables_are_ambiguous() {
        let mut file = rtti_image(&[("Alpha", true)]);
        // Copy the vtable a second time inside .rdata (raw offset of .rdata is
        // 0x400 + 0x200 for .text).
        let base = 0x400 + 0x200 + 0x40;
        let vt: Vec<u8> = file[base..base + 24].to_vec();
        file[base + 0x100..base + 0x100 + 24].copy_from_slice(&vt);
        let img = Image::from_file(&file).unwrap();
        assert_eq!(
            find_vtable(&img, "Alpha"),
            Err(SigError::Ambiguous { count: 2 })
        );
    }

    #[test]
    fn signature_table_is_well_formed() {
        let mut names = std::collections::HashSet::new();
        for s in SIGNATURES {
            assert!(names.insert(s.name), "duplicate {}", s.name);
            let p = Pattern::parse(s.pattern).unwrap_or_else(|e| panic!("{}: {e}", s.name));
            assert!(p.len() >= 12, "{} too short to be selective", s.name);
            if let Resolve::RipRelative {
                disp_offset,
                instr_len,
            }
            | Resolve::Call {
                disp_offset,
                instr_len,
            } = s.resolve
            {
                assert!(
                    u32::from(disp_offset) + 4 <= u32::from(instr_len),
                    "{}",
                    s.name
                );
                assert!(p.len() >= usize::from(disp_offset) + 4, "{}", s.name);
            }
        }
        for v in VTABLES {
            assert!(names.insert(v.name), "duplicate {}", v.name);
        }
        let mut hashes = std::collections::HashSet::new();
        for k in KNOWN_BUILDS {
            assert_eq!(k.sha256.len(), 64);
            assert!(
                k.sha256
                    .bytes()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            );
            assert!(hashes.insert(k.sha256));
        }
    }
}
