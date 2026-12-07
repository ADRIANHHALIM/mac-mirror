use objc2::Message;
use std::ffi::c_void;
use std::io;
use std::ptr::{null_mut, NonNull};

use objc2_av_foundation::AVQueuedSampleBufferRendering;
use objc2_core_foundation::{kCFBooleanTrue, CFBoolean, CFMutableDictionary, CFRetained};
use objc2_core_media::{
    kCMBlockBufferAssureMemoryNowFlag, kCMSampleAttachmentKey_DisplayImmediately, kCMTimeInvalid,
    CMBlockBuffer, CMBlockBufferCustomBlockSource, CMFormatDescription, CMSampleBuffer,
    CMSampleTimingInfo, CMTime, CMVideoFormatDescriptionCreateFromH264ParameterSets,
    CMVideoFormatDescriptionCreateFromHEVCParameterSets,
};

use super::video_layer::VideoLayer;
use crate::stream::demux::{ParameterSets, VideoCodec};

/// Owns the decoder format description and queues compressed access units
/// directly to Apple's hardware-backed sample-buffer display layer.
pub struct SampleBufferPipeline {
    renderer: objc2::rc::Retained<objc2_av_foundation::AVSampleBufferVideoRenderer>,
    codec: VideoCodec,
    format: Option<CFRetained<CMFormatDescription>>,
}

impl SampleBufferPipeline {
    pub fn new(layer: &VideoLayer, codec: VideoCodec) -> Self {
        Self {
            renderer: layer.renderer().retain(),
            codec,
            format: None,
        }
    }

    pub fn set_parameter_sets(&mut self, sets: &ParameterSets) -> io::Result<()> {
        let mut pointers: Vec<NonNull<u8>> = Vec::new();
        let mut sizes: Vec<usize> = Vec::new();
        match self.codec {
            VideoCodec::H264 => {
                require_set(&sets.sps, "H.264 SPS")?;
                require_set(&sets.pps, "H.264 PPS")?;
                pointers.extend([
                    NonNull::new(sets.sps.as_ptr() as *mut u8).unwrap(),
                    NonNull::new(sets.pps.as_ptr() as *mut u8).unwrap(),
                ]);
                sizes.extend([sets.sps.len(), sets.pps.len()]);
            }
            VideoCodec::H265 => {
                require_set(&sets.vps, "HEVC VPS")?;
                require_set(&sets.sps, "HEVC SPS")?;
                require_set(&sets.pps, "HEVC PPS")?;
                pointers.extend([
                    NonNull::new(sets.vps.as_ptr() as *mut u8).unwrap(),
                    NonNull::new(sets.sps.as_ptr() as *mut u8).unwrap(),
                    NonNull::new(sets.pps.as_ptr() as *mut u8).unwrap(),
                ]);
                sizes.extend([sets.vps.len(), sets.sps.len(), sets.pps.len()]);
            }
        }

        let mut description: *const CMFormatDescription = std::ptr::null();
        let pointer = NonNull::new(pointers.as_mut_ptr()).expect("parameter sets are present");
        let size = NonNull::new(sizes.as_mut_ptr()).expect("parameter sets are present");
        // SAFETY: parameter pointers remain alive for the call and output is writable.
        let status = unsafe {
            match self.codec {
                VideoCodec::H264 => CMVideoFormatDescriptionCreateFromH264ParameterSets(
                    None,
                    pointers.len(),
                    pointer,
                    size,
                    4,
                    NonNull::new(&mut description).unwrap(),
                ),
                VideoCodec::H265 => CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                    None,
                    pointers.len(),
                    pointer,
                    size,
                    4,
                    None,
                    NonNull::new(&mut description).unwrap(),
                ),
            }
        };
        if status != 0 {
            return Err(os_status("create video format description", status));
        }
        let description = NonNull::new(description.cast_mut())
            .ok_or_else(|| io::Error::other("CoreMedia returned a null format description"))?;
        // SAFETY: successful CoreMedia Create returns an owned +1 reference.
        self.format = Some(unsafe { CFRetained::from_raw(description) });
        Ok(())
    }

    pub fn enqueue(&self, access_unit: &[u8], pts_us: u64) -> io::Result<()> {
        let format = self.format.as_deref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotConnected,
                "video format is not configured",
            )
        })?;
        if access_unit.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "empty video access unit",
            ));
        }

        let payload = Box::new(access_unit.to_vec());
        let memory = payload.as_ptr() as *mut c_void;
        let refcon = Box::into_raw(payload).cast::<c_void>();
        let custom_source = CMBlockBufferCustomBlockSource {
            version: 0,
            AllocateBlock: None,
            FreeBlock: Some(free_payload),
            refCon: refcon,
        };
        let mut raw_block = null_mut();
        // SAFETY: the Vec allocation is transferred to the block buffer callback.
        let status = unsafe {
            CMBlockBuffer::create_with_memory_block(
                None,
                memory,
                access_unit.len(),
                None,
                &custom_source,
                0,
                access_unit.len(),
                kCMBlockBufferAssureMemoryNowFlag,
                NonNull::new(&mut raw_block).unwrap(),
            )
        };
        if status != 0 {
            // On failure CoreMedia did not adopt the custom memory block.
            unsafe { drop(Box::from_raw(refcon.cast::<Vec<u8>>())) };
            return Err(os_status("create CoreMedia block buffer", status));
        }
        let raw_block = NonNull::new(raw_block)
            .ok_or_else(|| io::Error::other("CoreMedia returned a null block buffer"))?;
        // SAFETY: successful Create returns an owned +1 reference.
        let block = unsafe { CFRetained::<CMBlockBuffer>::from_raw(raw_block) };

        let invalid_time = unsafe { kCMTimeInvalid };
        let timing = CMSampleTimingInfo {
            duration: invalid_time,
            // scrcpy timestamps are MediaCodec presentation time in microseconds.
            presentationTimeStamp: unsafe { CMTime::new(pts_us as i64, 1_000_000) },
            decodeTimeStamp: invalid_time,
        };
        let sample_size = access_unit.len();
        let mut raw_sample = null_mut();
        // SAFETY: all inputs live across the call and output pointer is writable.
        let status = unsafe {
            CMSampleBuffer::create_ready(
                None,
                Some(&block),
                Some(format),
                1,
                1,
                &timing,
                1,
                &sample_size,
                NonNull::new(&mut raw_sample).unwrap(),
            )
        };
        if status != 0 {
            return Err(os_status("create CoreMedia sample buffer", status));
        }
        let raw_sample = NonNull::new(raw_sample)
            .ok_or_else(|| io::Error::other("CoreMedia returned a null sample buffer"))?;
        // SAFETY: successful CreateReady returns an owned +1 reference.
        let sample = unsafe { CFRetained::<CMSampleBuffer>::from_raw(raw_sample) };
        set_display_immediately(&sample)?;
        // The layer retains the sample buffer when it is enqueued.
        unsafe { self.renderer.enqueueSampleBuffer(&sample) };
        Ok(())
    }

    pub fn flush(&self) {
        unsafe { self.renderer.flush() };
    }
}

