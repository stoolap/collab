// Copyright 2026 Stoolap Contributors
// SPDX-License-Identifier: Apache-2.0

use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Page, SETTLE, evaluate_reply};
use crate::browser::cdp::{Error, Wait};

pub(super) const WORLD: &str = "collab-interaction";
const SCRIPT: &str = include_str!("../interaction.js");

#[derive(Default)]
pub(super) struct Interaction {
    world: Option<String>,
    next: u64,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
pub(crate) enum Target {
    Id(u64),
    Selector(String),
}

pub(super) enum Action {
    Click(Target),
    Type(Target, String),
    Key(String),
    Hover(Target),
}

fn rejected(why: &str) -> Error {
    Error::Rejected(why.into())
}

pub(super) fn after_send(error: Error) -> Error {
    match error {
        Error::Transport { why, .. } => Error::Transport { why, sent: true },
        error => error,
    }
}

pub(super) fn before_send(error: Error) -> Error {
    match error {
        Error::Transport { why, .. } => Error::Transport { why, sent: false },
        error => error,
    }
}

impl Page {
    pub(in crate::browser) fn next_element_number(&self) -> u64 {
        self.interaction.next
    }

    pub(in crate::browser) fn set_next_element_number(&mut self, next: u64) {
        self.interaction.next = next;
    }

    fn world(&mut self, wait: Wait<'_>) -> Result<String, Error> {
        let tree = self.call("Page.getFrameTree", json!({}), wait)?;
        let frame = tree["frameTree"]["frame"]["id"].as_str().ok_or_else(|| rejected("Chromium did not report the main frame."))?;
        let context = self.call("Page.createIsolatedWorld", json!({"frameId":frame,"worldName":WORLD}), wait)?;
        let id = context["executionContextId"].as_u64().ok_or_else(|| rejected("Chromium did not create the page's interaction world."))?;
        self.events.contexts.get(&id).cloned().ok_or_else(|| rejected("The page changed before its interaction world was ready. Read the page again."))
    }

    pub(in crate::browser) fn interact(&mut self, op: &str, target: Option<&Target>, text: Option<&str>, wait: Wait<'_>) -> Result<Value, Error> {
        let world = self.world(wait)?;
        let args = json!([op, target, text]);
        let call = format!("globalThis.collabInteraction(...{args})");
        let expression = if self.interaction.world.as_ref() == Some(&world) {
            call
        } else {
            // A same-document execution can retry initialization, but must not
            // reset the numbers already returned by that document.
            let first = self.interaction.next.max(1);
            format!("globalThis.collabInteraction ??= ({SCRIPT})({first}); {call}")
        };
        let mut reply = evaluate_reply(self.call(
            "Runtime.evaluate",
            json!({"expression":expression,"uniqueContextId":world,"returnByValue":true,"awaitPromise":true}),
            wait,
        )?)?;
        let next = reply["next"].as_u64().ok_or_else(|| rejected("Chromium did not return an interaction result."))?;
        self.interaction.world = Some(world);
        self.interaction.next = self.interaction.next.max(next);
        if let Some(error) = reply["error"].as_str() {
            return Err(rejected(error));
        }
        Ok(reply["value"].take())
    }

    pub(super) fn outline(&mut self, target: Option<&Target>, wait: Wait<'_>) -> Result<String, Error> {
        self.interact("read", target, None, wait)?.as_str().map(str::to_owned).ok_or_else(|| rejected("Chromium did not return an outline."))
    }

    pub(super) fn act(&mut self, action: Action, wait: Wait<'_>) -> Result<String, Error> {
        self.interact("before", None, None, wait).map_err(before_send)?;
        self.events.reset_notices();
        let click = matches!(&action, Action::Click(_));
        match action {
            Action::Click(target) | Action::Hover(target) => {
                let point = self.interact("point", Some(&target), None, wait)?;
                let (Some(x), Some(y)) = (point[0].as_f64(), point[1].as_f64()) else {
                    return Err(rejected("Chromium did not return a visible target."));
                };
                if click {
                    self.call("Input.dispatchMouseEvent", json!({"type":"mousePressed","x":x,"y":y,"button":"left","buttons":1,"clickCount":1}), wait)?;
                    self.call("Input.dispatchMouseEvent", json!({"type":"mouseReleased","x":x,"y":y,"button":"left","buttons":0,"clickCount":1}), wait)
                        .map_err(after_send)?;
                } else {
                    self.call("Input.dispatchMouseEvent", json!({"type":"mouseMoved","x":x,"y":y}), wait)?;
                }
            }
            Action::Type(target, text) => {
                if self.interact("type", Some(&target), Some(&text), wait)? == true {
                    if text.is_empty() {
                        self.key("Backspace", wait).map_err(after_send)?;
                    } else {
                        self.call("Input.insertText", json!({"text":text}), wait).map_err(after_send)?;
                    }
                }
            }
            Action::Key(key) => self.key(&key, wait)?,
        }
        self.after_effect(&Value::Null, wait)
    }

