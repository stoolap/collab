use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

use super::*;

const REFUSED: &str = "view_image refused: OpenAI rejected this image. Read a different image.";
const WITHHELD: &str = "view_image withheld: OpenAI rejected an image in this request. Read this image again alone.";

/// Each digest covers the raw image result, including its call ID. A
/// rejected result stays in history. Only its wire output changes.
#[derive(Default, Clone, Deserialize, Serialize)]
pub(in crate::harness::openai) struct RejectedImages(BTreeMap<String, bool>);

#[derive(Deserialize)]
struct Image<'a> {
    #[serde(borrow)]
    call_id: &'a str,
    #[serde(rename = "type")]
    kind: &'a str,
    output: [ImagePart<'a>; 1],
}

#[derive(Deserialize)]
struct ImagePart<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
}

#[derive(Serialize)]
pub(super) struct Replacement<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    call_id: &'a str,
    output: &'static str,
}

fn image(raw: &RawValue) -> Option<Image<'_>> {
    let text = raw.get();
    if !text.contains("\"input_image\"") {
        return None;
    }
    let image: Image<'_> = serde_json::from_str(text).ok()?;
    (image.kind == "function_call_output" && image.output[0].kind == "input_image").then_some(image)
}

fn digest(raw: &RawValue) -> String {
    format!("{:x}", Sha256::digest(raw.get().as_bytes()))
}

impl RejectedImages {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(in crate::harness::openai) fn load(store: &Session, session: &str) -> std::io::Result<Self> {
        match store.rejected_images(session).map_err(std::io::Error::other)? {
            Some(json) => serde_json::from_str(&json).map_err(std::io::Error::other),
            None => Ok(Self::default()),
        }
    }

    pub(in crate::harness::openai) fn save(&self, store: &Session, session: &str) -> std::io::Result<()> {
        let json = serde_json::to_string(self)?;
        store.keep_rejected_images(session, &json).map_err(std::io::Error::other)
    }

    pub(super) fn replacement<'a>(&self, raw: &'a RawValue) -> Option<Replacement<'a>> {
        let call = image(raw)?.call_id;
        let withheld = *self.0.get(&digest(raw))?;
        let text = if withheld { WITHHELD } else { REFUSED };
        Some(Replacement { kind: "function_call_output", call_id: call, output: text })
    }

    /// Returns true only if a new projection was written. The indexed
    /// part refers to the actual slice sent, after the developer item.
    pub(super) fn reject(&mut self, store: &Session, session: &str, sent: &[Box<RawValue>], index: Option<usize>) -> std::io::Result<bool> {
        let mut next = self.clone();
        if let Some(index) = index {
            let Some(raw) = index.checked_sub(1).and_then(|i| sent.get(i)).filter(|raw| image(raw).is_some()) else { return Ok(false) };
            next.0.entry(digest(raw)).or_insert(false);
        } else {
            let mut unseen = Vec::new();
            for raw in sent.iter().rev() {
                if image(raw).is_some() {
                    let id = digest(raw);
                    if !next.0.contains_key(&id) {
                        unseen.push(id);
                    }
                } else if serde_json::from_str::<Item>(raw.get())
                    .is_ok_and(|it| it.kind == "reasoning" || it.kind == "function_call" || it.role.as_deref() == Some("assistant"))
                {
                    break;
                }
            }
            let withheld = unseen.len() > 1;
            next.0.extend(unseen.into_iter().map(|id| (id, withheld)));
        }
        if next.0.len() == self.0.len() {
            return Ok(false);
        }
        next.save(store, session)?;
        *self = next;
        Ok(true)
    }
}

impl Member<'_> {
    pub(super) fn reject_images(&mut self, got: &Result<responses::Usage, Error>, sent: &[Box<RawValue>]) -> std::io::Result<bool> {
        let (index, unsupported) = match got {
            Err(Error::InvalidImage(index)) => (*index, None),
            Err(Error::Status(400, why)) if self.no_images.is_none() && responses::for_images(why) => (None, Some(why)),
            _ => return Ok(false),
        };
        let changed = self.rejected_images.reject(self.store, &self.session, sent, index)?;
        if changed && let Some(why) = unsupported {
            *self.no_images = Some(format!("the model's service refused an image in this session (HTTP 400: {why})"));
        }
        Ok(changed)
    }
}
