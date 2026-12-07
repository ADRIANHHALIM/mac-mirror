//! Starts scrcpy v5.0.1 on Android and opens its independent video/control
//! ADB streams. The ADB connection itself must already be authenticated TLS.

use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

use crate::adb::deploy::{cleanup_server, deploy_server};
use crate::adb::protocol::AdbConnection;

const SCRCPY_VERSION: &str = "5.0.1";

#[derive(Clone, Copy, Debug)]
pub struct SessionConfig {
    pub max_fps: u16,
    pub max_size: u16,
    pub video_bit_rate_mbps: u16,
    pub audio: bool,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            max_fps: 120,
            max_size: 1920,
            video_bit_rate_mbps: 16,
            audio: false,
        }
    }
}

/// The two socket streams use separate ADB stream IDs. This synchronous API
/// shares one mutable ADB transport, so callers must not hold a video read open
/// while trying to send a control packet; a background transport dispatcher is
/// required before using this in the interactive app loop.
pub struct MirrorSession<'a, S: Read + Write> {
    adb: &'a mut AdbConnection<S>,
    shell_id: u32,
    video_id: u32,
    control_id: u32,
    audio_id: Option<u32>,
    stopped: bool,
}

impl<'a, S: Read + Write> MirrorSession<'a, S> {
    pub fn start(adb: &'a mut AdbConnection<S>, config: SessionConfig) -> io::Result<Self> {
        if !(1..=120).contains(&config.max_fps)
            || config.max_size == 0
            || config.video_bit_rate_mbps == 0
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid capture configuration",
            ));
        }
        deploy_server(adb)?;
        let scid = match random_scid() {
            Ok(scid) => scid,
            Err(error) => {
                let _ = cleanup_server(adb);
                return Err(error);
            }
        };
        let scid_hex = format!("{scid:08x}");
        let socket = format!("scrcpy_{scid_hex}");
        let command = server_command(&scid_hex, config);
        let shell_id = match adb.open(&command) {
            Ok(id) => id,
            Err(error) => {
                let _ = cleanup_server(adb);
                return Err(error);
            }
        };

        // scrcpy opens video, optional audio, then control sockets.
        let result = (|| {
            let video_id = open_scrcpy_socket(adb, &socket)?;
            let audio_id = if config.audio {
                match open_scrcpy_socket(adb, &socket) {
                    Ok(id) => Some(id),
                    Err(error) => {
                        let _ = adb.close(video_id);
                        return Err(error);
                    }
                }
            } else {
                None
            };
            let control_id = match open_scrcpy_socket(adb, &socket) {
                Ok(id) => id,
                Err(error) => {
                    if let Some(audio_id) = audio_id {
                        let _ = adb.close(audio_id);
                    }
                    let _ = adb.close(video_id);
                    return Err(error);
                }
            };
            Ok((video_id, audio_id, control_id))
        })();
        match result {
            Ok((video_id, audio_id, control_id)) => Ok(Self {
                adb,
                shell_id,
                video_id,
                control_id,
                audio_id,
                stopped: false,
            }),
            Err(error) => {
                let _ = adb.close(shell_id);
                let _ = cleanup_server(adb);
                Err(error)
            }
        }
    }

    pub fn receive_video_chunk(&mut self) -> io::Result<Vec<u8>> {
        self.adb.read_stream(self.video_id)
    }

    pub fn send_control(&mut self, packet: &[u8]) -> io::Result<()> {
        self.adb.write_stream(self.control_id, packet)
    }

    pub fn receive_audio_chunk(&mut self) -> io::Result<Option<Vec<u8>>> {
        self.audio_id.map(|id| self.adb.read_stream(id)).transpose()
    }

    /// Close all channels and remove the temporary server artifact while the
    /// authenticated ADB transport is still available.
    pub fn stop(mut self) -> io::Result<()> {
        self.shutdown()
    }

    fn shutdown(&mut self) -> io::Result<()> {
        if self.stopped {
            return Ok(());
        }
        let mut first_error = None;
        for id in [
            Some(self.control_id),
            self.audio_id,
            Some(self.video_id),
            Some(self.shell_id),
        ]
        .into_iter()
        .flatten()
        {
            if let Err(error) = self.adb.close(id) {
                first_error.get_or_insert(error);
            }
        }
        if let Err(error) = cleanup_server(self.adb) {
            first_error.get_or_insert(error);
        }
        self.stopped = true;
        first_error.map_or(Ok(()), Err)
    }
}

fn server_command(scid: &str, config: SessionConfig) -> String {
    format!(
        "shell:CLASSPATH=/data/local/tmp/macmirror-server.jar app_process / com.genymobile.scrcpy.Server {SCRCPY_VERSION} scid={scid} tunnel_forward=true send_device_meta=false send_dummy_byte=false send_stream_meta=true audio={} audio_codec=raw audio_bit_rate=128K control=true video=true max_fps={} max_size={} video_bit_rate={}M video_codec=h264 cleanup=false log_level=error >/dev/null 2>&1",
        config.audio, config.max_fps, config.max_size, config.video_bit_rate_mbps
    )
}

fn open_scrcpy_socket<S: Read + Write>(
    adb: &mut AdbConnection<S>,
    socket: &str,
) -> io::Result<u32> {
    let service = format!("localabstract:{socket}");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match adb.open(&service) {
            Ok(id) => return Ok(id),
            Err(error)
                if error.kind() == io::ErrorKind::ConnectionRefused
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => return Err(error),
        }
    }
}

/// Adapter that presents ADB video WRTE payloads as a continuous byte stream
/// to the scrcpy frame parser.
pub struct AdbVideoReader<'session, 'connection, S: Read + Write> {
    session: &'session mut MirrorSession<'connection, S>,
    pending: Vec<u8>,
    offset: usize,
}

impl<S: Read + Write> AdbVideoReader<'_, '_, S> {
    pub fn send_control(&mut self, packet: &[u8]) -> io::Result<()> {
        self.session.send_control(packet)
    }
}

impl<'session, 'connection, S: Read + Write> AdbVideoReader<'session, 'connection, S> {
    pub fn new(session: &'session mut MirrorSession<'connection, S>) -> Self {
        Self {
            session,
            pending: Vec::new(),
            offset: 0,
        }
    }
}

impl<S: Read + Write> Read for AdbVideoReader<'_, '_, S> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        if self.offset == self.pending.len() {
            self.pending = self.session.receive_video_chunk()?;
            self.offset = 0;
            if self.pending.is_empty() {
                return Ok(0);
            }
        }
        let count = output.len().min(self.pending.len() - self.offset);
        output[..count].copy_from_slice(&self.pending[self.offset..self.offset + count]);
        self.offset += count;
        Ok(count)
    }
}

impl<S: Read + Write> Drop for MirrorSession<'_, S> {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

fn random_scid() -> io::Result<u32> {
    let mut bytes = [0u8; 4];
    getrandom::getrandom(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    Ok(u32::from_le_bytes(bytes) & 0x7fff_ffff)
}

#[cfg(test)]
mod tests {
    use super::{server_command, SessionConfig};

    #[test]
    fn defaults_target_hardware_friendly_low_latency_video() {
        let config = SessionConfig::default();
        assert_eq!(config.max_fps, 120);
        assert_eq!(config.max_size, 1920);
        assert_eq!(config.video_bit_rate_mbps, 16);
        assert!(!config.audio);
    }

    #[test]
    fn server_uses_forward_tunnel_for_adb_localabstract_sockets() {
        let command = server_command("01234567", SessionConfig::default());
        assert!(command.contains("tunnel_forward=true"));
        assert!(command.contains("scid=01234567"));
    }
}