    fn key(&mut self, spec: &str, wait: Wait<'_>) -> Result<(), Error> {
        let (modifiers, key) = match spec.rsplit_once('+') {
            Some((modifiers, key)) if !key.is_empty() => {
                let mut bits = 0;
                for modifier in modifiers.split('+') {
                    bits |= match modifier {
                        "Alt" => 1,
                        "Ctrl" | "Control" => 2,
                        "Meta" => 4,
                        "Shift" => 8,
                        _ => return Err(rejected("Use Alt, Ctrl, Meta, or Shift as a key modifier.")),
                    };
                }
                (bits, key)
            }
            _ => (0, spec),
        };
        let (code, number, typed) = match key {
            "Enter" => ("Enter".into(), 13, "\r"),
            "Tab" => ("Tab".into(), 9, ""),
            "Escape" => ("Escape".into(), 27, ""),
            "Backspace" => ("Backspace".into(), 8, ""),
            "Delete" => ("Delete".into(), 46, ""),
            "Home" => ("Home".into(), 36, ""),
            "End" => ("End".into(), 35, ""),
            "PageUp" => ("PageUp".into(), 33, ""),
            "PageDown" => ("PageDown".into(), 34, ""),
            "ArrowLeft" => ("ArrowLeft".into(), 37, ""),
            "ArrowUp" => ("ArrowUp".into(), 38, ""),
            "ArrowRight" => ("ArrowRight".into(), 39, ""),
            "ArrowDown" => ("ArrowDown".into(), 40, ""),
            " " | "Space" => ("Space".into(), 32, " "),
            _ => match key.as_bytes() {
                [c] if c.is_ascii_alphabetic() => (format!("Key{}", c.to_ascii_uppercase() as char), c.to_ascii_uppercase(), key),
                [c] if c.is_ascii_digit() => (format!("Digit{}", *c as char), *c, key),
                _ if key.chars().count() == 1 => (String::new(), 0, key),
                _ => return Err(rejected("Use a single character or a named key such as Enter, Tab, Escape, or ArrowDown.")),
            },
        };
        let key = if key == "Space" { " " } else { key };
        let mut args = json!({"type":"keyDown","modifiers":modifiers,"key":key,"code":code,"windowsVirtualKeyCode":number});
        if modifiers & 7 == 0 && !typed.is_empty() {
            args["text"] = typed.into();
        }
        self.call("Input.dispatchKeyEvent", args.clone(), wait)?;
        args["type"] = "keyUp".into();
        if let Some(args) = args.as_object_mut() {
            args.remove("text");
        }
        self.call("Input.dispatchKeyEvent", args, wait).map_err(after_send)?;
        Ok(())
    }

    pub(super) fn after_effect(&mut self, nav: &Value, wait: Wait<'_>) -> Result<String, Error> {
        #[cfg(test)]
        let before = Instant::now();
        let limit = Wait { until: wait.until.min(Instant::now() + SETTLE), ..wait };
        let unsettled = self.settle(nav, limit).map_err(after_send)?;
        #[cfg(test)]
        {
            self.settle_time += before.elapsed();
        }
        let reply = self.interact("after", None, None, wait).map_err(after_send)?;
        let mut text = reply.as_str().unwrap_or_default().to_owned();
        for notice in self.events.console_errors.drain(..).chain(self.events.failed_requests.drain(..)).chain(unsettled) {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&notice);
        }
        if text.is_empty() {
            text.push_str("No visible change.");
        }
        Ok(text)
    }
}
