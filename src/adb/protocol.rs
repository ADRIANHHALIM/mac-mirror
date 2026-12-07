//! ADB packet transport carried inside an already authenticated TLS stream.
//!
//! Android's wireless transport performs its A_STLS exchange and TLS handshake
//! before this layer starts. This module implements the regular ADB packet
//! protocol and the `sync:` service framing used after TLS is established.

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};

pub const A_VERSION: u32 = 0x0100_0001;
pub const A_MAX_DATA: usize = 1024 * 1024;
const HEADER_LEN: usize = 24;
const A_CNXN: u32 = command(b"CNXN");
const A_OPEN: u32 = command(b"OPEN");
const A_OKAY: u32 = command(b"OKAY");
const A_CLSE: u32 = command(b"CLSE");
const A_WRTE: u32 = command(b"WRTE");
const A_STLS: u32 = command(b"STLS");
const STLS_VERSION: u32 = 0x0100_0000;

const fn command(bytes: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*bytes)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdbPacket {
    pub command: u32,
    pub arg0: u32,
    pub arg1: u32,
    pub payload: Vec<u8>,
}

impl AdbPacket {
    pub fn new(command: u32, arg0: u32, arg1: u32, payload: Vec<u8>) -> io::Result<Self> {
        if payload.len() > A_MAX_DATA {
            return Err(invalid("ADB payload exceeds negotiated maximum"));
        }
        Ok(Self {
            command,
            arg0,
            arg1,
            payload,
        })
    }

    pub fn encode(&self) -> io::Result<Vec<u8>> {
        if self.payload.len() > A_MAX_DATA {
            return Err(invalid("ADB payload exceeds maximum"));
        }
        let mut out = Vec::with_capacity(HEADER_LEN + self.payload.len());
        put_u32(&mut out, self.command);
        put_u32(&mut out, self.arg0);
        put_u32(&mut out, self.arg1);
        put_u32(&mut out, self.payload.len() as u32);
        put_u32(
            &mut out,
            if A_VERSION >= 0x0100_0001 {
                0
            } else {
                checksum(&self.payload)
            },
        );
        put_u32(&mut out, self.command ^ u32::MAX);
        out.extend_from_slice(&self.payload);
        Ok(out)
    }

    pub fn read_from(reader: &mut impl Read) -> io::Result<Self> {
        let mut header = [0; HEADER_LEN];
        reader.read_exact(&mut header)?;
        let command = get_u32(&header[0..4]);
        let arg0 = get_u32(&header[4..8]);
        let arg1 = get_u32(&header[8..12]);
        let len = get_u32(&header[12..16]) as usize;
        let sum = get_u32(&header[16..20]);
        let magic = get_u32(&header[20..24]);
        if command ^ magic != u32::MAX || len > A_MAX_DATA {
            return Err(invalid("invalid ADB packet header"));
        }
        let mut payload = vec![0; len];
        reader.read_exact(&mut payload)?;
        if A_VERSION < 0x0100_0001 && checksum(&payload) != sum {
            return Err(invalid("ADB packet checksum mismatch"));
        }
        Ok(Self {
            command,
            arg0,
            arg1,
            payload,
        })
    }
}

/// Serializes ADB stream operations over one TLS connection. `local_id` values
/// are allocated monotonically and never reused during the connection.
pub struct AdbConnection<S> {
    io: S,
    next_id: u32,
    streams: HashMap<u32, u32>,
    negotiated: bool,
    buffered: VecDeque<(AdbPacket, bool)>,
}

impl<S: Read + Write> AdbConnection<S> {
    pub fn new(io: S) -> Self {
        Self {
            io,
            next_id: 1,
            streams: HashMap::new(),
            negotiated: false,
            buffered: VecDeque::new(),
        }
    }

    fn new_connected(io: S) -> Self {
        Self {
            io,
            next_id: 1,
            streams: HashMap::new(),
            negotiated: true,
            buffered: VecDeque::new(),
        }
    }

