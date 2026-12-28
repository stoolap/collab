// Copyright 2026 Stoolap Contributors
// SPDX-License-Identifier: Apache-2.0

use serde::Deserialize;
use serde_json::json;

use super::{Page, Target};
use crate::browser::Image;
use crate::browser::cdp::{Error, Wait};
use crate::text::decode_base64;

const EDGE: u32 = 1568;
const PATCH: u32 = 28;
const PATCHES: u32 = 1568;
const MIN_SCALE: f64 = 0.5;

pub(in crate::browser) struct Capture {
    pub(in crate::browser) text: String,
    pub(in crate::browser) image: Image,
}

#[derive(Deserialize)]
struct Bounds {
    #[serde(alias = "pageX")]
    x: f64,
    #[serde(alias = "pageY")]
    y: f64,
    #[serde(alias = "clientWidth")]
    width: f64,
    #[serde(alias = "clientHeight")]
    height: f64,
}

impl Bounds {
    fn pixels(self) -> Self {
        let x = self.x.floor().max(0.);
        let y = self.y.floor().max(0.);
        Self { x, y, width: (self.x + self.width).ceil() - x, height: (self.y + self.height).ceil() - y }
    }

    fn fits(&self, scale: f64) -> bool {
        fits((self.width * scale).ceil() as u32, (self.height * scale).ceil() as u32)
    }

    fn contains(&self, x: f64, y: f64, width: f64, height: f64) -> bool {
        x >= self.x && y >= self.y && x + width <= self.x + self.width && y + height <= self.y + self.height
    }

    fn scale(&self) -> f64 {
        if self.fits(1.) {
            return 1.;
        }
        if !self.fits(MIN_SCALE) {
            return MIN_SCALE;
        }
        let (mut low, mut high) = (MIN_SCALE, 1.);
        for _ in 0..24 {
            let mid = (low + high) / 2.;
            if self.fits(mid) { low = mid } else { high = mid }
        }
        low
    }

    fn crop(&self, scale: f64) -> (f64, f64) {
        let width = self.width.min(f64::from(EDGE) / scale);
        let columns = ((width * scale).ceil() as u32).div_ceil(PATCH).min(EDGE / PATCH);
        let height = EDGE.min(PATCH * (PATCHES / columns));
        (width, self.height.min(f64::from(height) / scale))
    }
}

fn fits(width: u32, height: u32) -> bool {
    (1..=EDGE).contains(&width) && (1..=EDGE).contains(&height) && width.div_ceil(PATCH) * height.div_ceil(PATCH) <= PATCHES
}

impl Page {
    pub(in crate::browser) fn capture(&mut self, target: Option<&Target>, full: bool, wait: Wait<'_>) -> Result<Capture, Error> {
        let reject = |why: &str| Error::Rejected(why.into());
        wait.check().map_err(|why| Error::Transport { why, sent: false })?;
        let (form, bounds, viewport) = match (target, full) {
            (Some(_), true) => return Err(reject("Use either target or full, not both.")),
            (Some(target), false) => {
                let bounds = self.interact("screenshotRect", Some(target), None, wait)?;
                let mut metrics = self.call("Page.getLayoutMetrics", json!({}), wait)?;
                ("Target", Some(bounds), metrics["cssVisualViewport"].take())
            }
            (None, true) => {
                let mut metrics = self.call("Page.getLayoutMetrics", json!({}), wait)?;
                ("Full", Some(metrics["cssContentSize"].take()), metrics["cssVisualViewport"].take())
            }
            (None, false) => ("Viewport", None, serde_json::Value::Null),
        };
        // Chromium 161 uses separate component scans below 90. Some image viewers show stripes.
        let mut params = json!({"format": "jpeg", "quality": 90, "fromSurface": true});
        let mut crop = None;
        let mut scale = 1.;
        let mut beyond = false;
        if let Some(bounds) = bounds {
            let original = serde_json::from_value::<Bounds>(bounds).map_err(|_| reject("Chromium did not report the capture bounds."))?.pixels();
            if original.width <= 0. || original.height <= 0. {
                return Err(reject("There is no area to capture."));
            }
            if full {
                scale = original.scale();
            }
            let (width, height) = if original.fits(scale) { (original.width, original.height) } else { original.crop(scale) };
            if width < original.width || height < original.height {
                crop = Some(format!("; cropped to {width:.0} × {height:.0} of {:.0} × {:.0} CSS px", original.width, original.height));
            }
            let viewport = serde_json::from_value::<Bounds>(viewport).map_err(|_| reject("Chromium did not report the visible area."))?;
            beyond = !viewport.contains(original.x, original.y, width, height);
            params["captureBeyondViewport"] = beyond.into();
            params["clip"] = json!({"x": original.x, "y": original.y, "width": width, "height": height, "scale": scale});
        } else if !fits(self.view.width, self.view.height) {
            return Err(reject("The viewport is too large. Set a smaller viewport or use target or full."));
        }
        let (image, (width, height)) = capture_image(params, |params| self.call("Page.captureScreenshot", params, wait))?;
        if !fits(width, height) {
            return Err(reject("The screenshot exceeds the pixel limit. Set a smaller viewport or use a smaller target."));
        }
        let scale = if scale == 1. { String::new() } else { format!(" at {scale:.3}×") };
        let notice = if beyond { " Chromium may send a resize event for this capture." } else { "" };
        Ok(Capture { text: format!("{form} {width} × {height} px{scale}{}.{notice}", crop.unwrap_or_default()), image })
    }
}

