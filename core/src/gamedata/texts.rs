//! Effect and relic names from the game's English text bundle (ADR 0003).

use std::collections::HashMap;
use std::path::Path;

use crate::gamedata::archive::{
    ArchiveError, GameArchives, decompress_dcx, is_dcx, le_i32, le_i64, read_bnd4,
};

/// Archive path of the bundle holding item, relic and effect texts.
pub const ITEM_BUNDLE: &str = "/msg/engus/item_dlc01.msgbnd.dcx";

/// Archive path of the bundle holding menu texts (relic colour names).
pub const MENU_BUNDLE: &str = "/msg/engus/menu_dlc01.msgbnd.dcx";

/// `CL_MenuText` id of the name of relic colour 0; colours 0-3 follow in
/// order (Red, Blue, Yellow, Green). The numbering comes from the game's own
/// relic menu strings, which list the four colours consecutively; no param
/// links a colour id to a text id, so this is the best available evidence.
pub const COLOUR_TEXT_BASE: i32 = 136_026;

/// Parses a version-2 FMG into `(id, text)` pairs. Entries without text are
/// skipped.
pub fn parse_fmg(data: &[u8]) -> Result<Vec<(i32, String)>, ArchiveError> {
    let err = || ArchiveError::Format {
        what: "FMG",
        detail: "truncated".into(),
    };
    let groups = usize::try_from(le_i32(data, 0x0c).ok_or_else(err)?).map_err(|_| err())?;
    let table = usize::try_from(le_i64(data, 0x18).ok_or_else(err)?).map_err(|_| err())?;
    let mut out = Vec::new();
    for g in 0..groups {
        let at = 0x28 + g * 16;
        let first_index = le_i32(data, at).ok_or_else(err)?;
        let first_id = le_i32(data, at + 4).ok_or_else(err)?;
        let last_id = le_i32(data, at + 8).ok_or_else(err)?;
        for (k, id) in (first_id..=last_id).enumerate() {
            let index = first_index as usize + k;
            let off = le_i64(data, table + index * 8).ok_or_else(err)?;
            if off <= 0 {
                continue;
            }
            let tail = data.get(off as usize..).ok_or_else(err)?;
            let units: Vec<u16> = tail
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .take_while(|&u| u != 0)
                .collect();
            if !units.is_empty() {
                out.push((id, String::from_utf16_lossy(&units)));
            }
        }
    }
    Ok(out)
}

/// Relic, effect and vessel names and descriptions.
#[derive(Debug, Default)]
pub struct Texts {
    effects: HashMap<i32, String>,
    relics: HashMap<i32, String>,
    /// `GoodsName`, keyed by goods id (vessels are goods).
    goods: HashMap<i32, String>,
    /// `AttachEffectInfo`, keyed by `attachTextId`.
    effect_info: HashMap<i32, String>,
    /// `AntiqueCaption`, keyed by relic row id.
    relic_captions: HashMap<i32, String>,
    /// `CL_MenuText` entries for the colour names.
    colours: HashMap<i32, String>,
}

/// Which table a bundle entry feeds.
enum Table {
    Effects,
    Relics,
    Goods,
    EffectInfo,
    RelicCaptions,
    Menu,
}

fn table_for(stem: &str) -> Option<Table> {
    Some(match stem {
        "attacheffectname" | "attacheffectname_dlc01" => Table::Effects,
        "antiquename" | "antiquename_dlc01" => Table::Relics,
        "goodsname" | "goodsname_dlc01" => Table::Goods,
        "attacheffectinfo" | "attacheffectinfo_dlc01" => Table::EffectInfo,
        "antiquecaption" | "antiquecaption_dlc01" => Table::RelicCaptions,
        "cl_menutext" | "cl_menutext_dlc01" => Table::Menu,
        _ => return None,
    })
}

impl Texts {
    /// Reads the English item bundle from the install's `Game` folder.
    pub fn load(game_dir: &Path) -> Result<Self, ArchiveError> {
        let archives = GameArchives::open(game_dir)?;
        let mut texts = Self::from_bundle(&archives.read(ITEM_BUNDLE)?)?;
        // Colour names are optional: a missing menu bundle only loses them.
        if let Ok(menu) = archives.read(MENU_BUNDLE) {
            texts.add_bundle(&menu)?;
        }
        Ok(texts)
    }

    /// Builds the tables from the item bundle bytes (DCX or plain BND4).
    pub fn from_bundle(bundle: &[u8]) -> Result<Self, ArchiveError> {
        let mut texts = Self::default();
        texts.add_bundle(bundle)?;
        Ok(texts)
    }

