//! Raw PCM audio framing used by the optional scrcpy audio socket.
//!
//! The audio channel is optional and disabled by default. The wire payload is
//! signed 16-bit little-endian PCM; the native macOS sink consumes these bytes.

use std::io;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PcmFormat {
    pub sample_rate: u32,
    pub channels: u16,
}

impl Default for PcmFormat {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            channels: 2,
        }
    }
}

impl PcmFormat {
    pub fn validate(self, bytes: &[u8]) -> io::Result<()> {
        if self.sample_rate == 0 || !(1..=2).contains(&self.channels) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsupported PCM format",
            ));
        }
        if !bytes.len().is_multiple_of(usize::from(self.channels) * 2) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "incomplete PCM sample frame",
            ));
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
pub struct AudioQueueSink {
    queue: *mut std::ffi::c_void,
    format: PcmFormat,
}

#[cfg(target_os = "macos")]
unsafe impl Send for AudioQueueSink {}

#[cfg(target_os = "macos")]
#[repr(C)]
struct AudioStreamBasicDescription {
    sample_rate: f64,
    format_id: u32,
    format_flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels_per_frame: u32,
    bits_per_channel: u32,
    reserved: u32,
}

#[cfg(target_os = "macos")]
#[repr(C)]
struct AudioQueueBuffer {
    capacity: u32,
    data: *mut std::ffi::c_void,
    size: u32,
    user_data: *mut std::ffi::c_void,
    packet_capacity: u32,
    packet_descriptions: *mut std::ffi::c_void,
}

#[cfg(target_os = "macos")]
#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioQueueNewOutput(
        format: *const AudioStreamBasicDescription,
        callback: Option<unsafe extern "C" fn(*mut std::ffi::c_void, *mut std::ffi::c_void)>,
        user_data: *mut std::ffi::c_void,
        run_loop: *mut std::ffi::c_void,
        run_loop_mode: *const std::ffi::c_void,
        flags: u32,
        queue: *mut *mut std::ffi::c_void,
    ) -> i32;
    fn AudioQueueAllocateBuffer(
        queue: *mut std::ffi::c_void,
        bytes: u32,
        buffer: *mut *mut AudioQueueBuffer,
    ) -> i32;
    fn AudioQueueEnqueueBuffer(
        queue: *mut std::ffi::c_void,
        buffer: *mut AudioQueueBuffer,
        packets: u32,
        descriptions: *const std::ffi::c_void,
    ) -> i32;
    fn AudioQueueStart(queue: *mut std::ffi::c_void, time: *const std::ffi::c_void) -> i32;
    fn AudioQueueDispose(queue: *mut std::ffi::c_void, immediate: u8) -> i32;
}

#[cfg(target_os = "macos")]
impl AudioQueueSink {
    pub fn new(format: PcmFormat) -> std::io::Result<Self> {
        format.validate(&[])?;
        let description = AudioStreamBasicDescription {
            sample_rate: f64::from(format.sample_rate),
            format_id: u32::from_be_bytes(*b"lpcm"),
            format_flags: 12, // signed integer, packed, little-endian
            bytes_per_packet: u32::from(format.channels) * 2,
            frames_per_packet: 1,
            bytes_per_frame: u32::from(format.channels) * 2,
            channels_per_frame: u32::from(format.channels),
            bits_per_channel: 16,
            reserved: 0,
        };
        let mut queue = std::ptr::null_mut();
        let status = unsafe {
            AudioQueueNewOutput(
                &description,
                None,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
                0,
                &mut queue,
            )
        };
        if status != 0 {
            return Err(std::io::Error::other(format!(
                "AudioQueueNewOutput failed: {status}"
            )));
        }
        Ok(Self { queue, format })
    }

    pub fn enqueue(&mut self, pcm: &[u8]) -> std::io::Result<()> {
        self.format.validate(pcm)?;
        let size = u32::try_from(pcm.len()).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "PCM chunk is too large")
        })?;
        let mut buffer = std::ptr::null_mut();
        let status = unsafe { AudioQueueAllocateBuffer(self.queue, size, &mut buffer) };
        if status != 0 {
            return Err(std::io::Error::other(format!(
                "AudioQueueAllocateBuffer failed: {status}"
            )));
        }
        unsafe {
            std::ptr::copy_nonoverlapping(pcm.as_ptr(), (*buffer).data.cast(), pcm.len());
            (*buffer).size = size;
        }
        let status = unsafe { AudioQueueEnqueueBuffer(self.queue, buffer, 0, std::ptr::null()) };
        if status != 0 {
            return Err(std::io::Error::other(format!(
                "AudioQueueEnqueueBuffer failed: {status}"
            )));
        }
        let status = unsafe { AudioQueueStart(self.queue, std::ptr::null()) };
        if status != 0 {
            return Err(std::io::Error::other(format!(
                "AudioQueueStart failed: {status}"
            )));
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
impl Drop for AudioQueueSink {
    fn drop(&mut self) {
        unsafe {
            let _ = AudioQueueDispose(self.queue, 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PcmFormat;

    #[test]
    fn validates_interleaved_pcm_frame_boundaries() {
        let format = PcmFormat::default();
        assert!(format.validate(&[0; 8]).is_ok());
        assert!(format.validate(&[0; 3]).is_err());
        assert!(PcmFormat {
            channels: 3,
            ..format
        }
        .validate(&[])
        .is_err());
    }
}
