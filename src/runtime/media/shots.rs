// Copyright 2026 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! A local pixel comparison. The caller supplies the same path check for
//! both files. The result owns only the two bounded PNG previews, if any.

use std::io::Cursor;
use std::path::Path;

use png::{BitDepth, ColorType};

const FILE_MAX: u64 = 8 << 20;
const PIXEL_MAX: u64 = 8 << 20;
const EDGE_MAX: u32 = 8192;
const PREVIEW_EDGE: u32 = 512;
const WIDE_PREVIEW_EDGE: u32 = 384;
const REVIEW_EDGE: u32 = 1568;
// A tall review montage may exceed the comparison limit. Decode it to
// 8-bit samples to cap the decoded buffer at 64 MiB, even for RGBA.
const REVIEW_PIXELS: u64 = 16 << 20;

pub(crate) fn delivery_preview_path(path: &Path) -> std::path::PathBuf {
    path.with_extension("preview.png")
}

pub(crate) fn needs_delivery_preview(path: &Path) -> std::io::Result<bool> {
    let mut head = [0; 24];
    std::io::Read::read_exact(&mut std::fs::File::open(path)?, &mut head)?;
    if &head[..8] != b"\x89PNG\r\n\x1a\n" || &head[12..16] != b"IHDR" {
        return Err(std::io::Error::other("The shot is not a PNG."));
    }
    let mut w = [0; 4];
    let mut h = [0; 4];
    w.copy_from_slice(&head[16..20]);
    h.copy_from_slice(&head[20..24]);
    Ok(u32::from_be_bytes(w).max(u32::from_be_bytes(h)) > REVIEW_EDGE)
}

/// Make the preview next to the saved shot. Small shots need no copy.
pub(crate) fn delivery_preview(path: &Path, stopped: &dyn Fn() -> bool) -> Result<(), String> {
    use std::io::{Read, Write};
    check_stop(stopped)?;
    if !needs_delivery_preview(path).map_err(|e| e.to_string())? {
        return Ok(());
    }
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    Read::by_ref(&mut file).take(FILE_MAX + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > FILE_MAX {
        return Err("PNG exceeds 8 MiB.".into());
    }
    let image = decode_with(&bytes, REVIEW_PIXELS, png::Transformations::EXPAND | png::Transformations::STRIP_16, stopped)?;
    let rect = image.rect;
    let (preview, _) = preview_with(&image, rect, REVIEW_EDGE, stopped, |image, source, x, y, w, h| {
        // Average the input area covered by this output pixel. Use integer
        // overlap weights, and premultiply to keep transparent pixels clear.
        let (x0, x1, y0, y1) = (x * source.w, (x + 1) * source.w, y * source.h, (y + 1) * source.h);
        let mut total = [0_u64; 4];
        for iy in y0 / h..y1.div_ceil(h) {
            let dy = y1.min((iy + 1) * h) - y0.max(iy * h);
            for ix in x0 / w..x1.div_ceil(w) {
                let dx = x1.min((ix + 1) * w) - x0.max(ix * w);
                let [r, g, b, a] = image.rgba(source.x + ix, source.y + iy).map(u64::from);
                let alpha = u64::from(dx * dy) * a;
                for (sum, sample) in total.iter_mut().zip([r, g, b, 1]) {
                    *sum += sample * alpha;
                }
            }
        }
        let alpha = total[3];
        let rgb = |v: u64| v.checked_div(alpha).unwrap_or(0) as u16;
        [rgb(total[0]), rgb(total[1]), rgb(total[2]), (alpha / u64::from(source.w * source.h)) as u16]
    })?;
    let save = || -> std::io::Result<()> {
        let mut temp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or_else(|| Path::new(".")))?;
        temp.write_all(&preview)?;
        check_stop(stopped).map_err(std::io::Error::other)?;
        temp.persist(delivery_preview_path(path))?;
        Ok(())
    };
    save().map_err(|e| format!("Cannot save preview: {e}"))
}

#[derive(Debug)]
pub struct Comparison {
    pub text: String,
    /// Before, then after. Same pixels or an error gives no preview.
    pub previews: Option<[Vec<u8>; 2]>,
}

