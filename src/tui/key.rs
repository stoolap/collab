//! Keys consumed by the shared application handlers.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum KeyCode {
    Backspace,
    Enter,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Tab,
    BackTab,
    Delete,
    Char(char),
    Esc,
    // An unbound key can still clear a selection or redraw the screen.
    Other,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct KeyModifiers(u8);

impl KeyModifiers {
    pub(super) const NONE: Self = Self(0);
    pub(super) const SHIFT: Self = Self(1);
    pub(super) const CONTROL: Self = Self(2);
    pub(super) const ALT: Self = Self(4);
    pub(super) const SUPER: Self = Self(8);
    // Keep unbound modifiers distinct from a plain key.
    pub(super) const OTHER: Self = Self(16);

    pub(super) fn is_empty(self) -> bool {
        self == Self::NONE
    }

    pub(super) fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub(super) fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }
}

impl std::ops::BitOr for KeyModifiers {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl std::ops::BitOrAssign for KeyModifiers {
    fn bitor_assign(&mut self, other: Self) {
        *self = *self | other;
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct KeyEvent {
    pub(super) code: KeyCode,
    pub(super) modifiers: KeyModifiers,
    pub(super) repeat: bool,
}

impl KeyEvent {
    pub(super) const fn new(code: KeyCode, modifiers: KeyModifiers) -> Self {
        Self { code, modifiers, repeat: false }
    }
}

impl From<KeyCode> for KeyEvent {
    fn from(code: KeyCode) -> Self {
        Self::new(code, KeyModifiers::NONE)
    }
}
