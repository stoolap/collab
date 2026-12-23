use crossterm::event::{KeyCode as Code, KeyEvent as Event, KeyModifiers as Mod, MouseButton::Left};

use super::key::{KeyCode, KeyEvent, KeyModifiers};
use super::{Ev, MouseEvent, MouseEventKind, Pointer, PointerPhase, Sender, TermEvent, event, io, thread};
/// The terminal's keys, pastes, clicks and wheel as events, on a thread.
pub(super) fn read_keys(tx: Sender<Ev>) -> io::Result<()> {
    read_keys_using(tx, event::read)
}

pub(crate) fn read_keys_using(tx: Sender<Ev>, mut read: impl FnMut() -> io::Result<TermEvent> + Send + 'static) -> io::Result<()> {
    thread::Builder::new().name("keys".into()).spawn(move || {
        loop {
            let e = match read() {
                Ok(e) => e,
                Err(e) => {
                    let _ = tx.send(Ev::KeyReadFailed(e));
                    return;
                }
            };
            let ev = match e {
                TermEvent::Key(k) => match terminal_key(k) {
                    Some(key) => Ev::Key(key),
                    None => continue,
                },
                TermEvent::Paste(s) => Ev::Paste(s),
                TermEvent::Resize(..) => Ev::TerminalResize,
                TermEvent::Mouse(m) => match Pointer::from_terminal(m) {
                    Some(pointer) => Ev::Mouse(pointer),
                    None => continue,
                },
                _ => continue,
            };
            if tx.send(ev).is_err() {
                break;
            }
        }
    })?;
    Ok(())
}

impl Pointer {
    pub(crate) fn from_terminal(event: MouseEvent) -> Option<Self> {
        let phase = match event.kind {
            MouseEventKind::Down(Left) => PointerPhase::Down,
            MouseEventKind::Drag(Left) => PointerPhase::Drag,
            MouseEventKind::Up(Left) => PointerPhase::Up,
            MouseEventKind::ScrollUp => PointerPhase::Scroll(-1),
            MouseEventKind::ScrollDown => PointerPhase::Scroll(1),
            _ => return None,
        };
        Some(Self { phase, column: event.column, row: event.row, modifiers: event.modifiers.bits() })
    }

    pub(super) fn to_terminal(self) -> MouseEvent {
        let kind = match self.phase {
            PointerPhase::Down => MouseEventKind::Down(Left),
            PointerPhase::Drag => MouseEventKind::Drag(Left),
            PointerPhase::Up => MouseEventKind::Up(Left),
            PointerPhase::Scroll(by) => {
                if by < 0 {
                    MouseEventKind::ScrollUp
                } else {
                    MouseEventKind::ScrollDown
                }
            }
        };
        MouseEvent { kind, column: self.column, row: self.row, modifiers: Mod::from_bits_retain(self.modifiers) }
    }
}

pub(super) fn terminal_key(key: Event) -> Option<KeyEvent> {
    if key.is_release() {
        return None;
    }
    let code = match key.code {
        Code::Backspace => KeyCode::Backspace,
        Code::Enter => KeyCode::Enter,
        Code::Left => KeyCode::Left,
        Code::Right => KeyCode::Right,
        Code::Up => KeyCode::Up,
        Code::Down => KeyCode::Down,
        Code::Home => KeyCode::Home,
        Code::End => KeyCode::End,
        Code::PageUp => KeyCode::PageUp,
        Code::PageDown => KeyCode::PageDown,
        Code::Tab => KeyCode::Tab,
        Code::BackTab => KeyCode::BackTab,
        Code::Delete => KeyCode::Delete,
        Code::Char(c) => KeyCode::Char(c),
        Code::Esc => KeyCode::Esc,
        _ => KeyCode::Other,
    };
    let mut modifiers = KeyModifiers::NONE;
    for (raw, shared) in
        [(Mod::SHIFT, KeyModifiers::SHIFT), (Mod::CONTROL, KeyModifiers::CONTROL), (Mod::ALT, KeyModifiers::ALT), (Mod::SUPER, KeyModifiers::SUPER)]
    {
        if key.modifiers.contains(raw) {
            modifiers |= shared;
        }
    }
    if !(key.modifiers - (Mod::SHIFT | Mod::CONTROL | Mod::ALT | Mod::SUPER)).is_empty() {
        modifiers |= KeyModifiers::OTHER;
    }
    // ⌘ is no text: ⌘Z and ⇧⌘Z are Ctrl+Z and Ctrl+Shift+Z, its other letters do nothing
    let code = match code {
        KeyCode::Char('z' | 'Z') if key.modifiers - Mod::SHIFT == Mod::SUPER => {
            let shift = if key.modifiers.contains(Mod::SHIFT) { KeyModifiers::SHIFT } else { KeyModifiers::NONE };
            modifiers = KeyModifiers::CONTROL | shift;
            KeyCode::Char('z')
        }
        KeyCode::Char(_) if modifiers.contains(KeyModifiers::SUPER) => KeyCode::Other,
        code => code,
    };
    Some(KeyEvent { code, modifiers, repeat: key.is_repeat() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEventKind;

    #[test]
    fn terminal_keeps_repeat_raw_case_and_extra_modifiers_but_drops_release() {
        let raw = Event::new_with_kind(Code::Char('a'), Mod::CONTROL | Mod::ALT | Mod::SHIFT | Mod::META, KeyEventKind::Repeat);
        assert_eq!(
            terminal_key(raw),
            Some(KeyEvent {
                code: KeyCode::Char('a'),
                modifiers: KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT | KeyModifiers::OTHER,
                repeat: true,
            })
        );
        assert_eq!(terminal_key(Event::new_with_kind(Code::Esc, Mod::NONE, KeyEventKind::Release)), None);
        assert_eq!(terminal_key(Event::new(Code::F(4), Mod::SUPER)), Some(KeyEvent::new(KeyCode::Other, KeyModifiers::SUPER)));
        assert_eq!(terminal_key(Event::new(Code::BackTab, Mod::SHIFT)), Some(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)));
    }

    #[test]
    fn command_letters_are_no_text_and_command_z_is_ctrl_z() {
        let command = |c, more| terminal_key(Event::new(Code::Char(c), Mod::SUPER | more)).unwrap();
        assert_eq!(command('z', Mod::NONE), KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL));
        assert_eq!(command('Z', Mod::SHIFT), KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL | KeyModifiers::SHIFT));
        assert_eq!(command('s', Mod::NONE), KeyEvent::new(KeyCode::Other, KeyModifiers::SUPER));
        assert_eq!(command('z', Mod::ALT), KeyEvent::new(KeyCode::Other, KeyModifiers::SUPER | KeyModifiers::ALT));
    }
}
