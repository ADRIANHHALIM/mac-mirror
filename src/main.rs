pub mod adb;
pub mod audio;
pub mod discovery;
pub mod input;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod qr;
pub mod stream;

use std::collections::VecDeque;
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::Arc;
use std::thread;

use discovery::AppEvent;
use qr::PairingSession;
use softbuffer::{Context, Surface};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalSize};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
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
    connect_endpoint: Option<discovery::DeviceEndpoint>,
    paired_ip: Option<std::net::IpAddr>,
    pairing_error: Option<(std::net::IpAddr, String)>,
    pairing_service_mismatch: Option<(std::net::IpAddr, String)>,
    pairing_watchdog_ip: Option<std::net::IpAddr>,
    connection_in_progress: bool,
    video_dimensions: Option<(u32, u32)>,
    proxy: EventLoopProxy<AppEvent>,
    streaming: bool,
    keyboard: input::keyboard::KeyboardTranslator,
    modifiers: ModifiersState,
    pending_control: VecDeque<Vec<u8>>,
    control_sender: Option<SyncSender<Vec<u8>>>,
    pointer: input::pointer::PointerController,
    clipboard_sequence: u64,
    reconnect: stream::reconnect::ReconnectPolicy,
    #[cfg(target_os = "macos")]
    clipboard: macos::clipboard::SystemClipboard,
    #[cfg(target_os = "macos")]
    video_layer: Option<macos::video_layer::VideoLayer>,
    #[cfg(target_os = "macos")]
    video_pipeline: Option<macos::sample_buffer::SampleBufferPipeline>,
    window: Option<Arc<Window>>,
    context: Option<Context<Arc<Window>>>,
    surface: Option<Surface<Arc<Window>, Arc<Window>>>,
}

impl MacMirrorApp {
    fn new(
        session: PairingSession,
        proxy: EventLoopProxy<AppEvent>,
        paired_device_id: Option<String>,
    ) -> Self {
        let status = if paired_device_id.is_some() {
            "Waiting for paired device"
        } else {
            "Scan with Wireless Debugging"
        };
        Self {
            session,
            status: status.to_owned(),
            pairing_in_progress: false,
            paired_device_id,
            connect_endpoint: None,
            paired_ip: None,
            pairing_error: None,
            pairing_service_mismatch: None,
            pairing_watchdog_ip: None,
            connection_in_progress: false,
            video_dimensions: None,
            proxy,
            streaming: false,
            keyboard: input::keyboard::KeyboardTranslator::default(),
            modifiers: ModifiersState::empty(),
            pending_control: VecDeque::new(),
            control_sender: None,
            pointer: input::pointer::PointerController::default(),
            clipboard_sequence: 0,
            reconnect: stream::reconnect::ReconnectPolicy::default(),
            #[cfg(target_os = "macos")]
            clipboard: macos::clipboard::SystemClipboard::default(),
            #[cfg(target_os = "macos")]
            video_layer: None,
            #[cfg(target_os = "macos")]
            video_pipeline: None,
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
            if let Some(sender) = &self.control_sender {
                match sender.try_send(packet) {
                    Ok(()) | Err(TrySendError::Full(_)) => continue,
                    Err(TrySendError::Disconnected(_)) => {
                        self.control_sender = None;
                        continue;
                    }
                }
            }
            if self.pending_control.len() == MAX_PENDING_CONTROL_PACKETS {
                self.pending_control.pop_front();
            }
            self.pending_control.push_back(packet);
        }
    }

    fn begin_connection(&mut self, endpoint: discovery::DeviceEndpoint) {
        if self.connection_in_progress {
            return;
        }
        self.connection_in_progress = true;
        self.set_status(format!("Connecting · {}", endpoint.ip));
        let proxy = self.proxy.clone();
        let (sender, receiver) = mpsc::sync_channel(64);
        self.control_sender = Some(sender.clone());
        while let Some(packet) = self.pending_control.pop_front() {
            if sender.try_send(packet).is_err() {
                break;
            }
        }
        thread::spawn(move || run_mirror_session(endpoint, proxy, receiver));
    }

    fn update_pointer_dimensions(&mut self) {
        let (Some(window), Some((width, height))) = (&self.window, self.video_dimensions) else {
            return;
        };
        let size = window.inner_size();
        self.pointer
            .set_dimensions(size.width, size.height, width, height);
    }
}

