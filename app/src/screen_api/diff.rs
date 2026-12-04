//! Differential analysis of dialog-object captures (issue #28).
//!
//! Two questions, one algorithm. Given two sets of captures (A and B) of the
//! same persistent objects, a 4-byte aligned word is a **candidate** when it is
//! constant across every capture of A, constant across every capture of B, and
//! different between A and B. Words that vary inside one set are noise and only
//! counted. For "is the relic list open" A is the closed set (title, hold) and
//! B the open set; for "which hero is shown" A and B are two captures of the
//! relic screen showing different heroes.
//!
//! Candidates are ranked by how much they look like a state: `0`/`1` flags
//! first, then small integers, values equal to the hero (number or zero-based
//! index, or a current vessel id given by the caller) and so on. Words that are
//! halves of a pointer-like 8-byte value are listed separately.

use std::collections::BTreeMap;

use serde::Serialize;

use nr_proto::CapturedObject;

use crate::modlink::CaptureRecord;

/// Most candidates listed per object (and per pointer-like list).
const TOP: usize = 20;

/// What the caller knows about the two sets, for scoring.
#[derive(Debug, Clone, Copy, Default)]
pub struct Hints {
    /// Hero number shown in set A (1-10).
    pub hero_a: Option<u8>,
    /// Hero number shown in set B.
    pub hero_b: Option<u8>,
    /// Current vessel id of the hero in A (from the save).
    pub vessel_a: Option<u32>,
    /// Current vessel id of the hero in B.
    pub vessel_b: Option<u32>,
}

/// A word that is constant within each set and differs between them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Candidate {
    /// Byte offset in the object, hex.
    pub offset: String,
    /// The value in set A.
    pub a: u32,
    /// The value in set B.
    pub b: u32,
    /// Ranking score, higher is more state-like.
    pub score: u32,
    /// Why it scored so.
    pub reason: String,
}

/// The comparison of one object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ObjectDiff {
    /// Class name.
    pub class: String,
    /// Address, hex.
    pub address: String,
    /// Words compared (all captures of both sets cover them).
    pub words_compared: usize,
    /// Words that vary within set A.
    pub noise_a: usize,
    /// Words that vary within set B.
    pub noise_b: usize,
    /// Number of candidates (the list below is capped).
    pub candidate_count: usize,
    /// The best candidates.
    pub candidates: Vec<Candidate>,
    /// Candidates that are halves of pointer-like values (capped).
    pub pointer_like: Vec<Candidate>,
    /// Remarks (the object is missing from a capture, ...).
    pub notes: Vec<String>,
}

/// The comparison of all objects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    /// Captures in set A.
    pub captures_a: usize,
    /// Captures in set B.
    pub captures_b: usize,
    /// Per object.
    pub objects: Vec<ObjectDiff>,
    /// One line per object that has candidates.
    pub summary: Vec<String>,
}

fn word(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().expect("4 bytes"))
}

/// A user-mode pointer: 8-aligned, low half at least 0x10000, high half below
/// 0x8000. A flag or small integer in the high half of a zero low half is not.
fn pointer_like(v: u64) -> bool {
    let (lo, hi) = (v as u32, (v >> 32) as u32);
    lo >= 0x1_0000 && hi < 0x8000 && lo.is_multiple_of(8)
}

fn score(a: u32, b: u32, hints: &Hints, hero_bytes: &[u8]) -> (u32, String) {
    if let (Some(ha), Some(hb)) = (hints.hero_a, hints.hero_b) {
        if a == u32::from(ha) && b == u32::from(hb) {
            return (200, "equals the hero numbers".into());
        }
        if a == u32::from(ha).wrapping_sub(1) && b == u32::from(hb).wrapping_sub(1) {
            return (150, "equals the zero-based hero indexes".into());
        }
    }
    if let (Some(va), Some(vb)) = (hints.vessel_a, hints.vessel_b)
        && a == va
        && b == vb
    {
        return (200, "equals the current vessel ids".into());
    }
    if a <= 1 && b <= 1 {
        let hero = hero_bytes.contains(&(a as u8)) || hero_bytes.contains(&(b as u8));
        return (
            100,
            format!("0/1 flag{}", if hero { " (also a hero byte)" } else { "" }),
        );
    }
    if a <= 0xFF && b <= 0xFF {
        let hero = hero_bytes.contains(&(a as u8)) || hero_bytes.contains(&(b as u8));
        return (
            if hero { 70 } else { 60 },
            format!(
                "small integers{}",
                if hero {
                    ", one equals the hero byte"
                } else {
                    ""
                }
            ),
        );
    }
    if a <= 0xFFFF && b <= 0xFFFF {
        return (30, "16-bit values".into());
    }
    (10, "other".into())
}

