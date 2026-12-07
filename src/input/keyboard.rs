//! Android key and text control messages for scrcpy v5.0.1.

use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};

const TYPE_KEYCODE: u8 = 0;
const TYPE_TEXT: u8 = 1;
const TYPE_SET_DISPLAY_POWER: u8 = 10;
const ACTION_DOWN: u8 = 0;
const ACTION_UP: u8 = 1;
const META_SHIFT_ON: u32 = 0x0000_0001;
const META_ALT_ON: u32 = 0x0000_0002;
const META_CTRL_ON: u32 = 0x0000_1000;
const META_META_ON: u32 = 0x0001_0000;
const MAX_TEXT_BYTES: usize = 300;

pub struct KeyboardTranslator {
    screen_on: bool,
}

impl Default for KeyboardTranslator {
    fn default() -> Self {
        Self { screen_on: true }
    }
}

impl KeyboardTranslator {
    pub fn translate(
        &mut self,
        physical_key: PhysicalKey,
        text: Option<&str>,
        pressed: bool,
        modifiers: ModifiersState,
    ) -> Vec<Vec<u8>> {
        if let Some(shortcut) = self.shortcut(physical_key, pressed, modifiers) {
            return shortcut;
        }
        if !pressed && text.is_some() {
            return Vec::new();
        }
        if pressed {
            if let Some(text) = text.filter(|text| !text.is_empty()) {
                return vec![encode_text(text)];
            }
        }
        let PhysicalKey::Code(code) = physical_key else {
            return Vec::new();
        };
        let Some(keycode) = android_keycode(code) else {
            return Vec::new();
        };
        let action = if pressed { ACTION_DOWN } else { ACTION_UP };
        vec![encode_key_event(action, keycode, 0, metastate(modifiers))]
    }

    fn shortcut(
        &mut self,
        physical_key: PhysicalKey,
        pressed: bool,
        modifiers: ModifiersState,
    ) -> Option<Vec<Vec<u8>>> {
        if !pressed {
            return None;
        }
        let PhysicalKey::Code(code) = physical_key else {
            return None;
        };
        if code == KeyCode::Escape {
            return Some(vec![
                encode_key_event(ACTION_DOWN, 4, 0, 0),
                encode_key_event(ACTION_UP, 4, 0, 0),
            ]);
        }
        if !modifiers.super_key() {
            return None;
        }
        let (keycode, meta) = match code {
            KeyCode::KeyC => (29, META_CTRL_ON),
            KeyCode::KeyV => (50, META_CTRL_ON),
            KeyCode::KeyX => (52, META_CTRL_ON),
            KeyCode::KeyA => (29, META_CTRL_ON),
            KeyCode::BracketLeft => (4, 0),
            KeyCode::KeyH => (3, 0),
            KeyCode::KeyO if modifiers.shift_key() => {
                self.screen_on = !self.screen_on;
                return Some(vec![vec![TYPE_SET_DISPLAY_POWER, u8::from(self.screen_on)]]);
            }
            _ => return None,
        };
        Some(vec![
            encode_key_event(ACTION_DOWN, keycode, 0, meta),
            encode_key_event(ACTION_UP, keycode, 0, meta),
        ])
    }
}

pub fn encode_key_event(action: u8, keycode: u32, repeat: u32, meta: u32) -> Vec<u8> {
    let mut packet = [0; 14];
    packet[0] = TYPE_KEYCODE;
    packet[1] = action;
    packet[2..6].copy_from_slice(&keycode.to_be_bytes());
    packet[6..10].copy_from_slice(&repeat.to_be_bytes());
    packet[10..14].copy_from_slice(&meta.to_be_bytes());
    packet.to_vec()
}

pub fn encode_text(text: &str) -> Vec<u8> {
    let mut length = text.len().min(MAX_TEXT_BYTES);
    while !text.is_char_boundary(length) {
        length -= 1;
    }
    let bytes = &text.as_bytes()[..length];
    let mut packet = Vec::with_capacity(5 + bytes.len());
    packet.push(TYPE_TEXT);
    packet.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    packet.extend_from_slice(bytes);
    packet
}

