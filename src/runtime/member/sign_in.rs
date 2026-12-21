//! Sign-in event payloads. Providers own the sign-in operations.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Provider {
    Codex,
}

/// Why the sign-in window opens: the window says it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Need {
    /// The user asked for it: /login or a model choice.
    Asked,
    /// No sign-in is kept.
    Missing,
    /// The kept sign-in can no longer be used: its refresh was refused,
    /// or it does not allow the plan's use.
    Ended,
}
