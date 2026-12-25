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
    #[serde(borrow)]
    output: Vec<ImagePart<'a>>,
}

#[derive(Deserialize)]
struct ImagePart<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(default)]
    text: Option<std::borrow::Cow<'a, str>>,
}

#[derive(Serialize)]
pub(super) struct Replacement<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    call_id: &'a str,
    output: std::borrow::Cow<'a, str>,
}

fn image(raw: &RawValue) -> Option<Image<'_>> {
    let text = raw.get();
    if !text.contains("\"input_image\"") {
        return None;
    }
    let image: Image<'_> = serde_json::from_str(text).ok()?;
    (image.kind == "function_call_output" && image.output.iter().any(|part| part.kind == "input_image")).then_some(image)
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
        let Image { call_id, output, .. } = image(raw)?;
        let withheld = *self.0.get(&digest(raw))?;
        let text = if withheld { WITHHELD } else { REFUSED };
        let output = output
            .into_iter()
            .find(|part| part.kind == "input_text")
            .and_then(|part| part.text)
            .map_or_else(|| text.into(), |text| format!("Images withheld.\n{text}").into());
        Some(Replacement { kind: "function_call_output", call_id, output })
    }

    /// A new projection, if any. The index refers to the actual slice
    /// sent, after the developer item.
    /// Without `updates`, the slice's effort updates were not sent.
    fn with_rejection(&self, sent: &[Box<RawValue>], index: Option<usize>, updates: bool) -> Option<Self> {
        let mut next = self.clone();
        if let Some(index) = index {
            let raw = sent.iter().filter(|i| updates || store::effort_of(i).is_none()).nth(index.checked_sub(1)?).filter(|raw| image(raw).is_some())?;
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
        (next.0.len() != self.0.len()).then_some(next)
    }
}

#[derive(Default)]
pub(super) struct ImageRetry {
    tried: bool,
    trial: Option<RejectedImages>,
    capability: Option<String>,
}

impl ImageRetry {
    pub(super) fn projected<'a>(&'a self, kept: &'a RejectedImages) -> &'a RejectedImages {
        self.trial.as_ref().unwrap_or(kept)
    }

    pub(super) fn observe(
        &mut self,
        member: &mut Member<'_>,
        got: &Result<responses::Usage, Error>,
        sent: &[Box<RawValue>],
        updates: bool,
    ) -> std::io::Result<bool> {
        let (trial, capability) = (self.trial.take(), self.capability.take());
        match got {
            Ok(_) => {
                if let Some(images) = trial {
                    images.save(member.store, &member.session)?;
                    *member.rejected_images = images;
                }
                if let Some(why) = capability {
                    *member.no_images = Some(why);
                }
                Ok(false)
            }
            Err(error) => {
                let unspecified = member.refusal.as_ref().filter(|why| responses::unspecified_capability(why));
                let (index, plan, probe) = match (error, unspecified) {
                    (Error::InvalidImage(index), _) => (*index, None, false),
                    (Error::ImageCapability(index), _) => (Some(*index), Some(error.to_string()), false),
                    (_, Some(why)) if !self.tried && member.no_images.is_none() => (None, Some(format!("HTTP 400: {why}")), true),
                    _ => return Ok(false),
                };
                let Some(images) = member.rejected_images.with_rejection(sent, index, updates) else { return Ok(false) };
                if probe {
                    // A refusal with no part is not evidence against an image.
                    // Try the projection once before keeping it.
                    self.trial = Some(images);
                } else {
                    images.save(member.store, &member.session)?;
                    *member.rejected_images = images;
                }
                if self.tried {
                    return Ok(false);
                }
                self.tried = true;
                if let Some(why) = plan {
                    self.capability = Some(format!("the model's service refused an image in this session ({why})"));
                }
                Ok(true)
            }
        }
    }
}
