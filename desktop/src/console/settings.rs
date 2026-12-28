//! The settings of every terminal. The file is the only copy: a page asks for them when it loads, and each change goes to all pages.

use std::fs;
use std::io;
use std::path::Path;

use collab::platform::paths::write_secret;
use serde::{Deserialize, Serialize};

/// In the person's Collab folder.
pub(super) const FILE: &str = "desktop-terminal.json";
/// The most bytes in the name of a scheme or a font.
const NAME: usize = 200;
const FONT_WEIGHT: u16 = 300;

/// A field that the file does not have gets its default.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Settings {
    /// The page knows the schemes, and shows `Collab` for a name that it does not know.
    scheme: String,
    /// A family of `fonts`. None is the app's own font, as the page also shows a family that this computer does not have.
    font: Option<String>,
    #[serde(deserialize_with = "font_weight")]
    font_weight: u16,
    size: i64,
    line_height: f64,
    cursor: String,
    blink: bool,
    scrollback: i64,
    copy_on_select: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            scheme: "Collab".into(),
            font: None,
            font_weight: FONT_WEIGHT,
            size: 13,
            line_height: 1.2,
            cursor: "block".into(),
            blink: false,
            scrollback: 10_000,
            copy_on_select: true,
        }
    }
}

impl Settings {
    /// These settings with each value in its range.
    fn checked(mut self) -> Self {
        let default = Self::default();
        if !is_name(&self.scheme) {
            self.scheme = default.scheme;
        }
        self.font = self.font.filter(|font| is_name(font));
        self.size = self.size.clamp(8, 32);
        self.line_height = (self.line_height.clamp(1.0, 2.0) * 10.0).round() / 10.0;
        if !["block", "bar", "underline"].contains(&self.cursor.as_str()) {
            self.cursor = default.cursor;
        }
        self.scrollback = self.scrollback.clamp(1_000, 100_000);
        self
    }

    /// The saved settings, or the defaults when the file is not there or is damaged. The file stays as it is.
    pub(super) fn read(home: &Path) -> Self {
        let read = fs::read(home.join(FILE)).and_then(|bytes| Ok(serde_json::from_slice::<Self>(&bytes)?));
        read.unwrap_or_else(|error| {
            if error.kind() != io::ErrorKind::NotFound {
                eprintln!("Could not read the terminal settings: {error}");
            }
            Self::default()
        })
        .checked()
    }

    /// Save what of these settings is valid, and return it.
    pub(super) fn save(self, home: &Path) -> io::Result<Self> {
        let settings = self.checked();
        write_secret(home, FILE, &settings)?;
        Ok(settings)
    }
}

fn font_weight<'de, D: serde::Deserializer<'de>>(input: D) -> Result<u16, D::Error> {
    Ok(match serde_json::Value::deserialize(input)?.as_u64() {
        Some(weight @ (300 | 400 | 500 | 600)) => weight as u16,
        _ => FONT_WEIGHT,
    })
}

fn is_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= NAME && !name.contains(char::is_control)
}

