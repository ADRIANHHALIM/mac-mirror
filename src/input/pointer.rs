//! Coordinate mapping and scrcpy v5.0.1 touch/scroll control packets.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Viewport {
    pub fn aspect_fit(
        window_width: u32,
        window_height: u32,
        screen_width: u32,
        screen_height: u32,
    ) -> Option<Self> {
        if window_width == 0 || window_height == 0 || screen_width == 0 || screen_height == 0 {
            return None;
        }
        let ratio = screen_width as f64 / screen_height as f64;
        let mut width = window_width as f64;
        let mut height = width / ratio;
        if height > window_height as f64 {
            height = window_height as f64;
            width = height * ratio;
        }
        Some(Self {
            x: (window_width as f64 - width) / 2.0,
            y: (window_height as f64 - height) / 2.0,
            width,
            height,
        })
    }

    pub fn map(self, x: f64, y: f64, screen_width: u32, screen_height: u32) -> Option<(u32, u32)> {
        if x < self.x || y < self.y || x >= self.x + self.width || y >= self.y + self.height {
            return None;
        }
        let mapped_x = ((x - self.x) / self.width * screen_width as f64).floor() as u32;
        let mapped_y = ((y - self.y) / self.height * screen_height as f64).floor() as u32;
        Some((
            mapped_x.min(screen_width - 1),
            mapped_y.min(screen_height - 1),
        ))
    }
}

#[derive(Default)]
pub struct PointerController {
    dimensions: Option<(u32, u32, u32, u32)>, // viewport window then Android display
    cursor: Option<(f64, f64)>,
    pressed: bool,
}

impl PointerController {
    pub fn set_dimensions(
        &mut self,
        window_width: u32,
        window_height: u32,
        screen_width: u32,
        screen_height: u32,
    ) {
        self.dimensions = Some((window_width, window_height, screen_width, screen_height));
    }

    pub fn cursor_moved(&mut self, x: f64, y: f64) -> Option<[u8; 32]> {
        self.cursor = Some((x, y));
        self.touch_packet(
            2,
            if self.pressed { 0.5 } else { 0.0 },
            0,
            u32::from(self.pressed),
        )
    }

    /// Only the primary mouse button maps to Android touch in this step.
    pub fn primary_button(&mut self, pressed: bool) -> Option<[u8; 32]> {
        let action = if pressed { 0 } else { 1 };
        self.pressed = pressed;
        self.touch_packet(
            action,
            if pressed { 1.0 } else { 0.0 },
            if pressed { 1 } else { 0 },
            if pressed { 1 } else { 0 },
        )
    }

    pub fn scroll(&self, horizontal: f32, vertical: f32) -> Option<[u8; 21]> {
        let (x, y) = self.cursor?;
        let (window_width, window_height, screen_width, screen_height) = self.dimensions?;
        let viewport =
            Viewport::aspect_fit(window_width, window_height, screen_width, screen_height)?;
        let (x, y) = viewport.map(x, y, screen_width, screen_height)?;
        let mut packet = [0; 21];
        packet[0] = 3;
        write_position(&mut packet[1..13], x, y, screen_width, screen_height);
        packet[13..15].copy_from_slice(&scroll_fixed(horizontal).to_be_bytes());
        packet[15..17].copy_from_slice(&scroll_fixed(vertical).to_be_bytes());
        // Mouse button state is currently zero for trackpad scroll.
        packet[17..21].copy_from_slice(&0u32.to_be_bytes());
        Some(packet)
    }

    pub fn cancel(&mut self) -> Option<[u8; 32]> {
        if self.pressed {
            self.primary_button(false)
        } else {
            None
        }
    }

    fn touch_packet(
        &self,
        action: u8,
        pressure: f32,
        action_button: u32,
        buttons: u32,
    ) -> Option<[u8; 32]> {
        let (x, y) = self.cursor?;
        let (window_width, window_height, screen_width, screen_height) = self.dimensions?;
        if screen_width > u16::MAX as u32 || screen_height > u16::MAX as u32 {
            return None;
        }
        let viewport =
            Viewport::aspect_fit(window_width, window_height, screen_width, screen_height)?;
        let (x, y) = viewport.map(x, y, screen_width, screen_height)?;
        let mut packet = [0; 32];
        packet[0] = 2;
        packet[1] = action;
        packet[2..10].copy_from_slice(&u64::MAX.to_be_bytes()); // scrcpy mouse pointer ID (-1)
        write_position(&mut packet[10..22], x, y, screen_width, screen_height);
        let pressure = (pressure.clamp(0.0, 1.0) * u16::MAX as f32).round() as u16;
        packet[22..24].copy_from_slice(&pressure.to_be_bytes());
        packet[24..28].copy_from_slice(&action_button.to_be_bytes());
        packet[28..32].copy_from_slice(&buttons.to_be_bytes());
        Some(packet)
    }
}

fn write_position(out: &mut [u8], x: u32, y: u32, screen_width: u32, screen_height: u32) {
    out[0..4].copy_from_slice(&(x as i32).to_be_bytes());
    out[4..8].copy_from_slice(&(y as i32).to_be_bytes());
    out[8..10].copy_from_slice(&(screen_width as u16).to_be_bytes());
    out[10..12].copy_from_slice(&(screen_height as u16).to_be_bytes());
}

fn scroll_fixed(value: f32) -> i16 {
    ((value.clamp(-16.0, 16.0) / 16.0) * i16::MAX as f32).round() as i16
}

#[cfg(test)]
mod tests {
    use super::{PointerController, Viewport};

    #[test]
    fn maps_portrait_and_landscape_coordinates() {
        let portrait = Viewport::aspect_fit(400, 800, 1080, 2400).unwrap();
        assert_eq!(portrait.map(200.0, 400.0, 1080, 2400), Some((540, 1200)));
        let landscape = Viewport::aspect_fit(800, 400, 2400, 1080).unwrap();
        assert_eq!(landscape.map(400.0, 200.0, 2400, 1080), Some((1200, 540)));
    }

    #[test]
    fn excludes_letterbox_and_window_outside() {
        let viewport = Viewport::aspect_fit(800, 800, 1080, 2400).unwrap();
        assert!(viewport.map(100.0, 400.0, 1080, 2400).is_none());
        assert!(viewport.map(400.0, 800.0, 1080, 2400).is_none());
        assert_eq!(viewport.map(400.0, 400.0, 1080, 2400), Some((540, 1200)));
    }

    #[test]
    fn encodes_touch_and_scroll_control_packet_shapes() {
        let mut pointer = PointerController::default();
        pointer.set_dimensions(400, 800, 1080, 2400);
        pointer.cursor_moved(200.0, 400.0);
        let down = pointer.primary_button(true).unwrap();
        assert_eq!(down[0..2], [2, 0]);
        assert_eq!(&down[2..10], &u64::MAX.to_be_bytes());
        assert_eq!(&down[10..18], &[0, 0, 2, 28, 0, 0, 4, 176]);
        assert_eq!(
            u16::from_be_bytes(down[22..24].try_into().unwrap()),
            u16::MAX
        );
        let movement = pointer.cursor_moved(201.0, 401.0).unwrap();
        assert_eq!(movement[1], 2);
        let up = pointer.primary_button(false).unwrap();
        assert_eq!(up[1], 1);
        let scroll = pointer.scroll(0.5, -1.0).unwrap();
        assert_eq!(scroll[0], 3);
        assert!(i16::from_be_bytes(scroll[15..17].try_into().unwrap()) < 0);
    }
}
