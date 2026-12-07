pub mod discovery;
pub mod qr;

use std::sync::Arc;

use discovery::AppEvent;
use qr::PairingSession;
use softbuffer::{Context, Surface};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalSize};
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

const BACKGROUND: u32 = 0x00ff_ffff;
const FOREGROUND: u32 = 0x0000_0000;
const QUIET_ZONE: usize = 4;

struct MacMirrorApp {
    session: PairingSession,
    status: String,
    window: Option<Arc<Window>>,
    context: Option<Context<Arc<Window>>>,
    surface: Option<Surface<Arc<Window>, Arc<Window>>>,
}

impl MacMirrorApp {
    fn new(session: PairingSession) -> Self {
        Self {
            session,
            status: "Scan to pair".to_owned(),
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
            WindowEvent::Resized(PhysicalSize { .. }) | WindowEvent::RedrawRequested => {
                self.redraw();
            }
            _ => {}
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: AppEvent) {
        match event {
            AppEvent::PairingDetected(endpoint) => self.set_status(format!(
                "Pairing {}:{}",
                endpoint.ip, endpoint.port
            )),
            AppEvent::ConnectDetected(endpoint) => self.set_status(format!(
                "Connecting {}:{}",
                endpoint.ip, endpoint.port
            )),
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let session = PairingSession::generate();
    let event_loop = EventLoop::<AppEvent>::with_user_event().build()?;
    discovery::spawn_mdns_watchers(session.service_name.clone(), event_loop.create_proxy());
    let mut app = MacMirrorApp::new(session);
    event_loop.run_app(&mut app)?;
    Ok(())
}