/// The monospaced families of this computer by name. Nothing of the fonts stays in memory.
pub(super) fn fonts() -> Vec<String> {
    let mut fonts = fontdb::Database::new();
    fonts.load_system_fonts();
    let mut names: Vec<_> = fonts
        .faces()
        .filter(|face| face.monospaced)
        .filter_map(|face| face.families.first())
        // macOS starts the names of its own hidden families with a dot. A family of emoji is monospaced too, and has no letters.
        .filter(|(name, _)| is_name(name) && !name.starts_with('.') && !name.contains("Emoji"))
        .map(|(name, _)| name.clone())
        .collect();
    names.sort_by_cached_key(|name| (name.to_lowercase(), name.clone()));
    names.dedup();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Settings {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(FILE), text).unwrap();
        let settings = Settings::read(dir.path());
        assert_eq!(fs::read_to_string(dir.path().join(FILE)).unwrap(), text, "a read changed the file");
        settings
    }

    #[test]
    fn a_missing_or_damaged_file_gives_the_defaults_and_stays() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Settings::read(dir.path()), Settings::default());
        assert!(!dir.path().join(FILE).exists());
        for damaged in ["", "{\"size\":", "[]", "4", "{\"size\":\"large\"}", "{\"scheme\":null}"] {
            assert_eq!(read(damaged), Settings::default(), "{damaged}");
        }
        assert_eq!(read("{\"size\":20,\"of a later version\":[1]}"), Settings { size: 20, ..Settings::default() });
        // A folder in its place cannot be read either.
        fs::create_dir(dir.path().join(FILE)).unwrap();
        assert_eq!(Settings::read(dir.path()), Settings::default());
    }

    #[test]
    fn an_old_or_invalid_font_weight_does_not_change_other_settings() {
        let defaults = Settings { size: 19, font_weight: 300, ..Settings::default() };
        assert_eq!(read(r#"{"size":19}"#), defaults);
        for weight in ["0", "450", "700", "-1", "300.5", "\"500\"", "null", "[]"] {
            assert_eq!(read(&format!(r#"{{"size":19,"font_weight":{weight}}}"#)), defaults, "{weight}");
        }
    }

    #[test]
    fn each_font_weight_survives_saving_and_reopening() {
        let dir = tempfile::tempdir().unwrap();
        for font_weight in [300, 400, 500, 600] {
            let expected = Settings { font_weight, ..Settings::default() };
            let received = serde_json::from_value::<Settings>(serde_json::json!({ "font_weight": font_weight })).unwrap();
            assert_eq!(received.save(dir.path()).unwrap(), expected);
            assert_eq!(Settings::read(dir.path()), expected);
        }
    }

    #[test]
    fn only_known_fields_in_their_range_are_saved() {
        let dir = tempfile::tempdir().unwrap();
        let sent = serde_json::json!({
            "scheme": "two\nlines", "font": "x".repeat(NAME + 1), "size": 900, "line_height": 0.2, "cursor": "beam",
            "blink": true, "scrollback": -4, "copy_on_select": false, "other": "secret",
        });
        let saved = serde_json::from_value::<Settings>(sent).unwrap().save(dir.path()).unwrap();
        let wanted = Settings { size: 32, line_height: 1.0, blink: true, scrollback: 1_000, copy_on_select: false, ..Settings::default() };
        assert_eq!(saved, wanted);
        assert_eq!(Settings::read(dir.path()), wanted);
        let file: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(&fs::read(dir.path().join(FILE)).unwrap()).unwrap();
        let mut fields: Vec<_> = file.keys().map(String::as_str).collect();
        fields.sort_unstable();
        assert_eq!(fields, ["blink", "copy_on_select", "cursor", "font", "font_weight", "line_height", "scheme", "scrollback", "size"]);

        // The page shows another value for a name that it does not know, and the name stays.
        let unknown = Settings { scheme: "Of a later version".into(), font: Some("Not Here Mono".into()), line_height: 1.34, ..Settings::default() };
        let saved = unknown.clone().save(dir.path()).unwrap();
        assert_eq!(saved, Settings { line_height: 1.3, ..unknown });
        assert_eq!(Settings::read(dir.path()), saved);
        Settings::default().save(dir.path()).unwrap();
        assert_eq!(Settings::read(dir.path()), Settings::default());
    }

    #[test]
    fn the_fonts_of_this_computer_are_monospaced_families_by_name() {
        let names = fonts();
        assert!(!names.is_empty(), "this computer has no monospaced font");
        assert!(names.is_sorted_by_key(|name| name.to_lowercase()));
        assert!(names.windows(2).all(|pair| pair[0] != pair[1]));
        assert!(names.iter().all(|name| !name.starts_with('.') && !name.contains("Emoji")));
        #[cfg(target_os = "macos")]
        assert!(names.iter().any(|name| name == "Menlo") && !names.iter().any(|name| name == "Helvetica"), "{names:?}");
    }
}