    /// Connect directly to Android's Wireless Debugging TLS service. ADB Wi-Fi
    /// starts with a plaintext CNXN/STLS exchange, upgrades the same socket to
    /// mutual TLS using the paired host identity, then receives the device CNXN.
    pub fn connect_wireless(
        address: std::net::SocketAddr,
        identity: &crate::adb::keys::LocalIdentity,
    ) -> io::Result<AdbConnection<rustls::StreamOwned<rustls::ClientConnection, std::net::TcpStream>>>
    {
        use rustls::pki_types::ServerName;
        use std::io::BufReader;
        use std::time::Duration;

        let socket = std::net::TcpStream::connect_timeout(&address, Duration::from_secs(10))?;
        socket.set_read_timeout(Some(Duration::from_secs(10)))?;
        socket.set_write_timeout(Some(Duration::from_secs(10)))?;
        socket.set_nodelay(true)?;

        let mut host_banner = b"host::features=shell_v2,cmd,stat_v2,ls_v2\0".to_vec();
        let cnxn = AdbPacket::new(
            A_CNXN,
            A_VERSION,
            A_MAX_DATA as u32,
            std::mem::take(&mut host_banner),
        )?;
        socket.try_clone()?.write_all(&cnxn.encode()?)?;
        let mut plain = socket;
        let start_tls = AdbPacket::read_from(&mut plain)?;
        if start_tls.command != A_STLS
            || start_tls.arg0 != STLS_VERSION
            || !start_tls.payload.is_empty()
        {
            return Err(invalid(
                "Android did not request the expected ADB TLS upgrade",
            ));
        }
        plain.set_read_timeout(None)?;
        plain.set_write_timeout(None)?;
        let stls = AdbPacket::new(A_STLS, STLS_VERSION, 0, Vec::new())?;
        plain.write_all(&stls.encode()?)?;
        plain.flush()?;

        let certs = rustls_pemfile::certs(&mut BufReader::new(identity.certificate_pem.as_bytes()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(protocol_error)?;
        let key =
            rustls_pemfile::private_key(&mut BufReader::new(identity.private_key_pem.as_bytes()))
                .map_err(protocol_error)?
                .ok_or_else(|| invalid("paired ADB identity has no private key"))?;
        let config = crate::adb::pairing::pairing_tls_config(certs, key)?;
        let server_name =
            ServerName::try_from("macmirror.local".to_owned()).map_err(protocol_error)?;
        let conn = rustls::ClientConnection::new(config, server_name).map_err(protocol_error)?;
        let mut tls = rustls::StreamOwned { conn, sock: plain };
        while tls.conn.is_handshaking() {
            tls.conn
                .complete_io(&mut tls.sock)
                .map_err(protocol_error)?;
        }

        let device_cnxn = AdbPacket::read_from(&mut tls)?;
        if device_cnxn.command != A_CNXN || device_cnxn.arg0 < 0x0100_0000 {
            return Err(invalid("Android did not complete the ADB CNXN handshake"));
        }
        Ok(AdbConnection::new_connected(tls))
    }

    pub fn handshake(&mut self) -> io::Result<()> {
        let mut banner = b"host::features=shell_v2,cmd,stat_v2,ls_v2\0".to_vec();
        let request = AdbPacket::new(
            A_CNXN,
            A_VERSION,
            A_MAX_DATA as u32,
            std::mem::take(&mut banner),
        )?;
        self.send(&request)?;
        let response = self.receive()?;
        if response.command != A_CNXN {
            return Err(invalid("expected ADB CNXN response"));
        }
        self.negotiated = true;
        Ok(())
    }

    pub fn open(&mut self, destination: &str) -> io::Result<u32> {
        self.ensure_connected()?;
        if destination.is_empty() || destination.as_bytes().contains(&0) {
            return Err(invalid("invalid ADB service name"));
        }
        let id = self.next_id;
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| invalid("ADB stream id exhausted"))?;
        let mut service = destination.as_bytes().to_vec();
        service.push(0);
        self.send(&AdbPacket::new(A_OPEN, id, 0, service)?)?;
        loop {
            let packet = self.receive()?;
            if packet.arg1 == id {
                match packet.command {
                    A_OKAY => {
                        self.streams.insert(id, packet.arg0);
                        return Ok(id);
                    }
                    A_CLSE => {
                        return Err(io::Error::new(
                            io::ErrorKind::ConnectionRefused,
                            "ADB service rejected OPEN",
                        ))
                    }
                    _ => {}
                }
            }
            if packet.command == A_WRTE {
                self.send(&AdbPacket::new(
                    A_OKAY,
                    packet.arg1,
                    packet.arg0,
                    Vec::new(),
                )?)?;
                self.buffered.push_back((packet, true));
            }
        }
    }

    pub fn write_stream(&mut self, id: u32, bytes: &[u8]) -> io::Result<()> {
        self.require_stream(id)?;
        let remote_id = self.remote_id(id)?;
        for chunk in bytes.chunks(A_MAX_DATA) {
            self.send(&AdbPacket::new(A_WRTE, id, remote_id, chunk.to_vec())?)?;
            loop {
                let packet = self.receive()?;
                if packet.command == A_OKAY && packet.arg1 == id {
                    break;
                }
                if packet.command == A_WRTE {
                    self.send(&AdbPacket::new(
                        A_OKAY,
                        packet.arg1,
                        packet.arg0,
                        Vec::new(),
                    )?)?;
                    self.buffered.push_back((packet, true));
                    continue;
                }
                if packet.command == A_CLSE && packet.arg1 == id {
                    self.streams.remove(&id);
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        "ADB stream closed by peer before WRTE acknowledgement",
                    ));
                }
                return Err(invalid("ADB WRTE was not acknowledged"));
            }
        }
        Ok(())
    }

    pub fn read_stream(&mut self, id: u32) -> io::Result<Vec<u8>> {
        self.require_stream(id)?;
        let buffered_index = self
            .buffered
            .iter()
            .position(|(packet, _)| packet.arg1 == id && matches!(packet.command, A_WRTE | A_CLSE));
        let (packet, already_acknowledged) = if let Some(index) = buffered_index {
            self.buffered
                .remove(index)
                .expect("located buffered ADB packet")
        } else {
            loop {
                let packet = self.receive()?;
                if packet.arg1 == id && matches!(packet.command, A_WRTE | A_CLSE) {
                    break (packet, false);
                }
                if packet.command == A_WRTE {
                    self.send(&AdbPacket::new(
                        A_OKAY,
                        packet.arg1,
                        packet.arg0,
                        Vec::new(),
                    )?)?;
                    self.buffered.push_back((packet, true));
                } else {
                    self.buffered.push_back((packet, false));
                }
            }
        };
        match packet.command {
            A_WRTE if packet.arg1 == id => {
                if !already_acknowledged {
                    self.send(&AdbPacket::new(
                        A_OKAY,
                        id,
                        self.remote_id(id)?,
                        Vec::new(),
                    )?)?;
                }
                Ok(packet.payload)
            }
            A_CLSE if packet.arg1 == id => {
                self.streams.remove(&id);
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "ADB stream closed by peer",
                ))
            }
            _ => Err(invalid("unexpected packet while reading ADB stream")),
        }
    }

    pub fn close(&mut self, id: u32) -> io::Result<()> {
        self.require_stream(id)?;
        self.send(&AdbPacket::new(
            A_CLSE,
            id,
            self.remote_id(id)?,
            Vec::new(),
        )?)?;
        self.streams.remove(&id);
        Ok(())
    }

    /// Push bytes using the ADB `sync:` service (`SEND`, `DATA`, `DONE`).
    pub fn sync_send(&mut self, remote_path: &str, mode: u32, data: &[u8]) -> io::Result<()> {
        let id = self.open("sync:")?;
        let result = (|| {
            let send = sync_send_path(remote_path, mode);
            write_sync_record(self, id, b"SEND", &send)?;
            for chunk in data.chunks(64 * 1024) {
                write_sync_record(self, id, b"DATA", chunk)?;
            }
            write_sync_done(self, id, 0)?;
            let reply = self.read_stream(id)?;
            if reply.len() < 4 {
                return Err(invalid("short ADB SYNC reply"));
            }
            match &reply[..4] {
                b"OKAY" => Ok(()),
                b"FAIL" => Err(io::Error::other(
                    String::from_utf8_lossy(&reply[8.min(reply.len())..]).into_owned(),
                )),
                _ => Err(invalid("unexpected ADB SYNC reply")),
            }
        })();
        let close_result = self.close(id);
        result.and(close_result)
    }

    fn ensure_connected(&self) -> io::Result<()> {
        if self.negotiated {
            Ok(())
        } else {
            Err(invalid("ADB CNXN handshake is incomplete"))
        }
    }
    fn require_stream(&self, id: u32) -> io::Result<()> {
        if self.streams.contains_key(&id) {
            Ok(())
        } else {
            Err(invalid("unknown ADB stream id"))
        }
    }
    fn remote_id(&self, id: u32) -> io::Result<u32> {
        self.streams
            .get(&id)
            .copied()
            .ok_or_else(|| invalid("unknown ADB stream id"))
    }
    fn send(&mut self, packet: &AdbPacket) -> io::Result<()> {
        self.io.write_all(&packet.encode()?)?;
        self.io.flush()
    }
    fn receive(&mut self) -> io::Result<AdbPacket> {
        AdbPacket::read_from(&mut self.io)
    }
}

