pub mod adb;
pub mod audio;
pub mod discovery;
pub mod input;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod qr;
pub mod stream;

use std::collections::VecDeque;
use std::sync::Arc;
use std::thread;

use discovery::AppEvent;
use qr::PairingSession;
use softbuffer::{Context, Surface};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalSize};
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::keyboard::ModifiersState;
use winit::window::{Window, WindowAttributes, WindowId};

const BACKGROUND: u32 = 0x00ff_ffff;
const FOREGROUND: u32 = 0x0000_0000;
const QUIET_ZONE: usize = 4;

struct MacMirrorApp {
    session: PairingSession,
    status: String,
    pairing_in_progress: bool,
    paired_device_id: Option<String>,
    proxy: EventLoopProxy<AppEvent>,
    streaming: bool,
    keyboard: input::keyboard::KeyboardTranslator,
    modifiers: ModifiersState,
    pending_control: VecDeque<Vec<u8>>,
    clipboard_sequence: u64,
    reconnect: stream::reconnect::ReconnectPolicy,
    #[cfg(target_os = "macos")]
    clipboard: macos::clipboard::SystemClipboard,
    #[cfg(target_os = "macos")]
    video_layer: Option<macos::video_layer::VideoLayer>,
    window: Option<Arc<Window>>,
    context: Option<Context<Arc<Window>>>,
    surface: Option<Surface<Arc<Window>, Arc<Window>>>,
}

impl MacMirrorApp {
    fn new(session: PairingSession, proxy: EventLoopProxy<AppEvent>) -> Self {
        Self {
            session,
            status: "Scan to pair".to_owned(),
            pairing_in_progress: false,
            paired_device_id: None,
            proxy,
            streaming: false,
            keyboard: input::keyboard::KeyboardTranslator::default(),
            modifiers: ModifiersState::empty(),
            pending_control: VecDeque::new(),
            clipboard_sequence: 0,
            reconnect: stream::reconnect::ReconnectPolicy::default(),
            #[cfg(target_os = "macos")]
            clipboard: macos::clipboard::SystemClipboard::default(),
            #[cfg(target_os = "macos")]
            video_layer: None,
            window: None,
            context: None,
            surface: None,
        }
    }

    fn redraw(&mut self) {
        let Some(window) = self.window.as_ref() else {
            return;
        };
        let Some(surface) = self.surface.as_mut() else {
            return;
        };

        let size = window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }

        if surface
            .resize(
                std::num::NonZeroU32::new(size.width).unwrap(),
                std::num::NonZeroU32::new(size.height).unwrap(),
            )
            .is_err()
        {
            return;
        }

        let Ok(mut buffer) = surface.buffer_mut() else {
            return;
        };
        buffer.fill(BACKGROUND);
        if self.streaming {
            let _ = buffer.present();
            return;
        }

        let modules = self.session.size + QUIET_ZONE * 2;
        let scale = (size.width as usize / modules).min(size.height as usize / modules);
        if scale == 0 {
            let _ = buffer.present();
            return;
        }

        let code_width = modules * scale;
        let origin_x = (size.width as usize - code_width) / 2;
        let origin_y = (size.height as usize - code_width) / 2;
        let code_offset = QUIET_ZONE * scale;

        for y in 0..self.session.size {
            for x in 0..self.session.size {
                if !self.session.matrix[y * self.session.size + x] {
                    continue;
                }
                let x0 = origin_x + code_offset + x * scale;
                let y0 = origin_y + code_offset + y * scale;
                for dy in 0..scale {
                    let row = (y0 + dy) * size.width as usize;
                    for dx in 0..scale {
                        buffer[row + x0 + dx] = FOREGROUND;
                    }
                }
            }
        }
        let _ = buffer.present();
    }

    fn set_status(&mut self, status: String) {
        self.status = status;
        if let Some(window) = &self.window {
            window.set_title(&format!("MacMirror — {}", self.status));
            window.request_redraw();
        }
    }

    fn queue_control_packets(&mut self, packets: Vec<Vec<u8>>) {
        const MAX_PENDING_CONTROL_PACKETS: usize = 64;
        for packet in packets {
            if self.pending_control.len() == MAX_PENDING_CONTROL_PACKETS {
                self.pending_control.pop_front();
            }
            self.pending_control.push_back(packet);
        }
    }
}

