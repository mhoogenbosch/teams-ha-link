//! Fonts from the PC itself (Segoe UI on Windows), read at start and never bundled. A bad
//! font file can stop or freeze the app in epaint 0.38.1: a file its parsers refuse makes
//! it panic while building the font family (`text/family.rs`), and the panic hook ends the
//! app; a file they accept with a broken `head` table is worse, because the parsers then
//! assume units per em 0 or a missing head, which gives an invalid glyph scale when text is
//! drawn: a panic in a debug build, from the `debug_assert` in `text/glyph_atlas.rs:161`.
//! What such a file does in a release build has not been measured. Units per em 1 makes
//! drawing hang at full CPU. So a file is read with a size limit and checked here first;
//! on any problem the bundled font stays.

use std::io::Read;
use std::path::Path;

/// Largest font file that is read. Segoe UI is about 1 MB.
pub const MAX_FONT_BYTES: u64 = 32 * 1024 * 1024;

/// Reads `path`, at most [`MAX_FONT_BYTES`].
pub fn read(path: &Path) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    if len > MAX_FONT_BYTES {
        return Err(format!("{len} bytes, more than the limit"));
    }
    let mut data = Vec::new();
    file.take(MAX_FONT_BYTES + 1)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    if data.len() as u64 > MAX_FONT_BYTES {
        return Err("grew past the limit while reading".into());
    }
    Ok(data)
}

fn u16_at(d: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(d.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(at..at + 4)?.try_into().ok()?))
}

/// Checks that `data` is a complete single OpenType/TrueType font: the header, every table
/// inside the file, the tables text layout needs, and a sane `head` (magic number, units
/// per em 16 to 16384). egui's parsers only read the header and the table directory and
/// take defaults for the rest, so this check, not the parser, keeps a damaged `head` (and
/// with it the panic or hang while drawing) out.
pub fn check(data: &[u8]) -> Result<(), &'static str> {
    const TRUETYPE: u32 = 0x0001_0000;
    const OTTO: u32 = u32::from_be_bytes(*b"OTTO");
    const TRUE: u32 = u32::from_be_bytes(*b"true");
    let version = u32_at(data, 0).ok_or("too short")?;
    if ![TRUETYPE, OTTO, TRUE].contains(&version) {
        return Err("not a single TrueType or OpenType font");
    }
    let count = usize::from(u16_at(data, 4).ok_or("too short")?);
    if count == 0 || 12 + 16 * count > data.len() {
        return Err("table directory missing or cut off");
    }
    let mut tables = Vec::with_capacity(count);
    for i in 0..count {
        let rec = 12 + 16 * i;
        let tag: [u8; 4] = data[rec..rec + 4].try_into().map_err(|_| "bad record")?;
        let offset = u64::from(u32_at(data, rec + 8).ok_or("bad record")?);
        let length = u64::from(u32_at(data, rec + 12).ok_or("bad record")?);
        if offset + length > data.len() as u64 {
            return Err("a table lies outside the file");
        }
        // Both fit in usize: they are inside `data`.
        tables.push((tag, offset as usize, length as usize));
    }
    let table = |tag: &[u8; 4]| tables.iter().find(|t| &t.0 == tag).map(|t| (t.1, t.2));
    for tag in [b"cmap", b"head", b"hhea", b"hmtx", b"maxp"] {
        if table(tag).is_none() {
            return Err("a required table is missing");
        }
    }
    let outlines = (table(b"glyf").is_some() && table(b"loca").is_some())
        || table(b"CFF ").is_some()
        || table(b"CFF2").is_some();
    if !outlines {
        return Err("no glyph outlines");
    }
    let (head, head_len) = table(b"head").ok_or("no head")?;
    if head_len < 54 || u32_at(data, head + 12) != Some(0x5F0F_3CF5) {
        return Err("head table damaged");
    }
    let units = u16_at(data, head + 18).ok_or("head table damaged")?;
    if !(16..=16384).contains(&units) {
        return Err("head table damaged");
    }
    if table(b"hhea").is_some_and(|(_, l)| l < 36) || table(b"maxp").is_some_and(|(_, l)| l < 6) {
        return Err("a required table is too short");
    }
    Ok(())
}

