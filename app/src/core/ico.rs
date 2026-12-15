//! Minimal reader for the embedded `.ico` files: picks the image entry that best fits a size.
//! Input is our own embedded artwork, but the parser is still bounds-checked.

/// One image inside an ICO file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IcoEntry<'a> {
    pub width: u32,
    pub height: u32,
    /// Raw image data (PNG or DIB), as stored.
    pub data: &'a [u8],
}

/// Lists the entries of an ICO file. Returns an empty list for malformed data.
pub fn entries(ico: &[u8]) -> Vec<IcoEntry<'_>> {
    let rd16 = |o: usize| ico.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let rd32 = |o: usize| {
        ico.get(o..o + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let (Some(0), Some(1), Some(count)) = (rd16(0), rd16(2), rd16(4)) else {
        return Vec::new();
    };
    let mut v = Vec::new();
    for i in 0..usize::from(count) {
        let base = 6 + i * 16;
        let (Some(w), Some(h)) = (ico.get(base), ico.get(base + 1)) else {
            return Vec::new();
        };
        let (Some(size), Some(off)) = (rd32(base + 8), rd32(base + 12)) else {
            return Vec::new();
        };
        let (Ok(size), Ok(off)) = (usize::try_from(size), usize::try_from(off)) else {
            continue;
        };
        let Some(data) = off.checked_add(size).and_then(|end| ico.get(off..end)) else {
            continue;
        };
        let dim = |b: u8| if b == 0 { 256 } else { u32::from(b) };
        v.push(IcoEntry {
            width: dim(*w),
            height: dim(*h),
            data,
        });
    }
    v
}

/// The smallest entry at least `size` pixels wide, else the largest one.
pub fn best_entry(ico: &[u8], size: u32) -> Option<IcoEntry<'_>> {
    let mut all = entries(ico);
    all.sort_by_key(|e| e.width);
    all.iter()
        .find(|e| e.width >= size)
        .or_else(|| all.last())
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRAY: &[u8] = include_bytes!("../../../assets/tray/tray-idle.ico");
    const APP: &[u8] = include_bytes!("../../../assets/icon/app.ico");

    #[test]
    fn reads_embedded_icons() {
        let e = entries(TRAY);
        assert_eq!(e.len(), 6);
        assert!(e.iter().all(|x| x.data.starts_with(b"\x89PNG")));
        assert_eq!(best_entry(TRAY, 20).unwrap().width, 20);
        assert_eq!(best_entry(TRAY, 30).unwrap().width, 32);
        assert_eq!(best_entry(TRAY, 100).unwrap().width, 48);
        assert_eq!(best_entry(APP, 200).unwrap().width, 256);
    }

    #[test]
    fn malformed_is_empty() {
        assert_eq!(entries(b""), vec![]);
        assert_eq!(entries(b"\0\0\x01\0\x05\0"), vec![]);
        let mut bad = TRAY.to_vec();
        bad[6 + 12] = 0xff; // first entry offset out of range
        bad[6 + 13] = 0xff;
        assert_eq!(entries(&bad).len(), 5);
        assert!(best_entry(b"junk", 16).is_none());
    }
}