pub(crate) const SPEC: &str = r#"{"name":"compare_shots","description":"Compare two readable PNG files. Return the changed pixels and two previews, or say the pixels are the same.","inputSchema":{"type":"object","properties":{"before":{"type":"string"},"after":{"type":"string"}},"required":["before","after"],"additionalProperties":false}}"#;

/// Give text-only routes stable paths. Each file is published atomically, so
/// reopening a call cannot expose half of a preview.
pub(crate) fn keep_previews(result: &mut Comparison, dir: &Path, stopped: &dyn Fn() -> bool) -> Result<(), String> {
    let Some(previews) = &result.previews else { return Ok(()) };
    use sha2::{Digest, Sha256};
    use std::io::Write as _;
    for (kind, bytes) in ["Before", "After"].into_iter().zip(previews) {
        check_stop(stopped)?;
        let path = dir.join(format!("shot-{:x}.png", Sha256::digest(bytes)));
        let save = || -> std::io::Result<()> {
            let mut file = tempfile::NamedTempFile::new_in(dir)?;
            file.write_all(bytes)?;
            check_stop(stopped).map_err(std::io::Error::other)?;
            file.persist(&path)?;
            Ok(())
        };
        save().map_err(|e| format!("Cannot save preview: {e}"))?;
        result.text.push_str(&format!("\n{kind} preview: {}", path.display()));
    }
    Ok(())
}

pub fn compare(
    before: &str,
    after: &str,
    dir: &Path,
    data: &Path,
    stopped: &dyn Fn() -> bool,
    allowed: &mut dyn FnMut(&Path, bool) -> Result<(), String>,
) -> Result<Comparison, String> {
    let mut open = |path| {
        check_stop(stopped)?;
        let bytes = super::image::read(path, dir, data, FILE_MAX, stopped, allowed)?;
        decode(&bytes, stopped).map_err(|e| format!("{path}: {e}"))
    };
    let a = open(before)?;
    let b = open(after)?;
    compare_pixels(&a, &b, stopped)
}

fn check_stop(stopped: &dyn Fn() -> bool) -> Result<(), String> {
    if stopped() { Err("The person stopped the turn.".into()) } else { Ok(()) }
}

#[derive(Clone, Copy)]
struct Rect {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

impl Rect {
    fn size(self) -> String {
        format!("{}x{}", self.w, self.h)
    }
}

struct Image {
    rect: Rect,
    samples: ColorType,
    depth: BitDepth,
    bytes: Vec<u8>,
}

impl Image {
    fn rgba(&self, x: u32, y: u32) -> [u16; 4] {
        let n = self.samples.samples();
        let offset = (y * self.rect.w + x) as usize * n;
        let sample = |i: usize| match self.depth {
            BitDepth::Sixteen => u16::from_be_bytes([self.bytes[2 * (offset + i)], self.bytes[2 * (offset + i) + 1]]),
            _ => u16::from(self.bytes[offset + i]) * 257,
        };
        match self.samples {
            ColorType::Grayscale => [sample(0), sample(0), sample(0), u16::MAX],
            ColorType::GrayscaleAlpha => [sample(0), sample(0), sample(0), sample(1)],
            ColorType::Rgb => [sample(0), sample(1), sample(2), u16::MAX],
            ColorType::Rgba => [sample(0), sample(1), sample(2), sample(3)],
            // EXPAND replaces the palette before any row is read.
            ColorType::Indexed => [0; 4],
        }
    }
}

fn decode(bytes: &[u8], stopped: &dyn Fn() -> bool) -> Result<Image, String> {
    decode_with(bytes, PIXEL_MAX, png::Transformations::EXPAND, stopped)
}

fn decode_with(bytes: &[u8], pixels: u64, transforms: png::Transformations, stopped: &dyn Fn() -> bool) -> Result<Image, String> {
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err("Only PNG images are supported.".into());
    }
    let bad = |e: png::DecodingError| format!("Cannot decode PNG: {e}.");
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(transforms);
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    let info = decoder.read_header_info().map_err(bad)?;
    let (w, h) = (info.width, info.height);
    if w > EDGE_MAX || h > EDGE_MAX || u64::from(w) * u64::from(h) > pixels {
        return Err(format!("PNG is {w}x{h}. The limit is {EDGE_MAX} per edge and {pixels} pixels."));
    }
    let mut reader = decoder.read_info().map_err(bad)?;
    if reader.info().animation_control.is_some() {
        return Err("Animated PNG is not supported.".into());
    }
    let (samples, depth) = reader.output_color_type();
    let stride = w as usize * samples.samples() * (depth as usize / 8);
    let mut decoded = vec![0; stride * h as usize];
    let mut y = 0;
    loop {
        check_stop(stopped)?;
        let Some(row) = reader.next_interlaced_row().map_err(bad)? else { break };
        if let png::InterlaceInfo::Adam7(pass) = row.interlace() {
            png::expand_interlaced_row(&mut decoded, stride, row.data(), pass, samples.samples() as u8 * depth as u8);
        } else {
            decoded[y..y + stride].copy_from_slice(row.data());
            y += stride;
        }
    }
    reader.finish().map_err(bad)?;
    check_stop(stopped)?;
    Ok(Image { rect: Rect { x: 0, y: 0, w, h }, samples, depth, bytes: decoded })
}

