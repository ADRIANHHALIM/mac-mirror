//! Access to the system text pasteboard. macOS has no push notification for
//! arbitrary pasteboard changes, so callers read it when the user requests paste.

use objc2::rc::Retained;
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
use objc2_foundation::NSString;

pub struct SystemClipboard {
    pasteboard: Retained<NSPasteboard>,
}

impl Default for SystemClipboard {
    fn default() -> Self {
        Self {
            pasteboard: NSPasteboard::generalPasteboard(),
        }
    }
}

impl SystemClipboard {
    pub fn read_text(&self) -> Option<String> {
        let value = self
            .pasteboard
            .stringForType(unsafe { NSPasteboardTypeString })?;
        Some(value.to_string())
    }

    pub fn write_text(&self, text: &str) -> bool {
        let value = NSString::from_str(text);
        self.pasteboard
            .setString_forType(&value, unsafe { NSPasteboardTypeString })
    }
}