    /// Adds the tables found in one more bundle (the menu bundle, say).
    pub fn add_bundle(&mut self, bundle: &[u8]) -> Result<(), ArchiveError> {
        let plain;
        let bnd = if is_dcx(bundle) {
            plain = decompress_dcx(bundle)?;
            &plain
        } else {
            bundle
        };
        for entry in read_bnd4(bnd)? {
            let stem = entry
                .name
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            let stem = stem.strip_suffix(".fmg").unwrap_or(&stem);
            let Some(table) = table_for(stem) else {
                continue;
            };
            let data = if is_dcx(&entry.data) {
                decompress_dcx(&entry.data)?
            } else {
                entry.data
            };
            let pairs = parse_fmg(&data)?;
            match table {
                Table::Effects => self.effects.extend(pairs),
                Table::Relics => self.relics.extend(pairs),
                Table::Goods => self.goods.extend(pairs),
                Table::EffectInfo => self.effect_info.extend(pairs),
                Table::RelicCaptions => self.relic_captions.extend(pairs),
                Table::Menu => self.colours.extend(
                    pairs
                        .into_iter()
                        .filter(|(id, _)| (COLOUR_TEXT_BASE..COLOUR_TEXT_BASE + 4).contains(id)),
                ),
            }
        }
        Ok(())
    }

    /// Effect name for an `AttachEffectParam.attachTextId` (not the effect id).
    pub fn effect_name(&self, text_id: i32) -> Option<&str> {
        self.effects.get(&text_id).map(String::as_str)
    }

    /// Relic name for an `EquipParamAntique` row id.
    pub fn relic_name(&self, item_id: i32) -> Option<&str> {
        self.relics.get(&item_id).map(String::as_str)
    }

    /// Vessel name for `VesselParam::goods_id`.
    pub fn vessel_name(&self, goods_id: i32) -> Option<&str> {
        self.goods.get(&goods_id).map(String::as_str)
    }

    /// Effect description for an `AttachEffectParam.attachTextId`.
    pub fn effect_description(&self, text_id: i32) -> Option<&str> {
        self.effect_info.get(&text_id).map(String::as_str)
    }

    /// Relic caption (flavour text) for an `EquipParamAntique` row id.
    pub fn relic_caption(&self, item_id: i32) -> Option<&str> {
        self.relic_captions.get(&item_id).map(String::as_str)
    }

    /// Colour name for relic colours 0-3 (the game has no text for 4 = any).
    pub fn colour_name(&self, colour: i32) -> Option<&str> {
        self.colours
            .get(&(COLOUR_TEXT_BASE.checked_add(colour)?))
            .map(String::as_str)
    }