/// The first of `names` in `dir` that can be read and passes [`check`]; `None` (logged)
/// when none does.
pub fn load(dir: &Path, names: &[&str]) -> Option<Vec<u8>> {
    for name in names {
        let path = dir.join(name);
        match read(&path).and_then(|d| check(&d).map(|()| d).map_err(str::to_owned)) {
            Ok(data) => return Some(data),
            Err(e) => tracing::info!(font = name, error = %e, "system font not used"),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::ui::theme;

    /// A real font: the smallest one egui bundles that passes the check.
    fn bundled() -> Vec<u8> {
        let defs = egui::FontDefinitions::default();
        defs.font_data
            .values()
            .map(|d| (*d.font).as_ref().to_vec())
            .filter(|d| check(d).is_ok())
            .min_by_key(Vec::len)
            .expect("egui bundles fonts")
    }

    /// Tag, offset, length and record position of every table.
    fn tables(d: &[u8]) -> Vec<([u8; 4], usize, usize, usize)> {
        let count = usize::from(u16_at(d, 4).unwrap());
        (0..count)
            .map(|i| {
                let rec = 12 + 16 * i;
                let tag = d[rec..rec + 4].try_into().unwrap();
                let off = u32_at(d, rec + 8).unwrap() as usize;
                let len = u32_at(d, rec + 12).unwrap() as usize;
                (tag, off, len, rec)
            })
            .collect()
    }

    fn with_units(d: &[u8], units: u16) -> Vec<u8> {
        let mut d = d.to_vec();
        let head = tables(&d).into_iter().find(|t| &t.0 == b"head").unwrap().1;
        d[head + 18..head + 20].copy_from_slice(&units.to_be_bytes());
        d
    }

    /// The smallest font the check takes: the needed tables, all zero but the head.
    fn minimal() -> Vec<u8> {
        let tags: [&[u8; 4]; 7] = [
            b"cmap", b"glyf", b"head", b"hhea", b"hmtx", b"loca", b"maxp",
        ];
        let dir = 12 + 16 * tags.len();
        let mut d = vec![0u8; dir + 64 * tags.len()];
        d[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        d[4..6].copy_from_slice(&(tags.len() as u16).to_be_bytes());
        for (i, tag) in tags.iter().enumerate() {
            let (rec, off) = (12 + 16 * i, dir + 64 * i);
            d[rec..rec + 4].copy_from_slice(*tag);
            d[rec + 8..rec + 12].copy_from_slice(&(off as u32).to_be_bytes());
            d[rec + 12..rec + 16].copy_from_slice(&64u32.to_be_bytes());
            if *tag == b"head" {
                d[off + 12..off + 16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
                d[off + 18..off + 20].copy_from_slice(&1000u16.to_be_bytes());
            }
        }
        d
    }

    /// Draws text in a real frame (laid out, rasterised, tessellated) with `data` as both
    /// system fonts, like the window does.
    fn draw_with(data: &[u8]) {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        theme::set_fonts(&ctx, Some(data.to_vec()), Some(data.to_vec()));
        for _ in 0..2 {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.label("Teams HA Link: Overzicht 0123456789 fi AV To");
                ui.label(
                    egui::RichText::new("Ge\u{ef}nstalleerd \u{e9}\u{e9}n \u{20ac}")
                        .size(22.0)
                        .family(theme::strong_family()),
                );
                ui.label(egui::RichText::new("small text").small());
                let _ = theme::primary_button(ui, "Opslaan");
            });
            let _ = ctx.tessellate(std::mem::take(&mut out.shapes), out.pixels_per_point);
            // No renderer here; egui checks that the font texture was handed over.
            out.textures_delta.clear();
        }
    }

    /// egui's parsers take a font with a damaged `head` and then panic or hang while
    /// drawing (#121 review): the check must refuse those, and everything it does take
    /// must draw.
    #[test]
    fn what_the_check_takes_draws() {
        let good = bundled();
        assert!(check(&with_units(&good, 0)).is_err());
        assert!(check(&with_units(&good, 1)).is_err());
        let mut no_head = good.clone();
        let rec = tables(&good)
            .into_iter()
            .find(|t| &t.0 == b"head")
            .unwrap()
            .3;
        no_head[rec..rec + 4].copy_from_slice(b"xxxx");
        assert!(check(&no_head).is_err());

        let mut cases = vec![minimal(), with_units(&good, 16), with_units(&good, 16384)];
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        for (tag, off, len, _) in tables(&good) {
            // Keep the head's magic number and units per em; the check needs those.
            let keep = if &tag == b"head" { 20.min(len) } else { 0 };
            let mut zero = good.clone();
            zero[off + keep..off + len].fill(0);
            let mut random = good.clone();
            for b in &mut random[off + keep..off + len] {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                *b = seed as u8;
            }
            cases.extend([zero, random]);
        }
        let mut drawn = 0;
        for c in &cases {
            if check(c).is_ok() {
                draw_with(c);
                drawn += 1;
            }
        }
        assert!(drawn > 10, "only {drawn} cases passed the check");
    }

    #[test]
    fn a_real_font_passes_and_damaged_ones_do_not() {
        let good = bundled();
        assert_eq!(check(&good), Ok(()));
        assert!(check(&[]).is_err());
        assert!(check(&good[..good.len() / 2]).is_err());
        assert!(check(&good[..40]).is_err());
        let rubbish: Vec<u8> = (0..4096u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        assert!(check(&rubbish).is_err());
        // A font header with rubbish behind it.
        let mut fake = good[..12].to_vec();
        fake.extend_from_slice(&rubbish);
        assert!(check(&fake).is_err());
    }

    #[test]
    fn missing_damaged_and_good_files() {
        let dir = std::env::temp_dir().join(format!("thl-sysfont-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let good = bundled();
        std::fs::write(dir.join("empty.ttf"), b"").unwrap();
        std::fs::write(dir.join("cut.ttf"), &good[..good.len() / 3]).unwrap();
        std::fs::write(dir.join("rubbish.ttf"), b"this is not a font at all").unwrap();
        std::fs::write(dir.join("good.ttf"), &good).unwrap();
        for bad in ["missing.ttf", "empty.ttf", "cut.ttf", "rubbish.ttf"] {
            assert!(load(&dir, &[bad]).is_none(), "{bad}");
        }
        // The first usable one of a list wins.
        assert_eq!(
            load(&dir, &["missing.ttf", "cut.ttf", "good.ttf"]),
            Some(good)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// With damaged files the window still draws, with the bundled font; with a good one
    /// it draws with that font in front.
    #[test]
    fn a_frame_draws_with_damaged_or_good_files() {
        let good = bundled();
        let cut = good[..good.len() / 2].to_vec();
        for (regular, semibold) in [
            (Some(b"rubbish".to_vec()), Some(Vec::new())),
            (Some(cut), None),
            (Some(good.clone()), Some(good)),
        ] {
            let ctx = egui::Context::default();
            super::super::theme::install(&ctx);
            let regular = regular.filter(|d| check(d).is_ok());
            let semibold = semibold.filter(|d| check(d).is_ok());
            super::super::theme::set_fonts(&ctx, regular, semibold);
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.label("Teams HA Link");
                ui.label(
                    egui::RichText::new("Overzicht").family(super::super::theme::strong_family()),
                );
            });
            // No renderer here; egui checks that the font texture was handed over.
            out.textures_delta.clear();
        }
    }
}
