//! The image of a rich toast (#59 part 2, #1). Untrusted bytes from MQTT.
//!
//! * The image arrives as base64 in the MQTT payload, never as a URL: the app fetches nothing.
//! * Only PNG and JPEG, recognised by their signature. The size and the dimensions are capped
//!   before any pixel is decoded.
//! * Decoded in Rust (`png`, `zune-jpeg` without its platform-specific `unsafe` paths), scaled
//!   down to at most [`MAX_SIDE`] pixels per side, and written as a fresh PNG by the app
//!   itself. Windows only ever reads that PNG, so its own image decoders never see the
//!   received bytes, and nothing of the original file (metadata, trailing data) survives.

use std::io::Cursor;

/// Largest decoded image file we accept (the base64 text is 4/3 of this).
pub const MAX_IMAGE_BYTES: usize = 384 * 1024;
/// Largest width or height of a received image.
pub const MAX_DIMENSION: usize = 4096;
/// Largest number of pixels of a received image (16 MiB as RGBA).
pub const MAX_PIXELS: usize = 4 * 1024 * 1024;
/// Largest side of the PNG the app writes for the toast.
pub const MAX_SIDE: usize = 768;

/// Caps on a received image, checked before any pixel is decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Largest decoded file.
    pub max_bytes: usize,
    /// Largest width or height.
    pub max_dimension: usize,
    /// Largest number of pixels.
    pub max_pixels: usize,
}

/// The caps of a rich toast's image.
pub const TOAST_LIMITS: Limits = Limits {
    max_bytes: MAX_IMAGE_BYTES,
    max_dimension: MAX_DIMENSION,
    max_pixels: MAX_PIXELS,
};

/// Why an image was refused. Holds no image data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageError {
    Base64,
    TooLarge,
    NotPngOrJpeg,
    Dimensions,
    Decode,
    Encode,
}

/// Strict standard base64 (RFC 4648 §4) with padding: no whitespace, no URL alphabet, no
/// data after the padding, and the unused bits of the last character must be zero.
pub fn decode_base64(s: &str) -> Result<Vec<u8>, ImageError> {
    decode_base64_max(s, MAX_IMAGE_BYTES)
}

