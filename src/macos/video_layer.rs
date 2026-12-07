use std::io;

use objc2::rc::Retained;
use objc2_app_kit::NSView;
use objc2_av_foundation::{
    AVLayerVideoGravityResizeAspect, AVQueuedSampleBufferRendering,
    AVSampleBufferDisplayLayer, AVSampleBufferVideoRenderer,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

pub type VideoSampleBuffer = objc2_core_media::CMSampleBuffer;

/// A Retina-aware AVSampleBufferDisplayLayer mounted over winit's AppKit view.
pub struct VideoLayer {
    view: Retained<NSView>,
    display_layer: Retained<AVSampleBufferDisplayLayer>,
    renderer: Retained<AVSampleBufferVideoRenderer>,
}

impl VideoLayer {
    pub fn attach(window: &Window) -> io::Result<Self> {
        let handle = window
            .window_handle()
            .map_err(|error| io::Error::other(error.to_string()))?;
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "winit window is not backed by AppKit",
            ));
        };

        // SAFETY: winit guarantees this borrowed handle points to its live NSView.
        let view = unsafe { Retained::retain(appkit.ns_view.as_ptr().cast::<NSView>()) }
            .ok_or_else(|| io::Error::other("winit returned a null NSView"))?;
        view.setWantsLayer(true);
        let root_layer = view
            .layer()
            .ok_or_else(|| io::Error::other("AppKit failed to create the backing layer"))?;
        // SAFETY: AVSampleBufferDisplayLayer has a standard Objective-C initializer.
        let display_layer = unsafe { AVSampleBufferDisplayLayer::new() };
        display_layer.setFrame(view.bounds());
        // SAFETY: this is the documented AVFoundation video gravity constant.
        unsafe {
            display_layer
                .setVideoGravity(AVLayerVideoGravityResizeAspect.ok_or_else(|| {
                    io::Error::other("AVFoundation gravity constant unavailable")
                })?);
        }
        root_layer.addSublayer(&display_layer);
        // SAFETY: the display layer is initialized and retained for this renderer's lifetime.
        let renderer = unsafe { display_layer.sampleBufferRenderer() };

        Ok(Self {
            view,
            display_layer,
            renderer,
        })
    }

    pub fn display_layer(&self) -> &AVSampleBufferDisplayLayer {
        &self.display_layer
    }

    pub fn renderer(&self) -> &AVSampleBufferVideoRenderer {
        &self.renderer
    }

    pub fn resize_to_view(&self) {
        self.display_layer.setFrame(self.view.bounds());
    }

    pub fn remove(&self) {
        self.display_layer.removeFromSuperlayer();
    }

    pub fn set_visible(&self, visible: bool) {
        self.display_layer.setHidden(!visible);
    }

    pub fn flush(&self) {
        unsafe { self.renderer.flush() };
    }

    pub fn is_attached(&self) -> bool {
        self.display_layer.superlayer().is_some() && self.view.layer().is_some()
    }
}