fn compare_pixels(a: &Image, b: &Image, stopped: &dyn Fn() -> bool) -> Result<Comparison, String> {
    let ar = a.rect;
    let br = b.rect;
    let sizes = format!("Before: {}. After: {}.", ar.size(), br.size());
    let (note, ra, rb, limit) = if (ar.w, ar.h) != (br.w, br.h) {
        (format!("{sizes} Image sizes differ."), ar, br, PREVIEW_EDGE)
    } else {
        let (mut x0, mut y0, mut x1, mut y1, mut count) = (ar.w, ar.h, 0, 0, 0);
        for y in 0..ar.h {
            check_stop(stopped)?;
            for x in 0..ar.w {
                if a.rgba(x, y) != b.rgba(x, y) {
                    count += 1;
                    (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
                }
            }
        }
        if count == 0 {
            return Ok(Comparison { text: format!("Same pixels ({}).", ar.size()), previews: None });
        }
        let rect = Rect { x: x0, y: y0, w: x1 - x0 + 1, h: y1 - y0 + 1 };
        let limit = if 2 * rect.w * rect.h > ar.w * ar.h { WIDE_PREVIEW_EDGE } else { PREVIEW_EDGE };
        let share = f64::from(count) * 100.0 / f64::from(ar.w * ar.h);
        let share = if share < 0.0001 { "<0.0001".into() } else { format!("{share:.4}") };
        (format!("{sizes} Changed pixels: {count} ({share}%). Bounds: x={x0}, y={y0}, {}.", rect.size()), rect, rect, limit)
    };
    let (a, size_a) = preview(a, ra, limit, stopped)?;
    let (b, size_b) = preview(b, rb, limit, stopped)?;
    Ok(Comparison { text: format!("{note} Preview: {} to {size_a} (before), {} to {size_b} (after).", ra.size(), rb.size()), previews: Some([a, b]) })
}

fn preview(image: &Image, source: Rect, limit: u32, stopped: &dyn Fn() -> bool) -> Result<(Vec<u8>, String), String> {
    let sample_at = |i, input: u32, output: u32| i * (input - 1) / (output - 1).max(1);
    preview_with(image, source, limit, stopped, |image, source, x, y, w, h| {
        image.rgba(source.x + sample_at(x, source.w, w), source.y + sample_at(y, source.h, h))
    })
}

fn preview_with(
    image: &Image,
    source: Rect,
    limit: u32,
    stopped: &dyn Fn() -> bool,
    sample: impl Fn(&Image, Rect, u32, u32, u32, u32) -> [u16; 4],
) -> Result<(Vec<u8>, String), String> {
    let edge = source.w.max(source.h).max(limit);
    let w = (source.w * limit / edge).max(1);
    let h = (source.h * limit / edge).max(1);
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, w, h);
    encoder.set_color(ColorType::Rgba);
    let bad = |e: png::EncodingError| format!("Cannot encode preview: {e}.");
    let mut writer = encoder.write_header().map_err(bad)?;
    let mut stream = writer.stream_writer().map_err(bad)?;
    let mut row = Vec::with_capacity(4 * w as usize);
    for y in 0..h {
        check_stop(stopped)?;
        row.clear();
        for x in 0..w {
            row.extend(sample(image, source, x, y, w, h).map(|sample| (sample >> 8) as u8));
        }
        std::io::Write::write_all(&mut stream, &row).map_err(|e| bad(e.into()))?;
    }
    stream.finish().map_err(bad)?;
    writer.finish().map_err(bad)?;
    check_stop(stopped)?;
    Ok((bytes, format!("{w}x{h}")))
}

