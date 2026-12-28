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

use std::borrow::Cow;
use std::path::Path;
use std::sync::Arc;

use serde_json::Value;

use super::Origin;

pub(crate) type CheckFile = Arc<dyn Fn(&Path) -> Option<String> + Send + Sync>;
pub(super) type SavedSites<'a> = dyn Fn(&dyn Fn() -> bool) -> Result<Vec<String>, String> + 'a;
type ApproveSite<'a> = dyn Fn(&Origin, &dyn Fn() -> bool) -> Result<bool, String> + 'a;

pub(crate) struct Site<'a> {
    pub(crate) saved: &'a SavedSites<'a>,
    pub(crate) approve: &'a ApproveSite<'a>,
    #[cfg(test)]
    pub(crate) proxy: Option<&'a dyn Fn() -> std::io::Result<super::proxy::Proxy>>,
}

pub(crate) struct Call<'a> {
    pub(crate) member: &'a str,
    pub(crate) tree: &'a Path,
    pub(crate) scratch: &'a Path,
    pub(crate) input: Value,
    pub(crate) earlier: bool,
    pub(crate) stop: &'a dyn Fn() -> bool,
    pub(crate) check_file: CheckFile,
    pub(crate) site: Option<Site<'a>>,
}

pub(crate) struct Output {
    pub(crate) text: String,
    pub(crate) is_error: bool,
    pub(crate) image: Option<Image>,
}

pub(crate) enum Image {
    Jpeg(String),
    Png(String),
}

impl Image {
    fn parts(&self) -> (&str, &str) {
        match self {
            Self::Jpeg(data) => ("jpeg", data),
            Self::Png(data) => ("png", data),
        }
    }

    pub(crate) fn mime_and_data(&self) -> (&'static str, &str) {
        let mime = match self {
            Self::Jpeg(_) => "image/jpeg",
            Self::Png(_) => "image/png",
        };
        (mime, self.parts().1)
    }
}

const SHOT_RECORD: &str = "browser-shot:1\n";

impl Output {
    pub(crate) fn error(text: impl Into<String>) -> Self {
        let mut text = text.into();
        if text.len() > TEXT_LIMIT {
            text.truncate(text.floor_char_boundary(TEXT_LIMIT - CUT.len()));
            text.push_str(CUT);
        }
        Self { text, is_error: true, image: None }
    }

    pub(crate) fn record(&self) -> Cow<'_, str> {
        match &self.image {
            Some(image) => {
                let (format, data) = image.parts();
                Cow::Owned(format!("{SHOT_RECORD}{format}\n{data}\n{}", self.text))
            }
            None => Cow::Borrowed(&self.text),
        }
    }

    pub(crate) fn from_record(mut text: String, is_error: bool) -> Self {
        let Some(shot) = text.strip_prefix(SHOT_RECORD) else { return Self { text, is_error, image: None } };
        let error = || Self::error("Collab cannot read the saved browser image. Collab did not repeat the call.");
        let Some((format, rest)) = shot.split_once('\n') else { return error() };
        let Some((data, _)) = rest.split_once('\n') else { return error() };
        let image = match format {
            "jpeg" => Image::Jpeg(data.into()),
            "png" => Image::Png(data.into()),
            _ => return error(),
        };
        text = text.split_off(SHOT_RECORD.len() + format.len() + data.len() + 2);
        Self { text, is_error, image: Some(image) }
    }
}

pub(crate) fn shot_count(input: &Value) -> usize {
    input["steps"].as_array().into_iter().flatten().filter(|step| step["op"] == "shot").count()
}

pub(super) const TEXT_LIMIT: usize = 12_000;
pub(super) const CUT: &str = "\n[Output cut.]";

/// Windows stays closed until the browser tests pass there. Both the tool
/// lists and each call obey this.
pub(super) const OPEN: bool = !cfg!(windows);

pub(crate) fn available() -> bool {
    OPEN && super::process::Executable::installed().is_some()
}
