//! Starts scrcpy v5.0.1 on Android and opens its independent video/control
//! ADB streams. The ADB connection itself must already be authenticated TLS.

use std::io::{self, Read, Write};

use crate::adb::deploy::{cleanup_server, deploy_server};
use crate::adb::protocol::AdbConnection;

const SCRCPY_VERSION: &str = "5.0.1";

#[derive(Clone, Copy, Debug)]
pub struct SessionConfig {
    pub max_fps: u16,
    pub max_size: u16,
    pub video_bit_rate_mbps: u16,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            max_fps: 120,
            max_size: 1920,
            video_bit_rate_mbps: 16,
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
        let command = format!(
            "shell:CLASSPATH=/data/local/tmp/macmirror-server.jar app_process / com.genymobile.scrcpy.Server {SCRCPY_VERSION} scid={scid_hex} tunnel_forward=true audio=false control=true video=true max_fps={} max_size={} video_bit_rate={}M video_codec=h264 cleanup=false log_level=error >/dev/null 2>&1",
            config.max_fps, config.max_size, config.video_bit_rate_mbps
        );
        let shell_id = match adb.open(&command) {
            Ok(id) => id,
            Err(error) => {
                let _ = cleanup_server(adb);
                return Err(error);
            }
        };

        // scrcpy v5.0.1 expects video first, then control when audio is disabled.
        let result = (|| {
            let video_id = adb.open(&format!("localabstract:{socket}"))?;
            let control_id = match adb.open(&format!("localabstract:{socket}")) {
                Ok(id) => id,
                Err(error) => {
                    let _ = adb.close(video_id);
                    return Err(error);
                }
            };
            Ok((video_id, control_id))
        })();
        match result {
            Ok((video_id, control_id)) => Ok(Self {
                adb,
                shell_id,
                video_id,
                control_id,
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
        for id in [self.control_id, self.video_id, self.shell_id] {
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
    use super::SessionConfig;

    #[test]
    fn defaults_target_hardware_friendly_low_latency_video() {
        let config = SessionConfig::default();
        assert_eq!(config.max_fps, 120);
        assert_eq!(config.max_size, 1920);
        assert_eq!(config.video_bit_rate_mbps, 16);
    }
}
