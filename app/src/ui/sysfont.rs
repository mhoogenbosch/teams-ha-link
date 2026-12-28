//! Fonts from the PC itself (Segoe UI on Windows), read at start and never bundled. egui
//! stops the app on a font file it cannot parse (epaint 0.38 panics while building the
//! font family, and the panic hook ends the app), so a file is read with a size limit and
//! checked first; on any problem the bundled font stays.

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
/// inside the file, and the tables text layout needs. Stricter than egui's own parser
/// (which reads the header and the table directory), so data that passes here does not
/// stop the app there.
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

    /// A real font: the one egui bundles.
    fn bundled() -> Vec<u8> {
        let defs = egui::FontDefinitions::default();
        let data = defs.font_data.values().next().expect("egui bundles fonts");
        (*data.font).as_ref().to_vec()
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
