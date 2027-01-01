use alacritty_terminal::term::TermMode;
use gpui_kit::Keystroke;

pub(crate) enum Key {
    Cursor(u8),
    Bytes(Vec<u8>),
}

impl Key {
    pub fn encode(self, mode: TermMode) -> Vec<u8> {
        match self {
            Self::Cursor(code) => {
                let prefix = if mode.contains(TermMode::APP_CURSOR) {
                    b'O'
                } else {
                    b'['
                };
                vec![27, prefix, code]
            }
            Self::Bytes(bytes) => bytes,
        }
    }
}

pub(crate) fn sequence(key: &Keystroke) -> Option<Key> {
    let modifiers = key.modifiers;
    if modifiers.platform || modifiers.function {
        return None;
    }
    let modifier = 1
        + u8::from(modifiers.shift)
        + 2 * u8::from(modifiers.alt)
        + 4 * u8::from(modifiers.control);
    let cursor = match key.key.as_str() {
        "up" => Some('A'),
        "down" => Some('B'),
        "right" => Some('C'),
        "left" => Some('D'),
        "home" => Some('H'),
        "end" => Some('F'),
        _ => None,
    };
    if let Some(cursor) = cursor {
        return Some(if modifier > 1 {
            Key::Bytes(format!("\x1b[1;{modifier}{cursor}").into_bytes())
        } else {
            Key::Cursor(cursor as u8)
        });
    }
    other_key(key, modifier).map(Key::Bytes)
}

fn other_key(key: &Keystroke, modifier: u8) -> Option<Vec<u8>> {
    let modifiers = key.modifiers;
    let function = match key.key.as_str() {
        "insert" => Some(2),
        "delete" => Some(3),
        "pageup" => Some(5),
        "pagedown" => Some(6),
        "f5" => Some(15),
        "f6" => Some(17),
        "f7" => Some(18),
        "f8" => Some(19),
        "f9" => Some(20),
        "f10" => Some(21),
        "f11" => Some(23),
        "f12" => Some(24),
        _ => None,
    };
    if let Some(function) = function {
        return Some(
            if modifier == 1 {
                format!("\x1b[{function}~")
            } else {
                format!("\x1b[{function};{modifier}~")
            }
            .into_bytes(),
        );
    }
    let low_function = match key.key.as_str() {
        "f1" => Some('P'),
        "f2" => Some('Q'),
        "f3" => Some('R'),
        "f4" => Some('S'),
        _ => None,
    };
    if let Some(function) = low_function {
        return Some(
            if modifier == 1 {
                format!("\x1bO{function}")
            } else {
                format!("\x1b[1;{modifier}{function}")
            }
            .into_bytes(),
        );
    }
    let input = match key.key.as_str() {
        "enter" => vec![b'\r'],
        "tab" if modifiers.shift => return Some(b"\x1b[Z".to_vec()),
        "tab" => vec![b'\t'],
        "backspace" if modifiers.control => vec![8],
        "backspace" => vec![127],
        "escape" => vec![27],
        _ if modifiers.control => {
            let [byte] = key.key.as_bytes() else {
                return None;
            };
            let control = match byte {
                b'a'..=b'z' | b'A'..=b'Z' | b'['..=b'_' => byte & 0x1f,
                b' ' | b'@' => 0,
                b'?' => 127,
                _ => return None,
            };
            vec![control]
        }
        _ => key.key_char.as_ref()?.as_bytes().to_vec(),
    };
    let prefix_meta = modifiers.alt && key.key_char.as_deref().is_none_or(|text| text.is_ascii());
    if prefix_meta {
        Some(std::iter::once(27).chain(input).collect())
    } else {
        Some(input)
    }
}

pub(crate) fn paste(text: String, mode: TermMode) -> Vec<u8> {
    if mode.contains(TermMode::BRACKETED_PASTE) {
        let text = text.replace('\x1b', "");
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}