unsafe extern "C-unwind" fn free_payload(
    refcon: *mut c_void,
    _memory: NonNull<c_void>,
    _size: usize,
) {
    // SAFETY: refcon was created from Box<Vec<u8>> and is invoked exactly once by CoreMedia.
    unsafe { drop(Box::from_raw(refcon.cast::<Vec<u8>>())) };
}

fn set_display_immediately(sample: &CMSampleBuffer) -> io::Result<()> {
    let attachments = unsafe { sample.sample_attachments_array(true) }
        .ok_or_else(|| io::Error::other("CoreMedia did not create sample attachments"))?;
    // SAFETY: a ready sample buffer has exactly one sample and create=true returns its dictionary.
    let dictionary = unsafe { attachments.value_at_index(0) };
    let dictionary = NonNull::new(dictionary.cast_mut().cast::<CFMutableDictionary>())
        .ok_or_else(|| io::Error::other("CoreMedia returned a null sample attachment"))?;
    let key = unsafe { kCMSampleAttachmentKey_DisplayImmediately } as *const _ as *const c_void;
    let value = unsafe { kCFBooleanTrue }
        .ok_or_else(|| io::Error::other("CFBoolean true unavailable"))?
        as *const CFBoolean as *const c_void;
    // SAFETY: CoreMedia provides a mutable dictionary for the one-sample attachment array.
    unsafe { CFMutableDictionary::set_value(Some(dictionary.as_ref()), key, value) };
    Ok(())
}

fn require_set(bytes: &[u8], name: &str) -> io::Result<()> {
    if bytes.is_empty() {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("missing {name}"),
        ))
    } else {
        Ok(())
    }
}

fn os_status(operation: &str, status: i32) -> io::Error {
    io::Error::other(format!("CoreMedia failed to {operation} ({status})"))
}
