//! The logo's dots, drawn at the size of a tray icon.

use tauri::image::Image;

/// A circle: its center and its radius.
type Dot = [f32; 3];

/// `--theme-brand`.
#[cfg(any(windows, test))]
const BRAND: [f32; 3] = [0.0, 180.0, 255.0];

/// The dots in the units of the logo, which is 72 by 68.
fn dots() -> impl Iterator<Item = Dot> {
    include_str!("../../../src/app/logo.svg").lines().filter(|line| line.contains("<circle")).filter_map(|line| {
        let mut values = line.split('"').skip(1).step_by(2).map_while(|value| value.parse::<f32>().ok());
        Some([values.next()?, values.next()?, values.next()?])
    })
}

/// A square image. `pixel` gets how much of the pixel the dots cover, and a function that says it for another circle.
fn draw(size: u32, dots: &[Dot], pixel: impl Fn(f32, &dyn Fn(Dot) -> f32) -> [f32; 4]) -> Image<'static> {
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let cover = |[cx, cy, radius]: Dot| (radius - (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy) + 0.5).clamp(0.0, 1.0);
            let logo = dots.iter().copied().map(cover).fold(0.0, f32::max);
            rgba.extend(pixel(logo, &cover).map(|value| value.round() as u8));
        }
    }
    Image::new_owned(rgba, size, size)
}

/// A template image, which macOS colors for its menu bar.
#[cfg(target_os = "macos")]
pub(super) fn template(waiting: bool) -> Image<'static> {
    // AppKit draws the image 18 pt high: 2 px a point, with a 1 pt margin.
    const SCALE: f32 = 32.0 / 72.0;
    let dots: Vec<_> = dots().map(|[x, y, radius]| [18.0 + (x - 36.0) * SCALE, 18.0 + (y - 34.0) * SCALE, radius * SCALE]).collect();
    draw(36, &dots, |mut alpha, cover| {
        if waiting {
            alpha = (alpha * (1.0 - cover([29.0, 29.0, 8.0]))).max(cover([29.0, 29.0, 6.0]));
        }
        [0.0, 0.0, 0.0, alpha * 255.0]
    })
}

/// The logo in its color, `size` pixels high, as the app icon has it. An item that waits adds an amber dot with a dark edge.
#[cfg(any(windows, test))]
pub(super) fn colored(size: u32, waiting: bool) -> Image<'static> {
    let side = size as f32;
    let edge = |axis: usize, sign: f32| dots().map(|dot| sign * dot[axis] + dot[2]).fold(f32::MIN, f32::max) * sign;
    let [(left, right), (top, bottom)] = [0, 1].map(|axis| (edge(axis, -1.0), edge(axis, 1.0)));
    let scale = side * 0.97 / (right - left).max(bottom - top);
    let place = |value: f32, from: f32, to: f32| side / 2.0 + (value - (from + to) / 2.0) * scale;
    let dots: Vec<_> = dots().map(|[x, y, radius]| [place(x, left, right), place(y, top, bottom), radius * scale]).collect();
    let radius = side * 0.24;
    let center = side - radius;
    draw(size, &dots, |logo, cover| {
        if !waiting {
            return [BRAND[0], BRAND[1], BRAND[2], logo * 255.0];
        }
        let (ring, dot) = (cover([center, center, radius]), cover([center, center, radius - side / 16.0]));
        let alpha = ring + logo * (1.0 - ring);
        let color = |index: usize| {
            let mark = [42.0, 28.0, 2.0][index] * (1.0 - dot) + [255.0, 194.0, 51.0][index] * dot;
            if alpha > 0.0 { (mark * ring + BRAND[index] * logo * (1.0 - ring)) / alpha } else { BRAND[index] }
        };
        [color(0), color(1), color(2), alpha * 255.0]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sizes of a small icon at 100%, 125%, 150%, 200% and 300%.
    const SIZES: [u32; 5] = [16, 20, 24, 32, 48];

    fn pixel(image: &Image, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * image.width() + x) * 4) as usize;
        image.rgba()[at..at + 4].try_into().unwrap()
    }

    #[test]
    fn the_colored_logo_fills_a_clear_square_in_the_theme_color() {
        let theme = include_str!("../../../web/src/tsp/theme.css");
        assert!(theme.contains(&format!("--theme-brand: #{:02x}{:02x}{:02x};", BRAND[0] as u8, BRAND[1] as u8, BRAND[2] as u8)));
        assert_eq!(dots().count(), 29);
        for size in SIZES {
            let image = colored(size, false);
            assert_eq!((image.width(), image.height()), (size, size));
            assert!(image.rgba().chunks(4).all(|pixel| pixel[..3] == [0, 180, 255]));
            for (x, y) in [(0, 0), (size - 1, 0), (0, size - 1), (size - 1, size - 1)] {
                assert_eq!(pixel(&image, x, y)[3], 0, "{size}: a corner is not clear");
            }
            let marked = |y: u32| (0..size).any(|x| pixel(&image, x, y)[3] > 0);
            assert!(marked(0) && marked(size - 1), "{size}: the logo does not reach the edge");
        }
    }

    #[test]
    fn an_item_that_waits_adds_a_dot_and_leaves_the_rest_of_the_logo() {
        for size in SIZES {
            let (plain, waiting) = (colored(size, false), colored(size, true));
            let center = (size as f32 * 0.76) as u32;
            assert_eq!(pixel(&waiting, center, center), [255, 194, 51, 255], "{size}");
            for (x, y) in (0..size).flat_map(|y| (0..size / 2).map(move |x| (x, y))) {
                assert_eq!(pixel(&plain, x, y), pixel(&waiting, x, y), "{size}: {x}, {y}");
            }
        }
    }
}
