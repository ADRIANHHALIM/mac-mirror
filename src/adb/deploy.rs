//! Embedded scrcpy-compatible capture server deployment over ADB SYNC.

use std::io::{self, Read, Write};

use crate::adb::protocol::AdbConnection;

pub const REMOTE_SERVER_PATH: &str = "/data/local/tmp/macmirror-server.jar";
pub const SERVER_SHA256: &str = "764eb6f79811d5211fe9df341120882ba9994c7a61b897d7bf3fb662e53bc536";
const SERVER_BYTES: &[u8] = include_bytes!("../../assets/mirror-server.jar");

/// Copy the embedded server into Android's temporary directory. A successful
/// return means the device's SYNC service acknowledged the complete transfer.
pub fn deploy_server<S: Read + Write>(connection: &mut AdbConnection<S>) -> io::Result<()> {
    connection.sync_send(REMOTE_SERVER_PATH, 0o100644, SERVER_BYTES)
}

/// Best-effort removal to call before closing the active ADB connection.
pub fn cleanup_server<S: Read + Write>(connection: &mut AdbConnection<S>) -> io::Result<()> {
    let stream = connection.open(&format!("shell:rm -f {REMOTE_SERVER_PATH}"))?;
    loop {
        match connection.read_stream(stream) {
            Ok(_) => continue,
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SERVER_BYTES, SERVER_SHA256};

    #[test]
    fn embedded_artifact_matches_pinned_upstream_checksum() {
        use sha2::Digest;

        assert_eq!(SERVER_BYTES.len(), 733_930);
        let hash = sha2::Sha256::digest(SERVER_BYTES);
        let actual: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(actual, SERVER_SHA256);
    }
}