    #[cfg(test)]
    fn from_maps(effects: HashMap<i32, String>, relics: HashMap<i32, String>) -> Self {
        Self {
            effects,
            relics,
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a v2 FMG from groups of `(first_id, texts)`.
    pub(crate) fn synthetic_fmg(groups: &[(i32, &[&str])]) -> Vec<u8> {
        let total: usize = groups.iter().map(|g| g.1.len()).sum();
        let table = 0x28 + groups.len() * 16;
        let mut strings = Vec::new();
        let mut offsets = Vec::new();
        let text_base = table + total * 8;
        for (_, texts) in groups {
            for t in *texts {
                if t.is_empty() {
                    offsets.push(0i64);
                    continue;
                }
                offsets.push((text_base + strings.len()) as i64);
                for u in t.encode_utf16() {
                    strings.extend_from_slice(&u.to_le_bytes());
                }
                strings.extend_from_slice(&[0, 0]);
            }
        }
        let mut b = vec![0u8; 0x28];
        b[0x0c..0x10].copy_from_slice(&(groups.len() as i32).to_le_bytes());
        b[0x10..0x14].copy_from_slice(&(total as i32).to_le_bytes());
        b[0x18..0x20].copy_from_slice(&(table as i64).to_le_bytes());
        let mut index = 0i32;
        for (first, texts) in groups {
            for v in [index, *first, *first + texts.len() as i32 - 1, 0] {
                b.extend_from_slice(&v.to_le_bytes());
            }
            index += texts.len() as i32;
        }
        for o in offsets {
            b.extend_from_slice(&o.to_le_bytes());
        }
        b.extend_from_slice(&strings);
        b
    }

    #[test]
    fn fmg_groups_and_gaps() {
        let fmg = synthetic_fmg(&[(100, &["a", "", "c"]), (5000, &["Delicate Burning Scene"])]);
        let got = parse_fmg(&fmg).unwrap();
        assert_eq!(
            got,
            vec![
                (100, "a".to_string()),
                (102, "c".to_string()),
                (5000, "Delicate Burning Scene".to_string())
            ]
        );
        assert!(parse_fmg(&fmg[..0x30]).is_err());
    }

    #[test]
    fn lookups() {
        let texts = Texts::from_maps(
            HashMap::from([(7, "Vigor +1".into())]),
            HashMap::from([(1000, "Burning Scene".into())]),
        );
        assert_eq!(texts.effect_name(7), Some("Vigor +1"));
        assert_eq!(texts.relic_name(1000), Some("Burning Scene"));
        assert_eq!(texts.effect_name(1000), None);
    }

    #[test]
    fn bundle_selects_name_fmgs() {
        let effects = synthetic_fmg(&[(7, &["Vigor +1"])]);
        let relics = synthetic_fmg(&[(1000, &["Burning Scene"])]);
        let dlc = synthetic_fmg(&[(2000, &["Dlc Scene"])]);
        let other = synthetic_fmg(&[(1, &["ignored"])]);
        let goods = synthetic_fmg(&[(9600, &["Wylder's Urn"])]);
        let info = synthetic_fmg(&[(7, &["Raises vigor."])]);
        let caption = synthetic_fmg(&[(1000, &["A burning memory."])]);
        let menu = synthetic_fmg(&[(
            136_025,
            &["Show sorted", "Red", "Blue", "Yellow", "Green", "Small"],
        )]);
        let files = [
            ("N:\\x\\AttachEffectName.fmg", effects),
            ("N:\\x\\AntiqueName.fmg", relics),
            ("N:\\x\\AntiqueName_dlc01.fmg", dlc),
            ("N:\\x\\GoodsName.fmg", goods),
            ("N:\\x\\AttachEffectInfo.fmg", info),
            ("N:\\x\\AntiqueCaption.fmg", caption),
            ("N:\\x\\CL_MenuText.fmg", menu),
            ("N:\\x\\WeaponName.fmg", other),
        ];
        let mut b = vec![0u8; 0x40 + files.len() * 36];
        b[..4].copy_from_slice(b"BND4");
        b[0x0c..0x10].copy_from_slice(&(files.len() as i32).to_le_bytes());
        b[0x10..0x18].copy_from_slice(&0x40i64.to_le_bytes());
        b[0x20..0x28].copy_from_slice(&36i64.to_le_bytes());
        b[0x30] = 1;
        b[0x31] = 0x74;
        for (i, (name, data)) in files.iter().enumerate() {
            let name_at = b.len();
            for u in name.encode_utf16() {
                b.extend_from_slice(&u.to_le_bytes());
            }
            b.extend_from_slice(&[0, 0]);
            let data_at = b.len();
            b.extend_from_slice(data);
            let e = 0x40 + i * 36;
            b[e + 8..e + 16].copy_from_slice(&(data.len() as i64).to_le_bytes());
            b[e + 24..e + 28].copy_from_slice(&(data_at as i32).to_le_bytes());
            b[e + 28..e + 32].copy_from_slice(&(i as i32).to_le_bytes());
            b[e + 32..e + 36].copy_from_slice(&(name_at as i32).to_le_bytes());
        }
        let texts = Texts::from_bundle(&b).unwrap();
        assert_eq!(texts.effect_name(7), Some("Vigor +1"));
        assert_eq!(texts.relic_name(1000), Some("Burning Scene"));
        assert_eq!(texts.relic_name(2000), Some("Dlc Scene"));
        assert_eq!(texts.relic_name(1), None);
        assert_eq!(texts.vessel_name(9600), Some("Wylder's Urn"));
        assert_eq!(texts.effect_description(7), Some("Raises vigor."));
        assert_eq!(texts.relic_caption(1000), Some("A burning memory."));
        assert_eq!(texts.colour_name(0), Some("Red"));
        assert_eq!(texts.colour_name(3), Some("Green"));
        assert_eq!(texts.colour_name(4), None);
        assert_eq!(texts.colour_name(-1), None);
    }

    #[test]
    fn real_install_names() {
        let Ok(dir) = std::env::var("NR_GAME_DIR") else {
            return;
        };
        let texts = Texts::load(Path::new(&dir)).unwrap();
        assert!(texts.effects.len() > 300, "{}", texts.effects.len());
        assert!(texts.relics.len() > 200, "{}", texts.relics.len());
        assert!(texts.goods.len() > 500, "{}", texts.goods.len());
        assert!(texts.effect_info.len() > 100, "{}", texts.effect_info.len());
        let names: Vec<_> = (0..4).map(|c| texts.colour_name(c)).collect();
        assert_eq!(
            names,
            [Some("Red"), Some("Blue"), Some("Yellow"), Some("Green")]
        );
    }

    #[test]
    fn real_install_vessels_are_named() {
        let Ok(dir) = std::env::var("NR_GAME_DIR") else {
            return;
        };
        let dir = Path::new(&dir);
        let texts = Texts::load(dir).unwrap();
        let regulation =
            crate::gamedata::regulation::Regulation::open(dir.join("regulation.bin")).unwrap();
        let (named, unnamed): (Vec<_>, Vec<_>) = regulation
            .vessels()
            .partition(|v| texts.vessel_name(v.goods_id).is_some());
        eprintln!("vessels named {}, unnamed {}", named.len(), unnamed.len());
        assert!(!named.is_empty());
        assert!(unnamed.is_empty(), "unnamed vessels: {unnamed:?}");
    }
}