impl ApplicationHandler<AppEvent> for MacMirrorApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }

        let attributes: WindowAttributes = Window::default_attributes()
            .with_title(format!("MacMirror — {}", self.status))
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
                    && event.physical_key
                        == winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::KeyV)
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
            WindowEvent::CursorMoved { position, .. } if self.streaming => {
                self.update_pointer_dimensions();
                if let Some(packet) = self.pointer.cursor_moved(position.x, position.y) {
                    self.queue_control_packets(vec![packet.to_vec()]);
                }
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } if self.streaming => {
                if let Some(packet) = self.pointer.primary_button(state == ElementState::Pressed) {
                    self.queue_control_packets(vec![packet.to_vec()]);
                }
            }
            WindowEvent::MouseWheel { delta, .. } if self.streaming => {
                self.update_pointer_dimensions();
                let (horizontal, vertical) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (x, y),
                    MouseScrollDelta::PixelDelta(position) => {
                        (position.x as f32 / 40.0, position.y as f32 / 40.0)
                    }
                };
                if let Some(packet) = self.pointer.scroll(horizontal, vertical) {
                    self.queue_control_packets(vec![packet.to_vec()]);
                }
            }
            _ => {}
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: AppEvent) {
        match event {
            AppEvent::PairingDetected(endpoint) => {
                if self.pairing_in_progress
                    || (self.paired_device_id.is_some() && self.paired_ip == Some(endpoint.ip))
                {
                    return;
                }
                self.pairing_error = None;
                self.pairing_service_mismatch = None;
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
                self.connect_endpoint = Some(endpoint.clone());
                if self.streaming || self.connection_in_progress {
                    return;
                }
                if self.pairing_watchdog_ip != Some(endpoint.ip) {
                    self.pairing_watchdog_ip = Some(endpoint.ip);
                    let proxy = self.proxy.clone();
                    let ip = endpoint.ip;
                    thread::spawn(move || {
                        thread::sleep(std::time::Duration::from_secs(20));
                        let _ = proxy.send_event(AppEvent::PairingDiscoveryTimeout(ip));
                    });
                }
                let saved_device_matches = self.paired_device_id.as_deref().is_some_and(|guid| {
                    discovery::connect_service_matches(&endpoint.fullname, guid)
                });
                if saved_device_matches
                    || (self.paired_device_id.is_some() && self.paired_ip == Some(endpoint.ip))
                {
                    self.paired_ip = Some(endpoint.ip);
                    self.begin_connection(endpoint);
                } else {
                    if let Some((failed_ip, reason)) = &self.pairing_error {
                        if *failed_ip == endpoint.ip {
                            self.set_status(format!(
                                "Pairing failed · {reason} · scan QR to retry"
                            ));
                            return;
                        }
                    }
                    if let Some((mismatch_ip, _)) = &self.pairing_service_mismatch {
                        if *mismatch_ip == endpoint.ip {
                            self.set_status(
                                "Pairing QR mismatch · scan the QR currently shown".to_owned(),
                            );
                            return;
                        }
                    }
                    self.set_status(format!(
                        "Device found · {} · awaiting Wireless Debugging QR",
                        endpoint.ip
                    ));
                }
            }
            AppEvent::PairingServiceMismatch(endpoint) => {
                self.pairing_service_mismatch = Some((endpoint.ip, endpoint.fullname.clone()));
                if !self.pairing_in_progress
                    && self
                        .connect_endpoint
                        .as_ref()
                        .is_some_and(|connect| connect.ip == endpoint.ip)
                {
                    self.set_status("Pairing QR mismatch · scan the QR currently shown".to_owned());
                }
            }
            AppEvent::PairingDiscoveryTimeout(ip) => {
                if !self.pairing_in_progress
                    && self.paired_device_id.is_none()
                    && self.pairing_error.is_none()
                    && self
                        .connect_endpoint
                        .as_ref()
                        .is_some_and(|endpoint| endpoint.ip == ip)
                    && !self
                        .pairing_service_mismatch
                        .as_ref()
                        .is_some_and(|(mismatch_ip, _)| *mismatch_ip == ip)
                {
                    self.set_status(
                        "No QR pairing request · use Wireless Debugging's scanner".to_owned(),
                    );
                }
            }
            AppEvent::PairingCompleted {
                endpoint,
                device_id,
            } => {
                self.pairing_in_progress = false;
                self.pairing_error = None;
                let _ = crate::adb::keys::LocalIdentity::save_paired_device_guid(&device_id);
                self.paired_device_id = Some(device_id);
                self.paired_ip = Some(endpoint.ip);
                if let Some(connect) = self
                    .connect_endpoint
                    .clone()
                    .filter(|item| item.ip == endpoint.ip)
                {
                    self.begin_connection(connect);
                } else {
                    self.set_status(format!(
                        "Paired with {} · waiting for Wi-Fi service",
                        endpoint.ip
                    ));
                }
            }
            AppEvent::PairingFailed { endpoint, reason } => {
                self.pairing_in_progress = false;
                self.pairing_error = Some((endpoint.ip, reason.clone()));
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
                #[cfg(target_os = "macos")]
                if let Some(layer) = &self.video_layer {
                    layer.set_visible(false);
                    layer.flush();
                }
                if let Some(window) = &self.window {
                    let _ = window.request_inner_size(LogicalSize::new(560.0, 600.0));
                }
                self.set_status("Connection lost · preparing to reconnect".to_owned());
                self.redraw();
            }
            AppEvent::DeviceClipboardChanged(text) => {
                #[cfg(target_os = "macos")]
                if self.clipboard.read_text().as_deref() != Some(text.as_str()) {
                    let _ = self.clipboard.write_text(&text);
                }
            }
            AppEvent::ConnectFailed(reason) => {
                self.connection_in_progress = false;
                if let Some(endpoint) = self
                    .connect_endpoint
                    .clone()
                    .filter(|item| Some(item.ip) == self.paired_ip)
                {
                    let delay = self.reconnect.next_delay();
                    self.set_status(format!(
                        "Connection failed · retry in {} ms · {reason}",
                        delay.as_millis()
                    ));
                    let proxy = self.proxy.clone();
                    thread::spawn(move || {
                        thread::sleep(delay);
                        let _ = proxy.send_event(AppEvent::ReconnectRequested(endpoint));
                    });
                } else {
                    self.set_status(format!("Connection failed · {reason}"));
                }
            }
            AppEvent::ReconnectRequested(endpoint) => {
                if !self.connection_in_progress && !self.streaming {
                    self.begin_connection(endpoint);
                }
            }
            AppEvent::VideoSessionDetected {
                width,
                height,
                codec,
            } => {
                self.video_dimensions = Some((width, height));
                self.update_pointer_dimensions();
                #[cfg(target_os = "macos")]
                if let Some(layer) = &self.video_layer {
                    self.video_pipeline = Some(macos::sample_buffer::SampleBufferPipeline::new(
                        layer, codec,
                    ));
                }
            }
            AppEvent::VideoConfig(sets) =>
            {
                #[cfg(target_os = "macos")]
                if let Some(pipeline) = &mut self.video_pipeline {
                    if let Err(error) = pipeline.set_parameter_sets(&sets) {
                        self.set_status(format!("Video decoder setup failed · {error}"));
                    }
                }
            }
            AppEvent::VideoFrame { pts_us, data } =>
            {
                #[cfg(target_os = "macos")]
                if let Some(pipeline) = &self.video_pipeline {
                    match pipeline.enqueue(&data, pts_us) {
                        Ok(()) => {
                            if !self.streaming {
                                self.streaming = true;
                                if let (Some(window), Some((width, height))) =
                                    (&self.window, self.video_dimensions)
                                {
                                    let (size, scale) = fit_video_window(width, height, window);
                                    let _ = window.request_inner_size(size);
                                    self.set_status(format!(
                                        "Mirroring · {width}×{height} · {scale:.2}×"
                                    ));
                                }
                                if let Some(layer) = &self.video_layer {
                                    layer.set_visible(true);
                                    layer.resize_to_view();
                                }
                                self.redraw();
                            }
                        }
                        Err(error) => self.set_status(format!("Video frame failed · {error}")),
                    }
                }
            }
        }
    }
}

