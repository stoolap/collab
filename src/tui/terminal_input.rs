use crossterm::event::{KeyCode as Code, KeyEvent as Event, KeyModifiers as Mod};

use super::key::{KeyCode, KeyEvent, KeyModifiers};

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
}
