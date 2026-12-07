//! Incremental parser for scrcpy v5.0.1 video packets and Annex-B H.26x NALs.

use std::io::{self, Read};

const SCRCPY_CODEC_H264: u32 = u32::from_be_bytes(*b"h264");
const SCRCPY_CODEC_H265: u32 = u32::from_be_bytes(*b"h265");
const HEADER_SIZE: usize = 12;
const MAX_PACKET_SIZE: usize = 16 * 1024 * 1024;
const CONFIG_FLAG: u64 = 1 << 62;
const KEY_FRAME_FLAG: u64 = 1 << 61;
const PTS_MASK: u64 = KEY_FRAME_FLAG - 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VideoCodec {
    H264,
    H265,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VideoSize {
    pub width: u32,
    pub height: u32,
    pub client_resized: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VideoPacketMeta {
    pub pts_us: Option<u64>,
    pub is_config: bool,
    pub is_key_frame: bool,
}

pub enum VideoEvent<'a> {
    Session(VideoSize),
    Packet {
        meta: VideoPacketMeta,
        data: &'a [u8],
    },
}

pub enum OwnedVideoEvent {
    Session(VideoSize),
    Packet {
        meta: VideoPacketMeta,
        data: Vec<u8>,
    },
}

/// Reads the scrcpy codec word once, then reuses one payload allocation for
/// successive video packets. The returned packet borrows this reader's buffer.
pub struct ScrcpyVideoReader<R> {
    reader: R,
    pub codec: VideoCodec,
    packet: Vec<u8>,
}

impl<R: Read> ScrcpyVideoReader<R> {
    pub fn new(mut reader: R) -> io::Result<Self> {
        let mut bytes = [0; 4];
        reader.read_exact(&mut bytes)?;
        let codec = match u32::from_be_bytes(bytes) {
            SCRCPY_CODEC_H264 => VideoCodec::H264,
            SCRCPY_CODEC_H265 => VideoCodec::H265,
            0 => return Err(invalid("scrcpy video stream is disabled")),
            1 => return Err(invalid("scrcpy server reported video setup failure")),
            _ => return Err(invalid("unsupported scrcpy video codec")),
        };
        Ok(Self {
            reader,
            codec,
            packet: Vec::new(),
        })
    }

    pub fn next_event(&mut self) -> io::Result<VideoEvent<'_>> {
        let mut header = [0; HEADER_SIZE];
        self.reader.read_exact(&mut header)?;
        if header[0] & 0x80 != 0 {
            let width = u32::from_be_bytes(header[4..8].try_into().unwrap());
            let height = u32::from_be_bytes(header[8..12].try_into().unwrap());
            if width == 0 || height == 0 {
                return Err(invalid("invalid scrcpy video dimensions"));
            }
            return Ok(VideoEvent::Session(VideoSize {
                width,
                height,
                client_resized: header[3] & 1 != 0,
            }));
        }

        let pts_flags = u64::from_be_bytes(header[..8].try_into().unwrap());
        let len = u32::from_be_bytes(header[8..12].try_into().unwrap()) as usize;
        if len == 0 || len > MAX_PACKET_SIZE {
            return Err(invalid("invalid scrcpy video packet length"));
        }
        self.packet.resize(len, 0);
        self.reader.read_exact(&mut self.packet)?;
        let is_config = pts_flags & CONFIG_FLAG != 0;
        Ok(VideoEvent::Packet {
            meta: VideoPacketMeta {
                pts_us: (!is_config).then_some(pts_flags & PTS_MASK),
                is_config,
                is_key_frame: pts_flags & KEY_FRAME_FLAG != 0,
            },
            data: &self.packet,
        })
    }

    pub fn next_event_owned(&mut self) -> io::Result<OwnedVideoEvent> {
        match self.next_event()? {
            VideoEvent::Session(size) => Ok(OwnedVideoEvent::Session(size)),
            VideoEvent::Packet { meta, data } => Ok(OwnedVideoEvent::Packet {
                meta,
                data: data.to_vec(),
            }),
        }
    }

    pub fn reader_mut(&mut self) -> &mut R {
        &mut self.reader
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ParameterSets {
    pub vps: Vec<u8>,
    pub sps: Vec<u8>,
    pub pps: Vec<u8>,
}

/// Converts Annex-B NALs into CoreMedia's four-byte big-endian length format,
/// reusing `output` capacity. Parameter sets are copied only when encountered.
pub fn annex_b_to_avcc(
    codec: VideoCodec,
    input: &[u8],
    output: &mut Vec<u8>,
    parameter_sets: &mut ParameterSets,
) -> io::Result<()> {
    output.clear();
    let mut current = find_start_code(input, 0);
    if current.is_none() {
        return Err(invalid("Annex-B access unit has no start code"));
    }
    while let Some((start, code_len)) = current {
        let nal_start = start + code_len;
        let next = find_start_code(input, nal_start);
        let nal_end = next.map_or(input.len(), |(offset, _)| offset);
        let mut end = nal_end;
        while end > nal_start && input[end - 1] == 0 {
            end -= 1;
        }
        if end == nal_start {
            continue;
        }
        let nal = &input[nal_start..end];
        let nal_len: u32 = nal
            .len()
            .try_into()
            .map_err(|_| invalid("NAL unit exceeds 32-bit length"))?;
        output.extend_from_slice(&nal_len.to_be_bytes());
        output.extend_from_slice(nal);
        let kind = match codec {
            VideoCodec::H264 => nal[0] & 0x1f,
            VideoCodec::H265 if nal.len() >= 2 => (nal[0] >> 1) & 0x3f,
            VideoCodec::H265 => return Err(invalid("truncated HEVC NAL header")),
        };
        match (codec, kind) {
            (VideoCodec::H264, 7) => parameter_sets.sps = nal.to_vec(),
            (VideoCodec::H264, 8) => parameter_sets.pps = nal.to_vec(),
            (VideoCodec::H265, 32) => parameter_sets.vps = nal.to_vec(),
            (VideoCodec::H265, 33) => parameter_sets.sps = nal.to_vec(),
            (VideoCodec::H265, 34) => parameter_sets.pps = nal.to_vec(),
            _ => {}
        }
        current = next;
    }
    if output.is_empty() {
        return Err(invalid("Annex-B access unit contains no NAL units"));
    }
    Ok(())
}

fn find_start_code(data: &[u8], mut index: usize) -> Option<(usize, usize)> {
    while index + 3 <= data.len() {
        if data[index..].starts_with(&[0, 0, 0, 1]) {
            return Some((index, 4));
        } else if data[index..].starts_with(&[0, 0, 1]) {
            return Some((index, 3));
        }
        index += 1;
    }
    None
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::{
        annex_b_to_avcc, ParameterSets, ScrcpyVideoReader, VideoCodec, VideoEvent, CONFIG_FLAG,
        KEY_FRAME_FLAG,
    };
    use std::io::Cursor;

    #[test]
    fn parses_session_and_h264_frame_metadata() {
        let mut bytes = b"h264".to_vec();
        let mut session = [0u8; 12];
        session[0] = 0x80;
        session[3] = 1;
        session[4..8].copy_from_slice(&1080u32.to_be_bytes());
        session[8..12].copy_from_slice(&2400u32.to_be_bytes());
        bytes.extend_from_slice(&session);
        let data = [0, 0, 0, 1, 0x65, 0xaa];
        let mut header = [0u8; 12];
        header[..8].copy_from_slice(&(1234u64 | KEY_FRAME_FLAG).to_be_bytes());
        header[8..].copy_from_slice(&(data.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&header);
        bytes.extend_from_slice(&data);
        let mut reader = ScrcpyVideoReader::new(Cursor::new(bytes)).unwrap();
        assert_eq!(reader.codec, VideoCodec::H264);
        match reader.next_event().unwrap() {
            VideoEvent::Session(size) => assert_eq!(
                (size.width, size.height, size.client_resized),
                (1080, 2400, true)
            ),
            VideoEvent::Packet { .. } => panic!("expected session event"),
        }
        match reader.next_event().unwrap() {
            VideoEvent::Packet {
                meta,
                data: payload,
            } => {
                assert_eq!(meta.pts_us, Some(1234));
                assert!(meta.is_key_frame);
                assert_eq!(payload, data);
            }
            VideoEvent::Session(_) => panic!("expected video packet"),
        }
    }

    #[test]
    fn extracts_h264_sps_pps_and_converts_to_avcc() {
        let input = [0, 0, 0, 1, 0x67, 0x11, 0x22, 0, 0, 1, 0x68, 0x33];
        let mut converted = Vec::new();
        let mut sets = ParameterSets::default();
        annex_b_to_avcc(VideoCodec::H264, &input, &mut converted, &mut sets).unwrap();
        assert_eq!(sets.sps, [0x67, 0x11, 0x22]);
        assert_eq!(sets.pps, [0x68, 0x33]);
        assert_eq!(
            converted,
            [0, 0, 0, 3, 0x67, 0x11, 0x22, 0, 0, 0, 2, 0x68, 0x33]
        );
    }

    #[test]
    fn extracts_hevc_vps_sps_pps() {
        let input = [
            0, 0, 1, 64, 1, 0x11, 0, 0, 0, 1, 66, 1, 0x22, 0, 0, 1, 68, 1, 0x33,
        ];
        let mut converted = Vec::new();
        let mut sets = ParameterSets::default();
        annex_b_to_avcc(VideoCodec::H265, &input, &mut converted, &mut sets).unwrap();
        assert_eq!(sets.vps, [64, 1, 0x11]);
        assert_eq!(sets.sps, [66, 1, 0x22]);
        assert_eq!(sets.pps, [68, 1, 0x33]);
    }

    #[test]
    fn configuration_packet_does_not_claim_a_presentation_timestamp() {
        let mut bytes = b"h265".to_vec();
        let mut header = [0u8; 12];
        header[..8].copy_from_slice(&(CONFIG_FLAG | KEY_FRAME_FLAG).to_be_bytes());
        header[8..].copy_from_slice(&2u32.to_be_bytes());
        bytes.extend_from_slice(&header);
        bytes.extend_from_slice(&[0x26, 1]);
        let mut reader = ScrcpyVideoReader::new(Cursor::new(bytes)).unwrap();
        match reader.next_event().unwrap() {
            VideoEvent::Packet { meta, .. } => {
                assert!(meta.is_config);
                assert!(meta.is_key_frame);
                assert_eq!(meta.pts_us, None);
            }
            VideoEvent::Session(_) => panic!("expected config packet"),
        }
    }
}