#[test]
fn a_delivery_preview_averages_pixels_keeps_the_original_and_can_stop() {
    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("card.png");
    let mut encoder = png::Encoder::new(std::fs::File::create(&original).unwrap(), 3136, 2).write_header().unwrap();
    let pixels: Vec<_> = [0_u8, 255].into_iter().cycle().take(6272).collect();
    encoder.write_image_data(&pixels).unwrap();
    encoder.finish().unwrap();
    let before = std::fs::read(&original).unwrap();
    let preview = delivery_preview_path(&original);
    assert!(delivery_preview(&original, &|| true).is_err());
    assert!(!preview.exists());
    let checks = std::cell::Cell::new(0);
    assert!(
        delivery_preview(&original, &|| {
            checks.set(checks.get() + 1);
            checks.get() >= 4
        })
        .is_err()
    );
    assert!(!preview.exists());
    delivery_preview(&original, &|| false).unwrap();
    let scaled = decode(&std::fs::read(&preview).unwrap(), &|| false).unwrap();
    assert_eq!((scaled.rect.w, scaled.rect.h), (1568, 1));
    assert_eq!(scaled.rgba(0, 0), [127 * 257, 127 * 257, 127 * 257, u16::MAX]);
    assert_eq!(std::fs::read(&original).unwrap(), before);
    delivery_preview(&preview, &|| false).unwrap();
    assert!(!delivery_preview_path(&preview).exists());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tall_delivery_has_a_preview_but_still_exceeds_the_comparison_limit() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("montage.png");
        let mut encoder = png::Encoder::new(std::fs::File::create(&original).unwrap(), 2400, 5344).write_header().unwrap();
        let mut stream = encoder.stream_writer().unwrap();
        let row = [180; 2400];
        for _ in 0..5344 {
            std::io::Write::write_all(&mut stream, &row).unwrap();
        }
        stream.finish().unwrap();
        encoder.finish().unwrap();
        let bytes = std::fs::read(&original).unwrap();
        assert!(decode(&bytes, &|| false).err().unwrap().contains("8388608 pixels"));
        delivery_preview(&original, &|| false).unwrap();
        let scaled = decode(&std::fs::read(delivery_preview_path(&original)).unwrap(), &|| false).unwrap();
        assert_eq!((scaled.rect.w, scaled.rect.h), (704, 1568));
        assert_eq!(scaled.rgba(0, 1567), [180 * 257, 180 * 257, 180 * 257, u16::MAX]);
        assert_eq!(std::fs::read(&original).unwrap(), bytes);
    }

    fn rgba(w: u32, h: u32, pixels: &[(u32, u32)]) -> Image {
        let mut bytes = vec![0; (w * h * 4) as usize];
        for (x, y) in pixels {
            let i = ((y * w + x) * 4) as usize;
            bytes[i..i + 4].copy_from_slice(&[255, 0, 0, 255]);
        }
        Image { rect: Rect { x: 0, y: 0, w, h }, samples: ColorType::Rgba, depth: BitDepth::Eight, bytes }
    }

    #[test]
    fn same_pixels_need_no_preview_even_when_encoded_differently() {
        let a = rgba(3, 2, &[]);
        let b = Image { rect: a.rect, samples: ColorType::GrayscaleAlpha, depth: BitDepth::Sixteen, bytes: a.bytes.clone() };
        let result = compare_pixels(&a, &b, &|| false).unwrap();
        assert_eq!(result.text, "Same pixels (3x2).");
        assert!(result.previews.is_none());
    }

    #[test]
    fn comparison_keeps_all_sixteen_bits() {
        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, 1, 1);
        encoder.set_depth(BitDepth::Sixteen);
        encoder.set_color(ColorType::Grayscale);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[0, 1]).unwrap();
        writer.finish().unwrap();
        let b = decode(&png, &|| false).unwrap();
        let a = Image { rect: b.rect, samples: ColorType::Grayscale, depth: BitDepth::Eight, bytes: vec![0] };
        let result = compare_pixels(&a, &b, &|| false).unwrap();
        assert!(result.text.contains("1 (100.0000%)"));
    }

    #[test]
    fn the_previews_show_the_changed_pixel_in_before_after_order() {
        let a = rgba(10, 10, &[]);
        let b = rgba(10, 10, &[(2, 6)]);
        let result = compare_pixels(&a, &b, &|| false).unwrap();
        assert!(result.text.contains("1 (1.0000%). Bounds: x=2, y=6, 1x1."));
        let [before, after] = result.previews.unwrap();
        assert_eq!(decode(&before, &|| false).unwrap().bytes, [0, 0, 0, 0]);
        assert_eq!(decode(&after, &|| false).unwrap().bytes, [255, 0, 0, 255]);
    }

    #[test]
    fn distant_changes_give_full_bounds_but_limit_the_preview() {
        let a = rgba(640, 400, &[]);
        let b = rgba(640, 400, &[(0, 0), (639, 399)]);
        let result = compare_pixels(&a, &b, &|| false).unwrap();
        assert!(result.text.contains("2 (0.0008%). Bounds: x=0, y=0, 640x400."));
        assert!(result.text.contains("640x400 to 384x240"));
        for png in result.previews.unwrap() {
            assert_eq!(decode(&png, &|| false).unwrap().rect.size(), "384x240");
        }
    }

    #[test]
    fn different_sizes_keep_aspect_ratio_and_report_no_pixel_share() {
        let a = rgba(900, 600, &[]);
        let b = rgba(600, 900, &[]);
        let result = compare_pixels(&a, &b, &|| false).unwrap();
        assert!(result.text.starts_with("Before: 900x600. After: 600x900. Image sizes differ."));
        assert!(!result.text.contains('%'));
        let [before, after] = result.previews.unwrap();
        assert_eq!(decode(&before, &|| false).unwrap().rect.size(), "512x341");
        assert_eq!(decode(&after, &|| false).unwrap().rect.size(), "341x512");
    }

    #[test]
    fn each_file_is_checked_and_non_png_gives_its_reason() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("worktrees/a");
        std::fs::create_dir_all(&dir).unwrap();
        let img = rgba(1, 1, &[]);
        let (png, _) = preview(&img, img.rect, 1, &|| false).unwrap();
        std::fs::write(dir.join("ok.png"), png).unwrap();
        std::fs::write(temp.path().join("outside.png"), b"not an image").unwrap();
        let mut checked = Vec::new();
        let denied = compare("ok.png", "../../outside.png", &dir, temp.path(), &|| false, &mut |path, inside| {
            checked.push(path.file_name().unwrap().to_owned());
            if inside { Ok(()) } else { Err("Denied path.".into()) }
        });
        assert_eq!(denied.unwrap_err(), "Denied path.");
        assert_eq!(checked, ["ok.png", "outside.png"]);
        let invalid = compare("ok.png", "../../outside.png", &dir, temp.path(), &|| false, &mut |_, _| Ok(()));
        assert!(invalid.unwrap_err().contains("Only PNG"));
    }

    #[test]
    fn stop_prevents_open_and_stops_decode_and_compare_between_rows() {
        assert!(compare("absent", "absent", Path::new(""), Path::new(""), &|| true, &mut |_, _| panic!("opened a file")).unwrap_err().contains("stopped"));
        let a = rgba(10, 10, &[]);
        let (png, _) = preview(&a, a.rect, 10, &|| false).unwrap();
        let after_two = || {
            let rows = std::cell::Cell::new(0);
            move || {
                rows.set(rows.get() + 1);
                rows.get() > 2
            }
        };
        assert!(decode(&png, &after_two()).err().unwrap().contains("stopped"));
        assert!(compare_pixels(&a, &a, &after_two()).unwrap_err().contains("stopped"));
    }
}
