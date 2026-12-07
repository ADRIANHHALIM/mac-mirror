//! Clipboard packets for the scrcpy v5 control protocol.

use std::io::{self, Read};

const TYPE_GET_CLIPBOARD: u8 = 8;
const TYPE_SET_CLIPBOARD: u8 = 9;
const TYPE_DEVICE_CLIPBOARD: u8 = 0;
const TYPE_DEVICE_CLIPBOARD_ACK: u8 = 1;
const MAX_CLIPBOARD_BYTES: usize = 256 * 1024 - 14;

#[derive(Debug, PartialEq, Eq)]
pub enum DeviceClipboardMessage {
    Clipboard(String),
    Acknowledged(u64),
}

/// Encode a host-to-device clipboard update. `paste` asks Android to paste it
/// immediately after updating its clipboard.
pub fn encode_set_clipboard(text: &str, sequence: u64, paste: bool) -> Vec<u8> {
    let mut length = text.len().min(MAX_CLIPBOARD_BYTES);
    while !text.is_char_boundary(length) {
        length -= 1;
    }
    let bytes = &text.as_bytes()[..length];
    let mut packet = Vec::with_capacity(14 + bytes.len());
    packet.push(TYPE_SET_CLIPBOARD);
    packet.extend_from_slice(&sequence.to_be_bytes());
    packet.push(u8::from(paste));
    packet.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    packet.extend_from_slice(bytes);
    packet
}

/// Ask the Android client to place its clipboard text in the device message stream.
pub fn encode_get_clipboard(copy_key: bool) -> [u8; 2] {
    [TYPE_GET_CLIPBOARD, u8::from(copy_key)]
}

/// Read one scrcpy DeviceMessage: clipboard (type 0) or clipboard ack (type 1).
pub fn read_device_message(reader: &mut impl Read) -> io::Result<DeviceClipboardMessage> {
    let mut kind = [0];
    reader.read_exact(&mut kind)?;
    match kind[0] {
        TYPE_DEVICE_CLIPBOARD => {
            let mut length = [0; 4];
            reader.read_exact(&mut length)?;
            let length = u32::from_be_bytes(length) as usize;
            if length > MAX_CLIPBOARD_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "clipboard is too large",
                ));
            }
            let mut bytes = vec![0; length];
            reader.read_exact(&mut bytes)?;
            let text = String::from_utf8(bytes).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "clipboard is not UTF-8")
            })?;
            Ok(DeviceClipboardMessage::Clipboard(text))
        }
        TYPE_DEVICE_CLIPBOARD_ACK => {
            let mut sequence = [0; 8];
            reader.read_exact(&mut sequence)?;
            Ok(DeviceClipboardMessage::Acknowledged(u64::from_be_bytes(
                sequence,
            )))
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unknown device message",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        encode_get_clipboard, encode_set_clipboard, read_device_message, DeviceClipboardMessage,
    };
    use std::io::Cursor;

    #[test]
    fn encodes_set_and_get_clipboard_messages() {
        assert_eq!(
            encode_set_clipboard("hi", 7, true),
            [9, 0, 0, 0, 0, 0, 0, 0, 7, 1, 0, 0, 0, 2, b'h', b'i']
        );
        assert_eq!(encode_get_clipboard(false), [8, 0]);
    }

    #[test]
    fn reads_device_clipboard_and_ack_messages() {
        let mut clipboard = Cursor::new([0, 0, 0, 0, 2, b'o', b'k']);
        assert_eq!(
            read_device_message(&mut clipboard).unwrap(),
            DeviceClipboardMessage::Clipboard("ok".into())
        );
        let mut ack = Cursor::new([1, 0, 0, 0, 0, 0, 0, 0, 7]);
        assert_eq!(
            read_device_message(&mut ack).unwrap(),
            DeviceClipboardMessage::Acknowledged(7)
        );
    }

    #[test]
    fn truncates_only_at_utf8_boundary() {
        let text = format!("{}é", "x".repeat(256 * 1024 - 15));
        let packet = encode_set_clipboard(&text, 1, false);
        assert_eq!(
            u32::from_be_bytes(packet[10..14].try_into().unwrap()) as usize,
            packet.len() - 14
        );
        assert!(std::str::from_utf8(&packet[14..]).is_ok());
    }
}