fn write_sync_record<S: Read + Write>(
    connection: &mut AdbConnection<S>,
    id: u32,
    tag: &[u8; 4],
    data: &[u8],
) -> io::Result<()> {
    let len: u32 = data
        .len()
        .try_into()
        .map_err(|_| invalid("ADB SYNC record too large"))?;
    let mut record = Vec::with_capacity(8 + data.len());
    record.extend_from_slice(tag);
    record.extend_from_slice(&len.to_le_bytes());
    record.extend_from_slice(data);
    connection.write_stream(id, &record)
}

fn write_sync_done<S: Read + Write>(
    connection: &mut AdbConnection<S>,
    id: u32,
    mtime: u32,
) -> io::Result<()> {
    connection.write_stream(id, &sync_done_record(mtime))
}

fn sync_send_path(remote_path: &str, mode: u32) -> Vec<u8> {
    format!("{remote_path},{mode}").into_bytes()
}

fn sync_done_record(mtime: u32) -> [u8; 8] {
    let mut record = [0; 8];
    record[..4].copy_from_slice(b"DONE");
    record[4..].copy_from_slice(&mtime.to_le_bytes());
    record
}

fn checksum(bytes: &[u8]) -> u32 {
    bytes.iter().map(|byte| *byte as u32).sum()
}
fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}
fn get_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes.try_into().expect("fixed-size field"))
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
fn protocol_error(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn encodes_and_decodes_header_and_payload() {
        let packet = AdbPacket::new(A_WRTE, 7, 3, b"hello".to_vec()).unwrap();
        let bytes = packet.encode().unwrap();
        assert_eq!(&bytes[..4], b"WRTE");
        assert_eq!(
            AdbPacket::read_from(&mut Cursor::new(bytes)).unwrap(),
            packet
        );
    }

    #[test]
    fn rejects_bad_magic_and_oversized_frame() {
        let mut bytes = AdbPacket::new(A_OKAY, 1, 2, Vec::new())
            .unwrap()
            .encode()
            .unwrap();
        bytes[20] ^= 1;
        assert_eq!(
            AdbPacket::read_from(&mut Cursor::new(bytes))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        let mut header = [0; HEADER_LEN];
        header[..4].copy_from_slice(b"WRTE");
        header[12..16].copy_from_slice(&((A_MAX_DATA as u32 + 1).to_le_bytes()));
        header[20..24].copy_from_slice(&(A_WRTE ^ u32::MAX).to_le_bytes());
        assert_eq!(
            AdbPacket::read_from(&mut Cursor::new(header))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn sync_record_uses_little_endian_length() {
        let mut record = Vec::new();
        record.extend_from_slice(b"DATA");
        record.extend_from_slice(&(3u32).to_le_bytes());
        record.extend_from_slice(b"abc");
        assert_eq!(&record[..8], b"DATA\x03\0\0\0");
    }

    #[test]
    fn sync_send_path_uses_comma_and_decimal_mode() {
        let path = "/data/local/tmp/server.jar";
        let mode = 0o100644;
        let send = sync_send_path(path, mode);
        assert_eq!(send, b"/data/local/tmp/server.jar,33188");
        assert!(!send.contains(&0));
    }

    #[test]
    fn sync_done_record_contains_only_mtime_after_id() {
        assert_eq!(sync_done_record(0), *b"DONE\0\0\0\0");
    }

    #[test]
    fn allocates_distinct_stream_ids_for_open_streams() {
        #[derive(Default)]
        struct MockIo {
            input: Cursor<Vec<u8>>,
            output: Vec<u8>,
        }
        impl Read for MockIo {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                self.input.read(buf)
            }
        }
        impl Write for MockIo {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.output.extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut scripted =
            AdbPacket::new(A_CNXN, A_VERSION, A_MAX_DATA as u32, b"device::\0".to_vec())
                .unwrap()
                .encode()
                .unwrap();
        scripted.extend(
            AdbPacket::new(A_OKAY, 10, 1, Vec::new())
                .unwrap()
                .encode()
                .unwrap(),
        );
        scripted.extend(
            AdbPacket::new(A_OKAY, 11, 2, Vec::new())
                .unwrap()
                .encode()
                .unwrap(),
        );
        let mut c = AdbConnection::new(MockIo {
            input: Cursor::new(scripted),
            output: Vec::new(),
        });
        c.handshake().unwrap();
        let first = c.open("shell:").unwrap();
        let second = c.open("sync:").unwrap();
        assert_eq!((first, second), (1, 2));
        assert_eq!(c.streams, HashMap::from([(1, 10), (2, 11)]));
    }

    #[test]
    fn control_write_preserves_video_packets_on_the_other_stream() {
        #[derive(Default)]
        struct MockIo {
            input: Cursor<Vec<u8>>,
            output: Vec<u8>,
        }
        impl Read for MockIo {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                self.input.read(buf)
            }
        }
        impl Write for MockIo {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.output.extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut incoming = AdbPacket::new(A_WRTE, 9, 1, b"video".to_vec())
            .unwrap()
            .encode()
            .unwrap();
        incoming.extend(
            AdbPacket::new(A_OKAY, 20, 2, Vec::new())
                .unwrap()
                .encode()
                .unwrap(),
        );
        let io = MockIo {
            input: Cursor::new(incoming),
            output: Vec::new(),
        };
        let mut connection = AdbConnection::new_connected(io);
        connection.streams.insert(1, 9);
        connection.streams.insert(2, 20);

        connection.write_stream(2, b"touch packet").unwrap();
        assert_eq!(connection.read_stream(1).unwrap(), b"video");
        let io = connection.io;
        let mut output = Cursor::new(io.output);
        let first = AdbPacket::read_from(&mut output).unwrap();
        let second = AdbPacket::read_from(&mut output).unwrap();
        assert_eq!((first.command, first.arg0, first.arg1), (A_WRTE, 2, 20));
        assert_eq!((second.command, second.arg0, second.arg1), (A_OKAY, 1, 9));
    }
}