fn capture_image(
    mut params: serde_json::Value,
    mut call: impl FnMut(serde_json::Value) -> Result<serde_json::Value, Error>,
) -> Result<(Image, (u32, u32)), Error> {
    use serde_json::Value;
    let mut reply = call(params.clone())?;
    // Inspect the headers, not the compressed pixels.
    if let Value::String(jpeg) = reply["data"].take()
        && let Some(size) = jpeg.get(..jpeg.len().min(4096)).and_then(decode_base64).as_deref().and_then(jpeg_size)
    {
        return Ok((Image::Jpeg(jpeg), size));
    }
    params["format"] = "png".into();
    if let Some(fields) = params.as_object_mut() {
        fields.remove("quality");
    }
    let mut reply = call(params)?;
    if let Value::String(png) = reply["data"].take()
        && let Some(bytes) = png.get(..32).and_then(decode_base64)
        && let [137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, b'I', b'H', b'D', b'R', w1, w2, w3, w4, h1, h2, h3, h4] = bytes.as_slice()
    {
        let size = (u32::from_be_bytes([*w1, *w2, *w3, *w4]), u32::from_be_bytes([*h1, *h2, *h3, *h4]));
        return Ok((Image::Png(png), size));
    }
    Err(Error::Rejected("Chromium did not return valid PNG dimensions.".into()))
}

fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut rest = bytes.strip_prefix(&[0xff, 0xd8])?;
    let mut frame = None;
    loop {
        let [0xff, marker, hi, lo, ..] = rest else { return None };
        let size = usize::from(u16::from_be_bytes([*hi, *lo]));
        let segment = rest.get(4..2 + size)?;
        match marker {
            0xc0..=0xc2 => {
                let [_, h1, h2, w1, w2, components, detail @ ..] = segment else { return None };
                if *components == 0 || detail.len() != usize::from(*components) * 3 {
                    return None;
                }
                frame = Some((u16::from_be_bytes([*w1, *w2]).into(), u16::from_be_bytes([*h1, *h2]).into(), *components));
            }
            0xda => {
                let (width, height, components) = frame?;
                // Separate component scans can show stripes in some image viewers.
                return (segment.first() == Some(&components) && segment.len() == 4 + usize::from(components) * 2).then_some((width, height));
            }
            _ => {}
        }
        rest = rest.get(2 + size..)?;
    }
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn assert_jpeg_reply(jpeg: &str, text: &str, form: &str) {
    let bytes = decode_base64(jpeg).expect("Invalid base64 in browser image");
    let mut encoded = String::new();
    crate::text::base64(&bytes, &mut encoded);
    assert!(encoded == jpeg, "Incomplete base64 in browser image");
    let (width, height) = jpeg_size(&bytes).expect("Invalid JPEG start or frame header");
    assert!(bytes.ends_with(&[0xff, 0xd9]), "Missing end of browser JPEG");
    assert!(text.contains(&format!("shot: {form} {width} × {height} px")), "{text}");
}

#[cfg(test)]
#[test]
fn browser_shot_uses_png_when_jpeg_scans_are_separate() {
    // SOF0 and the first SOS from the 1280×800 Rust-encoded sample.
    let separate = b"\xff\xd8\xff\xc0\0\x11\x08\x03\x20\x05\0\x03\0\x22\0\x01\x11\x01\x02\x11\x01\xff\xda\0\x08\x01\0\0\0\x3f\0";
    let mut jpeg = String::new();
    crate::text::base64(separate, &mut jpeg);
    let mut png = String::new();
    crate::text::base64(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\x05\0\0\0\x03\x20", &mut png);
    let clip = json!({"x":10, "y":20, "width":1280, "height":800, "scale":1});
    let mut replies = [("jpeg", &jpeg), ("png", &png)].into_iter();
    let (image, size) = capture_image(json!({"format":"jpeg", "quality":90, "clip":clip}), |params| {
        let (format, data) = replies.next().expect("Unexpected extra capture");
        assert_eq!(params["format"], format);
        assert_eq!(params["clip"], clip);
        assert_eq!(params["quality"], if format == "jpeg" { json!(90) } else { serde_json::Value::Null });
        Ok(json!({"data":data}))
    })
    .unwrap();
    assert_eq!(image.mime_and_data(), ("image/png", png.as_str()));
    assert_eq!(size, (1280, 800));
}