pub fn android_keycode(code: KeyCode) -> Option<u32> {
    Some(match code {
        KeyCode::KeyA => 29,
        KeyCode::KeyB => 30,
        KeyCode::KeyC => 31,
        KeyCode::KeyD => 32,
        KeyCode::KeyE => 33,
        KeyCode::KeyF => 34,
        KeyCode::KeyG => 35,
        KeyCode::KeyH => 36,
        KeyCode::KeyI => 37,
        KeyCode::KeyJ => 38,
        KeyCode::KeyK => 39,
        KeyCode::KeyL => 40,
        KeyCode::KeyM => 41,
        KeyCode::KeyN => 42,
        KeyCode::KeyO => 43,
        KeyCode::KeyP => 44,
        KeyCode::KeyQ => 45,
        KeyCode::KeyR => 46,
        KeyCode::KeyS => 47,
        KeyCode::KeyT => 48,
        KeyCode::KeyU => 49,
        KeyCode::KeyV => 50,
        KeyCode::KeyW => 51,
        KeyCode::KeyX => 52,
        KeyCode::KeyY => 53,
        KeyCode::KeyZ => 54,
        KeyCode::Digit0 => 7,
        KeyCode::Digit1 => 8,
        KeyCode::Digit2 => 9,
        KeyCode::Digit3 => 10,
        KeyCode::Digit4 => 11,
        KeyCode::Digit5 => 12,
        KeyCode::Digit6 => 13,
        KeyCode::Digit7 => 14,
        KeyCode::Digit8 => 15,
        KeyCode::Digit9 => 16,
        KeyCode::Enter | KeyCode::NumpadEnter => 66,
        KeyCode::Escape => 111,
        KeyCode::Backspace => 67,
        KeyCode::Delete => 112,
        KeyCode::Tab => 61,
        KeyCode::Space => 62,
        KeyCode::ArrowUp => 19,
        KeyCode::ArrowDown => 20,
        KeyCode::ArrowLeft => 21,
        KeyCode::ArrowRight => 22,
        KeyCode::ShiftLeft | KeyCode::ShiftRight => 59,
        KeyCode::ControlLeft | KeyCode::ControlRight => 113,
        KeyCode::AltLeft | KeyCode::AltRight => 57,
        KeyCode::SuperLeft | KeyCode::SuperRight => 117,
        KeyCode::Comma => 55,
        KeyCode::Period => 56,
        KeyCode::Minus => 69,
        KeyCode::Equal => 70,
        KeyCode::BracketLeft => 71,
        KeyCode::BracketRight => 72,
        KeyCode::Backslash => 73,
        KeyCode::Semicolon => 74,
        KeyCode::Quote => 75,
        KeyCode::Slash => 76,
        KeyCode::Backquote => 68,
        KeyCode::Home => 3,
        KeyCode::PageUp => 92,
        KeyCode::PageDown => 93,
        KeyCode::F1 => 131,
        KeyCode::F2 => 132,
        KeyCode::F3 => 133,
        KeyCode::F4 => 134,
        KeyCode::F5 => 135,
        KeyCode::F6 => 136,
        KeyCode::F7 => 137,
        KeyCode::F8 => 138,
        KeyCode::F9 => 139,
        KeyCode::F10 => 140,
        KeyCode::F11 => 141,
        KeyCode::F12 => 142,
        _ => return None,
    })
}

fn metastate(modifiers: ModifiersState) -> u32 {
    (if modifiers.shift_key() {
        META_SHIFT_ON
    } else {
        0
    }) | (if modifiers.alt_key() { META_ALT_ON } else { 0 })
        | (if modifiers.control_key() {
            META_CTRL_ON
        } else {
            0
        })
        | (if modifiers.super_key() {
            META_META_ON
        } else {
            0
        })
}

#[cfg(test)]
mod tests {
    use super::{android_keycode, encode_key_event, encode_text, KeyboardTranslator};
    use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};

    #[test]
    fn maps_letters_numbers_and_navigation_keys() {
        assert_eq!(android_keycode(KeyCode::KeyA), Some(29));
        assert_eq!(android_keycode(KeyCode::KeyZ), Some(54));
        assert_eq!(android_keycode(KeyCode::Digit0), Some(7));
        assert_eq!(android_keycode(KeyCode::ArrowLeft), Some(21));
        assert_eq!(android_keycode(KeyCode::Escape), Some(111));
    }

    #[test]
    fn serializes_keycode_and_utf8_text() {
        assert_eq!(
            encode_key_event(1, 66, 2, 0x1001),
            [0, 1, 0, 0, 0, 66, 0, 0, 0, 2, 0, 0, 16, 1]
        );
        assert_eq!(
            encode_text("hello"),
            [1, 0, 0, 0, 5, b'h', b'e', b'l', b'l', b'o']
        );
    }

    #[test]
    fn maps_macos_shortcuts_and_screen_toggle() {
        let mut keyboard = KeyboardTranslator::default();
        let cmd = ModifiersState::SUPER;
        let copy = keyboard.translate(PhysicalKey::Code(KeyCode::KeyC), None, true, cmd);
        assert_eq!(copy.len(), 2);
        assert_eq!(copy[0][10..14], 0x1000u32.to_be_bytes());
        let back = keyboard.translate(
            PhysicalKey::Code(KeyCode::Escape),
            None,
            true,
            ModifiersState::empty(),
        );
        assert_eq!(u32::from_be_bytes(back[0][2..6].try_into().unwrap()), 4);
        let home = keyboard.translate(PhysicalKey::Code(KeyCode::KeyH), None, true, cmd);
        assert_eq!(u32::from_be_bytes(home[0][2..6].try_into().unwrap()), 3);
        let screen = keyboard.translate(
            PhysicalKey::Code(KeyCode::KeyO),
            None,
            true,
            cmd | ModifiersState::SHIFT,
        );
        assert_eq!(screen, [vec![10, 0]]);
    }
}
