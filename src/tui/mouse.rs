// Copyright 2026 Stoolap Contributors
// SPDX-License-Identifier: Apache-2.0

use super::{MouseEvent, MouseEventKind, Position, Rect};
use crossterm::event::MouseButton;

/// Keep the hit from the frame that received the press, not the release.
pub(super) struct Mouse<T>(Option<(Position, Rect, T)>);

impl<T> Default for Mouse<T> {
    fn default() -> Self {
        Self(None)
    }
}

pub(super) fn left(kind: MouseEventKind) -> bool {
    matches!(kind, MouseEventKind::Down(MouseButton::Left) | MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left))
}

pub(super) fn capture() -> bool {
    std::env::var_os("COLLAB_MOUSE").is_none_or(|v| v != "0")
}

impl<T: Clone + Eq> Mouse<T> {
    pub(super) fn clear(&mut self) {
        self.0 = None;
    }

    /// `hits` starts with the topmost hit. A drag never activates a hit.
    pub(super) fn update<'a>(&mut self, event: MouseEvent, hits: impl Iterator<Item = &'a (Rect, T)> + Clone, button: impl FnOnce(&T) -> bool) -> Option<T>
    where
        T: 'a,
    {
        if !event.modifiers.is_empty() && left(event.kind) {
            self.clear();
            return None;
        }
        let at = Position::new(event.column, event.row);
        match event.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.0 = hits.into_iter().find(|(rect, _)| rect.contains(at)).map(|(rect, target)| (at, *rect, target.clone()));
                None
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                self.clear();
                None
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let (press, before, target) = self.0.take()?;
                let over = hits.clone().find(|(rect, _)| rect.contains(at));
                let button = button(&target);
                if (press == at || button) && over.is_some_and(|(_, hit)| *hit == target) {
                    return Some(target);
                }
                // A frame moved the button while the pointer stayed still.
                // Do not activate the new button under the pointer.
                (button && press == at && hits.into_iter().any(|(rect, hit)| *rect != before && *hit == target)).then_some(target)
            }
            _ => None,
        }
    }
}
