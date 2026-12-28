// Copyright 2026 Stoolap Contributors
// SPDX-License-Identifier: Apache-2.0

use serde::Deserialize;
use serde_json::json;

use super::{Page, Target};
use crate::browser::cdp::{Error, Wait};
use crate::text::decode_base64;

const EDGE: u32 = 1568;
const PATCH: u32 = 28;
const PATCHES: u32 = 1568;
const MIN_SCALE: f64 = 0.5;

pub(in crate::browser) struct Capture {
    pub(in crate::browser) text: String,
    pub(in crate::browser) jpeg: String,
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
        let mut params = json!({"format": "jpeg", "quality": 80, "fromSurface": true});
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
        } else if !fits(self.width, self.height) {
            return Err(reject("The viewport is too large. Set a smaller viewport or use target or full."));
        }
        let mut reply = self.call("Page.captureScreenshot", params, wait)?;
        let jpeg = match reply["data"].take() {
            serde_json::Value::String(jpeg) => jpeg,
            _ => return Err(reject("Chromium did not return a JPEG.")),
        };
        let (width, height) = jpeg_size(&jpeg).ok_or_else(|| reject("Chromium did not return valid JPEG dimensions."))?;
        if !fits(width, height) {
            return Err(reject("The screenshot exceeds the pixel limit. Set a smaller viewport or use a smaller target."));
        }
        let scale = if scale == 1. { String::new() } else { format!(" at {scale:.3}×") };
        let notice = if beyond { " Chromium may send a resize event for this capture." } else { "" };
        Ok(Capture { text: format!("{form} {width} × {height} px{scale}{}.{notice}", crop.unwrap_or_default()), jpeg })
    }
}

fn jpeg_size(jpeg: &str) -> Option<(u32, u32)> {
    // Chromium writes the frame header before the scan data. Decode only its
    // prefix, not the pixels. Check the actual size before returning the JPEG.
    let bytes = decode_base64(jpeg.get(..jpeg.len().min(4096))?)?;
    let mut rest = bytes.strip_prefix(&[0xff, 0xd8])?;
    loop {
        let [0xff, marker, hi, lo, ..] = rest else { return None };
        let size = usize::from(u16::from_be_bytes([*hi, *lo]));
        if size < 2 || *marker == 0xda {
            return None;
        }
        if matches!(marker, 0xc0..=0xc2) {
            let [_, _, _, h1, h2, w1, w2, ..] = rest.get(2..2 + size)? else { return None };
            return Some((u16::from_be_bytes([*w1, *w2]).into(), u16::from_be_bytes([*h1, *h2]).into()));
        }
        rest = rest.get(2 + size..)?;
    }
}