impl ApplicationHandler<AppEvent> for MacMirrorApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }

        let attributes: WindowAttributes = Window::default_attributes()
            .with_title("MacMirror — Scan to pair")
            .with_inner_size(LogicalSize::new(560.0, 600.0))
            .with_min_inner_size(LogicalSize::new(320.0, 360.0));
        let window = Arc::new(event_loop.create_window(attributes).expect("create window"));
        let context = Context::new(window.clone()).expect("create softbuffer context");
        let surface = Surface::new(&context, window.clone()).expect("create softbuffer surface");

        self.window = Some(window);
        #[cfg(target_os = "macos")]
        {
            self.video_layer = Some(
                macos::video_layer::VideoLayer::attach(self.window.as_ref().unwrap())
                    .expect("attach native video layer"),
            );
        }
        self.context = Some(context);
        self.surface = Some(surface);
        self.redraw();
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(PhysicalSize { .. }) => {
                #[cfg(target_os = "macos")]
                if let Some(layer) = &self.video_layer {
                    layer.resize_to_view();
                }
                self.redraw();
            }
            WindowEvent::RedrawRequested => {
                self.redraw();
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                self.modifiers = modifiers.state();
            }
            WindowEvent::KeyboardInput { event, .. } if self.streaming => {
                #[cfg(target_os = "macos")]
                if event.state == ElementState::Pressed
                    && self.modifiers.super_key()
                    && event.physical_key == winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::KeyV)
                {
                    if let Some(text) = self.clipboard.read_text() {
                        let packet = input::clipboard::encode_set_clipboard(
                            &text,
                            self.clipboard_sequence,
                            true,
                        );
                        self.clipboard_sequence = self.clipboard_sequence.wrapping_add(1);
                        self.queue_control_packets(vec![packet]);
                    }
                    return;
                }
                let packets = self.keyboard.translate(
                    event.physical_key,
                    event.text.as_ref().map(|text| text.as_str()),
                    event.state == ElementState::Pressed,
                    self.modifiers,
                );
                self.queue_control_packets(packets);
            }
            _ => {}
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: AppEvent) {
        match event {
            AppEvent::PairingDetected(endpoint) => {
                if self.pairing_in_progress || self.paired_device_id.is_some() {
                    return;
                }
                self.pairing_in_progress = true;
                self.set_status(format!("Pairing {}:{}", endpoint.ip, endpoint.port));
                let password = self.session.password.clone();
                let proxy = self.proxy.clone();
                thread::spawn(move || {
                    let address = std::net::SocketAddr::new(endpoint.ip, endpoint.port);
                    let outcome = crate::adb::pairing::pair_device(address, &password);
                    let event = match outcome {
                        Ok(peer) => AppEvent::PairingCompleted {
                            endpoint,
                            device_id: String::from_utf8_lossy(&peer.data).into_owned(),
                        },
                        Err(error) => AppEvent::PairingFailed {
                            endpoint,
                            reason: error.to_string(),
                        },
                    };
                    let _ = proxy.send_event(event);
                });
            }
            AppEvent::ConnectDetected(endpoint) => {
                if self.streaming { return; }
                self.set_status(format!("Device available · {}", endpoint.ip));
            }
            AppEvent::PairingCompleted {
                endpoint,
                device_id,
            } => {
                self.pairing_in_progress = false;
                self.paired_device_id = Some(device_id);
                self.set_status(format!("Paired with {}", endpoint.ip));
            }
            AppEvent::PairingFailed { endpoint, reason } => {
                self.pairing_in_progress = false;
                self.set_status(format!("Pairing failed for {}: {reason}", endpoint.ip));
            }
            AppEvent::FirstVideoFrame { width, height } => {
                if width == 0 || height == 0 {
                    self.set_status("Invalid video dimensions".to_owned());
                    return;
                }
                self.streaming = true;
                self.reconnect.reset();
                if let Some(window) = &self.window {
                    let (size, scale) = fit_video_window(width, height, window);
                    let _ = window.request_inner_size(size);
                    self.set_status(format!("Mirroring · {width}×{height} · {scale:.2}×"));
                }
                #[cfg(target_os = "macos")]
                if let Some(layer) = &self.video_layer {
                    layer.set_visible(true);
                    layer.resize_to_view();
                }
                self.redraw();
            }
            AppEvent::StreamEnded => {
                self.streaming = false;
                let delay = self.reconnect.next_delay();
                #[cfg(target_os = "macos")]
                if let Some(layer) = &self.video_layer {
                    layer.set_visible(false);
                    layer.flush();
                }
                if let Some(window) = &self.window {
                    let _ = window.request_inner_size(LogicalSize::new(560.0, 600.0));
                }
                self.set_status(format!("Reconnecting · retry in {} ms", delay.as_millis()));
                self.redraw();
            }
            AppEvent::DeviceClipboardChanged(text) => {
                #[cfg(target_os = "macos")]
                if self.clipboard.read_text().as_deref() != Some(text.as_str()) {
                    let _ = self.clipboard.write_text(&text);
                }
            }
        }
    }
}

fn fit_video_window(width: u32, height: u32, window: &Window) -> (PhysicalSize<u32>, f32) {
    let bounds = window
        .current_monitor()
        .map(|monitor| monitor.size())
        .unwrap_or(PhysicalSize::new(1440, 900));
    let max_width = (bounds.width as f32 * 0.90).max(1.0);
    let max_height = (bounds.height as f32 * 0.90).max(1.0);
    let scale = (max_width / width as f32)
        .min(max_height / height as f32)
        .min(1.0);
    let size = PhysicalSize::new(
        ((width as f32 * scale).round() as u32).max(1),
        ((height as f32 * scale).round() as u32).max(1),
    );
    (size, scale)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let session = PairingSession::generate();
    let event_loop = EventLoop::<AppEvent>::with_user_event().build()?;
    discovery::spawn_mdns_watchers(session.service_name.clone(), event_loop.create_proxy());
    let mut app = MacMirrorApp::new(session, event_loop.create_proxy());
    event_loop.run_app(&mut app)?;
    Ok(())
}