/// Compares set `a` with set `b`. Objects are matched by (class, address) and
/// must be present with enough bytes in every capture of both sets.
pub fn diff<'a>(a: &[&'a CaptureRecord], b: &[&'a CaptureRecord], hints: &Hints) -> Report {
    let mut report = Report {
        captures_a: a.len(),
        captures_b: b.len(),
        objects: Vec::new(),
        summary: Vec::new(),
    };
    let (Some(first_a), Some(_)) = (a.first(), b.first()) else {
        return report;
    };
    let hero_bytes: Vec<u8> = a
        .iter()
        .chain(b)
        .filter_map(|c| c.snapshot.hero_byte)
        .collect();
    for obj in &first_a.snapshot.objects {
        let find = |c: &&'a CaptureRecord| -> Option<&'a CapturedObject> {
            c.snapshot
                .objects
                .iter()
                .find(|o| o.class == obj.class && o.address == obj.address)
        };
        let sa: Vec<_> = a.iter().map(find).collect();
        let sb: Vec<_> = b.iter().map(find).collect();
        let mut d = ObjectDiff {
            class: obj.class.clone(),
            address: format!("{:#x}", obj.address),
            words_compared: 0,
            noise_a: 0,
            noise_b: 0,
            candidate_count: 0,
            candidates: Vec::new(),
            pointer_like: Vec::new(),
            notes: Vec::new(),
        };
        if sa.iter().chain(&sb).any(Option::is_none) {
            d.notes
                .push("missing from at least one capture, not compared".into());
            report.objects.push(d);
            continue;
        }
        let bytes_a: Vec<&[u8]> = sa.iter().flatten().map(|o| o.bytes.as_slice()).collect();
        let bytes_b: Vec<&[u8]> = sb.iter().flatten().map(|o| o.bytes.as_slice()).collect();
        let words = bytes_a
            .iter()
            .chain(&bytes_b)
            .map(|x| x.len() / 4)
            .min()
            .unwrap_or(0);
        d.words_compared = words;
        let mut found: BTreeMap<usize, Candidate> = BTreeMap::new();
        for w in 0..words {
            let va: Vec<u32> = bytes_a.iter().map(|x| word(x, w)).collect();
            let vb: Vec<u32> = bytes_b.iter().map(|x| word(x, w)).collect();
            let ca = va.iter().all(|&x| x == va[0]);
            let cb = vb.iter().all(|&x| x == vb[0]);
            d.noise_a += usize::from(!ca);
            d.noise_b += usize::from(!cb);
            if ca && cb && va[0] != vb[0] {
                let (sc, reason) = score(va[0], vb[0], hints, &hero_bytes);
                found.insert(
                    w,
                    Candidate {
                        offset: format!("{:#x}", w * 4),
                        a: va[0],
                        b: vb[0],
                        score: sc,
                        reason,
                    },
                );
            }
        }
        let mut plain = Vec::new();
        let mut pointers = Vec::new();
        let mut seen_slots = Vec::new();
        for (w, c) in found {
            let slot = w / 2;
            let at = |bytes: &[u8]| {
                let o = slot * 8;
                bytes
                    .get(o..o + 8)
                    .map(|s| u64::from_le_bytes(s.try_into().expect("8 bytes")))
                    .unwrap_or(0)
            };
            if pointer_like(at(bytes_a[0])) || pointer_like(at(bytes_b[0])) {
                if !seen_slots.contains(&slot) {
                    seen_slots.push(slot);
                    pointers.push(c);
                }
            } else {
                plain.push(c);
            }
        }
        d.candidate_count = plain.len();
        plain.sort_by(|x, y| {
            y.score
                .cmp(&x.score)
                .then(x.offset.len().cmp(&y.offset.len()))
                .then(x.offset.cmp(&y.offset))
        });
        plain.truncate(TOP);
        pointers.truncate(TOP);
        d.candidates = plain;
        d.pointer_like = pointers;
        if let Some(best) = d.candidates.first() {
            report.summary.push(format!(
                "{} @{}: {} candidates (noise {} / {} words); best +{}: {} -> {} ({})",
                d.class,
                d.address,
                d.candidate_count,
                d.noise_a,
                d.noise_b,
                best.offset,
                best.a,
                best.b,
                best.reason
            ));
        }
        report.objects.push(d);
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use nr_proto::ObjectsSnapshot;

    fn put(bytes: &mut [u8], word_index: usize, v: u32) {
        bytes[word_index * 4..word_index * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn cap(label: &str, hero: u8, f: impl Fn(&mut [u8])) -> CaptureRecord {
        let mut bytes = vec![0u8; 0x100];
        // A stable pointer-like value at offset 0x80.
        bytes[0x80..0x88].copy_from_slice(&0x7ff6_0001_1000u64.to_le_bytes());
        f(&mut bytes);
        CaptureRecord {
            seq: 1,
            label: label.into(),
            n: 1,
            taken_unix: 0,
            snapshot: ObjectsSnapshot {
                hero_byte: Some(hero),
                objects: vec![CapturedObject {
                    class: "AntiqueEquipDialog".into(),
                    address: 0x6283288,
                    expected: 0x100,
                    bytes,
                }],
                notes: vec![],
            },
        }
    }

    #[test]
    fn a_flag_constant_in_each_set_and_different_between_them_is_found() {
        let closed1 = cap("title", 1, |b| {
            put(b, 3, 0);
            put(b, 10, 7); // changes inside the closed set: noise
        });
        let closed2 = cap("hold", 4, |b| {
            put(b, 3, 0);
            put(b, 10, 8);
        });
        let open1 = cap("relic_list", 4, |b| {
            put(b, 3, 1);
            put(b, 10, 9);
            put(b, 30, 1000); // 16-bit candidate
            b[0x80..0x88].copy_from_slice(&0x7ff6_0002_2000u64.to_le_bytes());
        });
        let open2 = cap("preset_dialog", 4, |b| {
            put(b, 3, 1);
            put(b, 10, 11);
            put(b, 30, 1000);
            b[0x80..0x88].copy_from_slice(&0x7ff6_0002_2000u64.to_le_bytes());
        });
        let r = diff(&[&closed1, &closed2], &[&open1, &open2], &Hints::default());
        assert_eq!((r.captures_a, r.captures_b), (2, 2));
        let o = &r.objects[0];
        assert_eq!(o.words_compared, 0x40);
        assert_eq!(o.noise_a, 1);
        assert_eq!(o.noise_b, 1);
        // The flag ranks first; the 16-bit change second; the pointer halves are apart.
        assert_eq!(o.candidates[0].offset, "0xc");
        assert_eq!(
            (o.candidates[0].a, o.candidates[0].b, o.candidates[0].score),
            (0, 1, 100)
        );
        assert!(
            o.candidates[0].reason.contains("hero byte"),
            "1 and 0: hero byte 1 is in the set"
        );
        assert_eq!(o.candidates[1].offset, "0x78");
        assert_eq!(o.candidate_count, 2);
        assert_eq!(o.pointer_like.len(), 1);
        assert_eq!(o.pointer_like[0].offset, "0x80");
        assert!(r.summary[0].contains("best +0xc: 0 -> 1"));
    }

    #[test]
    fn hero_hints_rank_words_that_equal_the_hero() {
        let duchess1 = cap("relic_list_duchess", 4, |b| {
            put(b, 5, 4);
            put(b, 6, 4000);
            put(b, 7, 3);
        });
        let duchess2 = cap("relic_list_duchess", 4, |b| {
            put(b, 5, 4);
            put(b, 6, 4000);
            put(b, 7, 3);
        });
        let ironeye = cap("relic_list_ironeye", 4, |b| {
            put(b, 5, 3);
            put(b, 6, 3001);
            put(b, 7, 2);
        });
        let hints = Hints {
            hero_a: Some(4),
            hero_b: Some(3),
            vessel_a: Some(4000),
            vessel_b: Some(3001),
        };
        let r = diff(&[&duchess1, &duchess2], &[&ironeye], &hints);
        let by = |off: &str| {
            r.objects[0]
                .candidates
                .iter()
                .find(|c| c.offset == off)
                .unwrap_or_else(|| panic!("{off}"))
        };
        assert_eq!(by("0x14").score, 200);
        assert!(by("0x14").reason.contains("hero numbers"));
        assert!(by("0x18").reason.contains("vessel"));
        assert_eq!(by("0x1c").score, 150, "zero-based 3 -> 2");
        // The selected-hero byte did not change between the sets and is not a candidate.
        let none = diff(&[&duchess1], &[&ironeye], &Hints::default());
        assert!(none.objects[0].candidates.iter().all(|c| c.score < 200));
    }

    #[test]
    fn missing_objects_and_short_captures_are_handled() {
        let a = cap("a", 1, |_| {});
        let mut b = cap("b", 1, |b| put(b, 3, 1));
        b.snapshot.objects[0].bytes.truncate(0x20);
        let r = diff(&[&a], &[&b], &Hints::default());
        assert_eq!(r.objects[0].words_compared, 8);
        assert_eq!(r.objects[0].candidates.len(), 1);
        b.snapshot.objects[0].address = 1;
        let r = diff(&[&a], &[&b], &Hints::default());
        assert!(r.objects[0].notes[0].contains("missing"));
        assert!(diff(&[], &[&b], &Hints::default()).objects.is_empty());
        assert!(diff(&[&a], &[], &Hints::default()).objects.is_empty());
    }
}