/// [`decode_base64`] with its own cap on the decoded size (`max`).
pub fn decode_base64_max(s: &str, max: usize) -> Result<Vec<u8>, ImageError> {
    fn val(c: u8) -> Option<u8> {
        match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let b = s.as_bytes();
    if b.is_empty() || !b.len().is_multiple_of(4) {
        return Err(ImageError::Base64);
    }
    if b.len() / 4 * 3 > max + 2 {
        return Err(ImageError::TooLarge);
    }
    let mut out = Vec::with_capacity(b.len() / 4 * 3);
    let chunks = b.len() / 4;
    for (i, q) in b.as_chunks::<4>().0.iter().enumerate() {
        let last = i + 1 == chunks;
        let pad = q.iter().rev().take_while(|c| **c == b'=').count();
        if pad > 2 || (pad > 0 && !last) {
            return Err(ImageError::Base64);
        }
        let mut n: u32 = 0;
        for c in &q[..4 - pad] {
            n = (n << 6) | u32::from(val(*c).ok_or(ImageError::Base64)?);
        }
        match pad {
            0 => out.extend_from_slice(&[(n >> 16) as u8, (n >> 8) as u8, n as u8]),
            1 => {
                if n & 0x3 != 0 {
                    return Err(ImageError::Base64);
                }
                out.extend_from_slice(&[(n >> 10) as u8, (n >> 2) as u8]);
            }
            _ => {
                if n & 0xf != 0 {
                    return Err(ImageError::Base64);
                }
                out.push((n >> 4) as u8);
            }
        }
    }
    if out.len() > max {
        return Err(ImageError::TooLarge);
    }
    Ok(out)
}

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const JPEG_SIGNATURE: &[u8] = b"\xff\xd8\xff";

fn check_dimensions(w: usize, h: usize, l: Limits) -> Result<(), ImageError> {
    if w == 0 || h == 0 || w > l.max_dimension || h > l.max_dimension || w * h > l.max_pixels {
        return Err(ImageError::Dimensions);
    }
    Ok(())
}

/// RGBA pixels, 4 bytes per pixel, rows top to bottom.
#[derive(Clone, PartialEq, Eq)]
pub struct Rgba {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

/// Never prints the pixels (a picture must not reach a log).
impl std::fmt::Debug for Rgba {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Rgba({}x{})", self.width, self.height)
    }
}

fn decode_png(bytes: &[u8], l: Limits) -> Result<Rgba, ImageError> {
    let limits = png::Limits {
        bytes: l.max_pixels * 8,
    };
    let mut decoder = png::Decoder::new_with_limits(Cursor::new(bytes), limits);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(|_| ImageError::Decode)?;
    let (w, h) = {
        let info = reader.info();
        (info.width as usize, info.height as usize)
    };
    check_dimensions(w, h, l)?;
    let size = reader.output_buffer_size().ok_or(ImageError::Dimensions)?;
    if size > l.max_pixels * 4 {
        return Err(ImageError::Dimensions);
    }
    let mut buf = vec![0u8; size];
    let frame = reader
        .next_frame(&mut buf)
        .map_err(|_| ImageError::Decode)?;
    let (fw, fh) = (frame.width as usize, frame.height as usize);
    check_dimensions(fw, fh, l)?;
    let src = buf.get(..frame.buffer_size()).ok_or(ImageError::Decode)?;
    let data = match frame.color_type {
        png::ColorType::Rgba => src.to_vec(),
        png::ColorType::Rgb => src
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => src
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Grayscale => src.iter().flat_map(|g| [*g, *g, *g, 255]).collect(),
        // EXPAND turns palette images into RGB(A).
        png::ColorType::Indexed => return Err(ImageError::Decode),
    };
    if frame.bit_depth != png::BitDepth::Eight || data.len() != fw * fh * 4 {
        return Err(ImageError::Decode);
    }
    Ok(Rgba {
        width: fw,
        height: fh,
        data,
    })
}

fn decode_jpeg(bytes: &[u8], l: Limits) -> Result<Rgba, ImageError> {
    use zune_jpeg::zune_core::bytestream::ZCursor;
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;
    let options = DecoderOptions::default()
        .set_max_width(l.max_dimension)
        .set_max_height(l.max_dimension)
        // Only the portable code paths: no SIMD intrinsics behind `unsafe`.
        .set_use_unsafe(false)
        .jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder.decode_headers().map_err(|_| ImageError::Decode)?;
    let info = decoder.info().ok_or(ImageError::Decode)?;
    let (w, h) = (usize::from(info.width), usize::from(info.height));
    check_dimensions(w, h, l)?;
    let size = decoder.output_buffer_size().ok_or(ImageError::Decode)?;
    if size != w * h * 4 {
        return Err(ImageError::Decode);
    }
    let mut data = vec![0u8; size];
    decoder
        .decode_into(&mut data)
        .map_err(|_| ImageError::Decode)?;
    Ok(Rgba {
        width: w,
        height: h,
        data,
    })
}

/// Box-filter scaling so that neither side exceeds [`MAX_SIDE`].
fn shrink(img: Rgba) -> Rgba {
    shrink_to(img, MAX_SIDE)
}

/// Box-filter scaling so that neither side exceeds `max_side` (the camera popup, #101,
/// uses a larger side than a toast). A picture that already fits is returned as it is.
pub fn shrink_to(img: Rgba, max_side: usize) -> Rgba {
    let longest = img.width.max(img.height);
    if longest <= max_side {
        return img;
    }
    let nw = (img.width * max_side / longest).max(1);
    let nh = (img.height * max_side / longest).max(1);
    let mut out = vec![0u8; nw * nh * 4];
    for y in 0..nh {
        let y0 = y * img.height / nh;
        let y1 = ((y + 1) * img.height / nh).max(y0 + 1);
        for x in 0..nw {
            let x0 = x * img.width / nw;
            let x1 = ((x + 1) * img.width / nw).max(x0 + 1);
            let mut sum = [0u64; 4];
            for sy in y0..y1 {
                let row = sy * img.width;
                for sx in x0..x1 {
                    let p = (row + sx) * 4;
                    for (c, s) in sum.iter_mut().enumerate() {
                        *s += u64::from(img.data[p + c]);
                    }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u64;
            let o = (y * nw + x) * 4;
            for (dst, s) in out[o..o + 4].iter_mut().zip(sum) {
                *dst = (s / n) as u8;
            }
        }
    }
    Rgba {
        width: nw,
        height: nh,
        data: out,
    }
}

fn encode_png(img: &Rgba) -> Result<Vec<u8>, ImageError> {
    let w = u32::try_from(img.width).map_err(|_| ImageError::Encode)?;
    let h = u32::try_from(img.height).map_err(|_| ImageError::Encode)?;
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().map_err(|_| ImageError::Encode)?;
    writer
        .write_image_data(&img.data)
        .map_err(|_| ImageError::Encode)?;
    writer.finish().map_err(|_| ImageError::Encode)?;
    Ok(out)
}

/// Checks a received image against `limits` and decodes it to RGBA. Only PNG and JPEG,
/// recognised by their signature; the size and the dimensions are checked before any
/// pixel is decoded.
pub fn decode(bytes: &[u8], limits: Limits) -> Result<Rgba, ImageError> {
    if bytes.len() > limits.max_bytes {
        return Err(ImageError::TooLarge);
    }
    if bytes.starts_with(PNG_SIGNATURE) {
        decode_png(bytes, limits)
    } else if bytes.starts_with(JPEG_SIGNATURE) {
        decode_jpeg(bytes, limits)
    } else {
        Err(ImageError::NotPngOrJpeg)
    }
}

/// Checks and decodes a received image and returns a fresh PNG of at most [`MAX_SIDE`]
/// pixels per side.
pub fn sanitize(bytes: &[u8]) -> Result<Vec<u8>, ImageError> {
    encode_png(&shrink(decode(bytes, TOAST_LIMITS)?))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A plain base64 encoder for the tests.
    pub(crate) fn b64(data: &[u8]) -> String {
        const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut s = String::new();
        for c in data.chunks(3) {
            let n = (u32::from(c[0]) << 16)
                | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
                | u32::from(*c.get(2).unwrap_or(&0));
            for i in 0..4 {
                if i <= c.len() {
                    s.push(A[((n >> (18 - 6 * i)) & 63) as usize] as char);
                } else {
                    s.push('=');
                }
            }
        }
        s
    }

    /// A synthetic PNG of `w`×`h` with the given colour type.
    pub(crate) fn png_of(w: u32, h: u32, color: png::ColorType) -> Vec<u8> {
        let ch = match color {
            png::ColorType::Grayscale | png::ColorType::Indexed => 1,
            png::ColorType::GrayscaleAlpha => 2,
            png::ColorType::Rgb => 3,
            png::ColorType::Rgba => 4,
        };
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(color);
        enc.set_depth(png::BitDepth::Eight);
        if color == png::ColorType::Indexed {
            enc.set_palette(vec![255, 0, 0, 0, 0, 255]);
        }
        let mut wr = enc.write_header().unwrap();
        let data: Vec<u8> = (0..(w * h * ch)).map(|i| (i % 2) as u8).collect();
        wr.write_image_data(&data).unwrap();
        wr.finish().unwrap();
        out
    }

    /// A tiny valid baseline JPEG (8×8 grey), written by hand: only standard tables.
    pub(crate) fn tiny_jpeg() -> Vec<u8> {
        // SOI, DQT (all 1), SOF0 8x8 1 component, DHT DC (one code: category 0),
        // DHT AC (one code: EOB), SOS, one block (DC diff 0, EOB) = bits "0" "0", EOI.
        let mut j = vec![0xFF, 0xD8];
        j.extend_from_slice(&[0xFF, 0xDB, 0x00, 0x43, 0x00]);
        j.extend_from_slice(&[1u8; 64]);
        j.extend_from_slice(&[
            0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x00, 0x08, 0x00, 0x08, 0x01, 0x01, 0x11, 0x00,
        ]);
        // DC table 0: one code of length 1 for symbol 0.
        j.extend_from_slice(&[0xFF, 0xC4, 0x00, 0x14, 0x00, 1]);
        j.extend_from_slice(&[0u8; 15]);
        j.push(0x00);
        // AC table 0: one code of length 1 for symbol 0x00 (EOB).
        j.extend_from_slice(&[0xFF, 0xC4, 0x00, 0x14, 0x10, 1]);
        j.extend_from_slice(&[0u8; 15]);
        j.push(0x00);
        j.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00]);
        // Bits: DC code "0" (category 0), AC code "0" (EOB), padded with ones.
        j.push(0b0011_1111);
        j.extend_from_slice(&[0xFF, 0xD9]);
        j
    }

    fn decode_output(png_bytes: &[u8]) -> (u32, u32) {
        let d = png::Decoder::new(Cursor::new(png_bytes));
        let r = d.read_info().unwrap();
        (r.info().width, r.info().height)
    }

    #[test]
    fn base64_is_strict() {
        for (plain, enc) in [
            (&b""[..], ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg=="),
            (b"\xff\xfe\xfd", "//79"),
        ] {
            if plain.is_empty() {
                assert_eq!(decode_base64(enc), Err(ImageError::Base64));
            } else {
                assert_eq!(decode_base64(enc).unwrap(), plain, "{enc}");
                assert_eq!(b64(plain), enc);
            }
        }
        for bad in [
            "Zg",
            "Zg=",
            "Zm9v\n",
            "Zm 9v",
            "Zm9v====",
            "Zg==Zg==",
            "Z===",
            "Zh==",
            "Zm9=",
            "-_8=",
            "Zm9v=",
            "\u{e9}AAA",
        ] {
            assert_eq!(decode_base64(bad), Err(ImageError::Base64), "{bad:?}");
        }
        let big = "A".repeat((MAX_IMAGE_BYTES + 3).div_ceil(3) * 4);
        assert_eq!(decode_base64(&big), Err(ImageError::TooLarge));
    }

    #[test]
    fn png_in_every_colour_type_becomes_a_fresh_png() {
        for color in [
            png::ColorType::Rgba,
            png::ColorType::Rgb,
            png::ColorType::Grayscale,
            png::ColorType::GrayscaleAlpha,
            png::ColorType::Indexed,
        ] {
            let out = sanitize(&png_of(5, 3, color)).unwrap();
            assert!(out.starts_with(PNG_SIGNATURE));
            assert_eq!(decode_output(&out), (5, 3), "{color:?}");
        }
    }

    #[test]
    fn large_images_are_scaled_down() {
        let out = sanitize(&png_of(2000, 500, png::ColorType::Rgb)).unwrap();
        assert_eq!(decode_output(&out), (768, 192));
        let out = sanitize(&png_of(1, 3000, png::ColorType::Grayscale)).unwrap();
        assert_eq!(decode_output(&out), (1, 768));
    }

    #[test]
    fn jpeg_is_decoded() {
        let out = sanitize(&tiny_jpeg()).unwrap();
        assert_eq!(decode_output(&out), (8, 8));
    }

    #[test]
    fn hostile_images_are_refused() {
        // Other formats, by signature.
        for other in [
            &b"GIF89a\x01\x00\x01\x00"[..],
            b"BM\x00\x00",
            b"<svg xmlns='http://www.w3.org/2000/svg'/>",
            b"RIFF\x00\x00\x00\x00WEBP",
            b"",
            b"\x89PNG",
        ] {
            assert!(sanitize(other).is_err(), "{other:?}");
        }
        assert_eq!(sanitize(b"<svg/>"), Err(ImageError::NotPngOrJpeg));
        // Truncated or damaged files.
        let png_ok = png_of(16, 16, png::ColorType::Rgb);
        assert_eq!(
            sanitize(&png_ok[..png_ok.len() / 2]),
            Err(ImageError::Decode)
        );
        let mut flipped = png_ok.clone();
        let mid = flipped.len() / 2;
        flipped[mid] ^= 0xff;
        assert!(sanitize(&flipped).is_err());
        let jpeg = tiny_jpeg();
        assert!(sanitize(&jpeg[..jpeg.len() - 8]).is_err());
        // Dimensions beyond the caps are refused before the pixels are decoded. Real,
        // valid PNGs (correct CRCs), small on the wire: a decompression bomb of 3000 x 3000
        // (9 MP in a few KiB), a strip wider than 4096, and 2100 x 2100, which is within
        // 4096 per side but above 4 megapixels (#71 review).
        let bomb = png_of(3000, 3000, png::ColorType::Grayscale);
        assert!(bomb.len() < MAX_IMAGE_BYTES, "{}", bomb.len());
        assert_eq!(sanitize(&bomb), Err(ImageError::Dimensions));
        let wide = png_of(5000, 1, png::ColorType::Grayscale);
        assert_eq!(sanitize(&wide), Err(ImageError::Dimensions));
        let square = png_of(2100, 2100, png::ColorType::Grayscale);
        assert!(square.len() < MAX_IMAGE_BYTES, "{}", square.len());
        assert_eq!(sanitize(&square), Err(ImageError::Dimensions));
        // Just within both caps: accepted (and scaled down).
        let ok = png_of(2048, 2048, png::ColorType::Grayscale);
        assert_eq!(decode_output(&sanitize(&ok).unwrap()), (768, 768));
        let mut jpeg_big = tiny_jpeg();
        // SOF0 height/width at offsets after SOI (2) + DQT (69) + marker/len/precision.
        let sof = jpeg_big.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
        jpeg_big[sof + 5..sof + 9].copy_from_slice(&[0x13, 0x88, 0x13, 0x88]); // 5000 x 5000
        assert!(sanitize(&jpeg_big).is_err());
        // Too many bytes.
        let mut big = png_of(1, 1, png::ColorType::Rgb);
        big.resize(MAX_IMAGE_BYTES + 1, 0);
        assert_eq!(sanitize(&big), Err(ImageError::TooLarge));
    }

    #[test]
    fn trailing_data_does_not_survive() {
        let mut p = png_of(4, 4, png::ColorType::Rgb);
        p.extend_from_slice(b"<script>alert(1)</script>");
        let out = sanitize(&p).unwrap();
        assert!(!out.windows(8).any(|w| w == b"<script>"));
    }
}