fn run_mirror_session(
    endpoint: discovery::DeviceEndpoint,
    proxy: EventLoopProxy<AppEvent>,
    controls: mpsc::Receiver<Vec<u8>>,
) {
    let result = (|| -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let identity = adb::keys::LocalIdentity::load_or_create()?;
        let address = std::net::SocketAddr::new(endpoint.ip, endpoint.port);
        let mut connection = adb::protocol::AdbConnection::<
            rustls::StreamOwned<rustls::ClientConnection, std::net::TcpStream>,
        >::connect_wireless(address, &identity)?;
        let mut session = stream::session::MirrorSession::start(
            &mut connection,
            stream::session::SessionConfig::default(),
        )?;
        let reader = stream::session::AdbVideoReader::new(&mut session);
        let mut video = stream::demux::ScrcpyVideoReader::new(reader)?;
        let codec = video.codec;
        let mut sets = stream::demux::ParameterSets::default();
        let mut access_unit = Vec::new();
        loop {
            match video.next_event_owned()? {
                stream::demux::OwnedVideoEvent::Session(size) => {
                    let _ = proxy.send_event(AppEvent::VideoSessionDetected {
                        width: size.width,
                        height: size.height,
                        codec,
                    });
                }
                stream::demux::OwnedVideoEvent::Packet { meta, data } => {
                    stream::demux::annex_b_to_avcc(codec, &data, &mut access_unit, &mut sets)?;
                    if meta.is_config {
                        let _ = proxy.send_event(AppEvent::VideoConfig(sets.clone()));
                    } else if let Some(pts_us) = meta.pts_us {
                        let _ = proxy.send_event(AppEvent::VideoFrame {
                            pts_us,
                            data: access_unit.clone(),
                        });
                    }
                }
            }
            while let Ok(packet) = controls.try_recv() {
                video.reader_mut().send_control(&packet)?;
            }
        }
    })();
    let _ = proxy.send_event(AppEvent::StreamEnded);
    if let Err(error) = result {
        let _ = proxy.send_event(AppEvent::ConnectFailed(error.to_string()));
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
    let paired_device_id = crate::adb::keys::LocalIdentity::load_paired_device_guid()
        .ok()
        .flatten();
    let mut app = MacMirrorApp::new(session, event_loop.create_proxy(), paired_device_id);
    event_loop.run_app(&mut app)?;
    Ok(())
}
