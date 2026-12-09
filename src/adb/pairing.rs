use std::io::{self, BufReader, Cursor, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use crate::adb::keys::LocalIdentity;
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes128Gcm, Nonce};
use curve25519_dalek::constants::ED25519_BASEPOINT_POINT;
use curve25519_dalek::edwards::{CompressedEdwardsY, EdwardsPoint};
use curve25519_dalek::scalar::Scalar;
use hkdf::Hkdf;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::verify_tls13_signature;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, Error as TlsError, SignatureScheme,
    StreamOwned,
};
use sha2::{Digest, Sha512};
use std::sync::Arc;
use subtle::{Choice, ConditionallySelectable};

const PAIRING_VERSION: u8 = 1;
const SPAKE2_MSG: u8 = 0;
const PEER_INFO: u8 = 1;
const MAX_PEER_INFO_SIZE: usize = 8192;
const MAX_PACKET_SIZE: usize = MAX_PEER_INFO_SIZE * 2;
const CLIENT_NAME: &[u8] = b"adb pair client\0";
const SERVER_NAME: &[u8] = b"adb pair server\0";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PairingPacketHeader {
    pub version: u8,
    pub packet_type: u8,
    pub payload_len: u32,
}

impl PairingPacketHeader {
    pub fn encode(self) -> [u8; 6] {
        let mut bytes = [0; 6];
        bytes[0] = self.version;
        bytes[1] = self.packet_type;
        bytes[2..].copy_from_slice(&self.payload_len.to_be_bytes());
        bytes
    }

    pub fn decode(bytes: [u8; 6]) -> io::Result<Self> {
        let header = Self {
            version: bytes[0],
            packet_type: bytes[1],
            payload_len: u32::from_be_bytes(bytes[2..6].try_into().unwrap()),
        };
        if header.version != PAIRING_VERSION
            || !matches!(header.packet_type, SPAKE2_MSG | PEER_INFO)
            || header.payload_len == 0
            || header.payload_len as usize > MAX_PACKET_SIZE
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid ADB pairing packet header",
            ));
        }
        Ok(header)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PeerInfo {
    pub kind: u8,
    pub data: Vec<u8>,
}

impl PeerInfo {
    pub fn new(kind: u8, data: &[u8]) -> io::Result<Self> {
        if data.len() >= MAX_PEER_INFO_SIZE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "ADB PeerInfo data exceeds its fixed-width field",
            ));
        }
        Ok(Self {
            kind,
            data: data.to_vec(),
        })
    }

    pub fn encode(&self) -> io::Result<[u8; MAX_PEER_INFO_SIZE]> {
        if self.data.len() >= MAX_PEER_INFO_SIZE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "ADB PeerInfo data exceeds its fixed-width field",
            ));
        }
        let mut bytes = [0; MAX_PEER_INFO_SIZE];
        bytes[0] = self.kind;
        bytes[1..1 + self.data.len()].copy_from_slice(&self.data);
        Ok(bytes)
    }

    pub fn decode(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() != MAX_PEER_INFO_SIZE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "ADB PeerInfo must be exactly 8192 bytes",
            ));
        }
        let end = bytes[1..]
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(MAX_PEER_INFO_SIZE - 1);
        Ok(Self {
            kind: bytes[0],
            data: bytes[1..1 + end].to_vec(),
        })
    }
}

pub struct AospSpake2 {
    role: Role,
    private: Scalar,
    password_hash: [u8; 64],
    password_scalar: [u8; 32],
    message: [u8; 32],
}

#[derive(Clone, Copy)]
enum Role {
    Client,
    Server,
}

impl AospSpake2 {
    pub fn client(password: &[u8]) -> io::Result<Self> {
        Self::new(Role::Client, password)
    }

    pub fn server(password: &[u8]) -> io::Result<Self> {
        Self::new(Role::Server, password)
    }

    fn new(role: Role, password: &[u8]) -> io::Result<Self> {
        let mut random = [0u8; 64];
        getrandom::getrandom(&mut random).map_err(other_error)?;
        let private = Scalar::from_bytes_mod_order_wide(&random) * Scalar::from(8u64);

        let digest: [u8; 64] = Sha512::digest(password).into();
        let mut password_scalar = Scalar::from_bytes_mod_order_wide(&digest).to_bytes();
        correct_password_cofactor(&mut password_scalar);
        let mask_point = match role {
            Role::Client => M_POINT,
            Role::Server => N_POINT,
        }
        .decompress()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid SPAKE2 constant"))?;
        let masked = multiply_full_group(&password_scalar, &mask_point);
        let message = (private * ED25519_BASEPOINT_POINT + masked)
            .compress()
            .to_bytes();

        Ok(Self {
            role,
            private,
            password_hash: digest,
            password_scalar,
            message,
        })
    }

    pub fn message(&self) -> &[u8; 32] {
        &self.message
    }

    pub fn process_peer_message(&self, peer_message: &[u8]) -> io::Result<[u8; 64]> {
        let compressed: [u8; 32] = peer_message.try_into().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "SPAKE2 message must be 32 bytes",
            )
        })?;
        let peer = CompressedEdwardsY(compressed)
            .decompress()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid SPAKE2 point"))?;
        let other_mask = match self.role {
            Role::Client => N_POINT,
            Role::Server => M_POINT,
        }
        .decompress()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid SPAKE2 constant"))?;
        let peer_unmasked = peer - multiply_full_group(&self.password_scalar, &other_mask);
        let shared = (self.private * peer_unmasked).compress().to_bytes();

        let (client_message, server_message) = match self.role {
            Role::Client => (&self.message[..], peer_message),
            Role::Server => (peer_message, &self.message[..]),
        };
        let mut transcript = Sha512::new();
        update_length_prefixed(&mut transcript, CLIENT_NAME);
        update_length_prefixed(&mut transcript, SERVER_NAME);
        update_length_prefixed(&mut transcript, client_message);
        update_length_prefixed(&mut transcript, server_message);
        update_length_prefixed(&mut transcript, &shared);
        update_length_prefixed(&mut transcript, &self.password_hash);
        Ok(transcript.finalize().into())
    }
}

fn correct_password_cofactor(scalar: &mut [u8; 32]) {
    let mut order = [0u8; 32];
    order[..16].copy_from_slice(&[
        0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde,
        0x14,
    ]);
    order[31] = 0x10;
    add_order_bytes(scalar, &order, 0u8.wrapping_sub(scalar[0] & 1));
    let mut doubled = order;
    shift_left_one(&mut doubled);
    let mask = 0u8.wrapping_sub((scalar[0] >> 1) & 1);
    add_order_bytes(scalar, &doubled, mask);
    let mut quadrupled = doubled;
    shift_left_one(&mut quadrupled);
    let mask = 0u8.wrapping_sub((scalar[0] >> 2) & 1);
    add_order_bytes(scalar, &quadrupled, mask);
}

fn shift_left_one(bytes: &mut [u8; 32]) {
    let mut carry = 0;
    for byte in bytes {
        let next = *byte >> 7;
        *byte = (*byte << 1) | carry;
        carry = next;
    }
}

fn add_order_bytes(scalar: &mut [u8; 32], order: &[u8; 32], mask: u8) {
    let mut carry = 0u16;
    for (value, order_byte) in scalar.iter_mut().zip(order) {
        let sum = *value as u16 + (order_byte & mask) as u16 + carry;
        *value = sum as u8;
        carry = sum >> 8;
    }
}

fn multiply_full_group(scalar: &[u8; 32], point: &EdwardsPoint) -> EdwardsPoint {
    let mut result = EdwardsPoint::default();
    for bit_index in (0..256).rev() {
        result = result + result;
        let sum = result + point;
        let bit = Choice::from((scalar[bit_index / 8] >> (bit_index % 8)) & 1);
        result = EdwardsPoint::conditional_select(&result, &sum, bit);
    }
    result
}

fn update_length_prefixed(hash: &mut Sha512, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

pub struct PairingCipher {
    cipher: Aes128Gcm,
    encrypt_sequence: u64,
    decrypt_sequence: u64,
}

/// Connects to one Android Wireless Debugging pairing service and completes the AOSP pairing exchange.
pub fn pair_device(address: SocketAddr, password: &str) -> io::Result<PeerInfo> {
    let identity = LocalIdentity::load_or_create()?;
    let certs = rustls_pemfile::certs(&mut BufReader::new(Cursor::new(&identity.certificate_pem)))
        .collect::<Result<Vec<_>, _>>()
        .map_err(other_error)?;
    let private_key =
        rustls_pemfile::private_key(&mut BufReader::new(Cursor::new(&identity.private_key_pem)))
            .map_err(other_error)?
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "missing pairing private key")
            })?;
    let config = pairing_tls_config(certs, private_key)?;
    let server_name = ServerName::try_from("macmirror.local".to_owned()).map_err(other_error)?;
    let connection = ClientConnection::new(config, server_name).map_err(other_error)?;
    let socket = TcpStream::connect_timeout(&address, Duration::from_secs(10))?;
    socket.set_read_timeout(Some(Duration::from_secs(10)))?;
    socket.set_write_timeout(Some(Duration::from_secs(10)))?;
    socket.set_nodelay(true)?;
    let mut tls = StreamOwned {
        conn: connection,
        sock: socket,
    };
    while tls.conn.is_handshaking() {
        tls.conn.complete_io(&mut tls.sock).map_err(other_error)?;
    }

    // ADB's QR `P:` value is the SPAKE2 password itself. AOSP does not mix
    // the TLS exporter into this input; doing so makes the peers derive
    // different SPAKE2 keys and causes an encrypted PeerInfo failure.
    let spake = spake2_from_qr_password(password)?;
    write_packet(&mut tls, SPAKE2_MSG, spake.message())?;
    let (packet_type, peer_spake) = read_packet(&mut tls)?;
    if packet_type != SPAKE2_MSG {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected SPAKE2 message",
        ));
    }
    let mut cipher = PairingCipher::from_key_material(&spake.process_peer_message(&peer_spake)?)?;

    let mut public_key = identity.adb_public_key.into_bytes();
    public_key.push(0);
    let host_info = PeerInfo::new(0, &public_key)?.encode()?;
    let encrypted_host_info = cipher.encrypt(&host_info)?;
    write_packet(&mut tls, PEER_INFO, &encrypted_host_info)?;

    let (packet_type, encrypted_peer_info) = read_packet(&mut tls)?;
    if packet_type != PEER_INFO {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected encrypted PeerInfo",
        ));
    }
    let peer_info = PeerInfo::decode(&cipher.decrypt(&encrypted_peer_info)?)?;
    if peer_info.kind != 1 || peer_info.data.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Android returned invalid device identity",
        ));
    }
    Ok(peer_info)
}

fn spake2_from_qr_password(password: &str) -> io::Result<AospSpake2> {
    AospSpake2::client(password.as_bytes())
}

pub(crate) fn pairing_tls_config(
    certs: Vec<CertificateDer<'static>>,
    private_key: PrivateKeyDer<'static>,
) -> io::Result<Arc<ClientConfig>> {
    #[allow(deprecated)] // Ring remains the size-conscious TLS provider for this arm64 app.
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = Arc::new(PairingCertificateVerifier {
        algorithms: provider.signature_verification_algorithms,
    });
    let builder = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(other_error)?;
    let config = builder
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(certs, private_key)
        .map_err(other_error)?;
    Ok(Arc::new(config))
}

#[derive(Debug)]
struct PairingCertificateVerifier {
    algorithms: rustls::crypto::WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for PairingCertificateVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        // ADB pairing authenticates the TLS channel with the shared-secret SPAKE2 exchange.
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Err(TlsError::General("ADB pairing requires TLS 1.3".to_owned()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes().to_vec()
    }
}

impl PairingCipher {
    pub fn from_key_material(key_material: &[u8]) -> io::Result<Self> {
        let hkdf = Hkdf::<sha2::Sha256>::new(None, key_material);
        let mut key = [0u8; 16];
        hkdf.expand(b"adb pairing_auth aes-128-gcm key", &mut key)
            .map_err(other_error)?;
        let cipher = Aes128Gcm::new_from_slice(&key).map_err(other_error)?;
        Ok(Self {
            cipher,
            encrypt_sequence: 0,
            decrypt_sequence: 0,
        })
    }

    pub fn encrypt(&mut self, plaintext: &[u8]) -> io::Result<Vec<u8>> {
        let nonce = make_nonce(self.encrypt_sequence);
        let ciphertext = self
            .cipher
            .encrypt(Nonce::from_slice(&nonce), plaintext)
            .map_err(other_error)?;
        self.encrypt_sequence = self
            .encrypt_sequence
            .checked_add(1)
            .ok_or_else(|| io::Error::other("pairing cipher sequence exhausted"))?;
        Ok(ciphertext)
    }

    pub fn decrypt(&mut self, ciphertext: &[u8]) -> io::Result<Vec<u8>> {
        let nonce = make_nonce(self.decrypt_sequence);
        let plaintext = self
            .cipher
            .decrypt(Nonce::from_slice(&nonce), ciphertext)
            .map_err(other_error)?;
        self.decrypt_sequence = self
            .decrypt_sequence
            .checked_add(1)
            .ok_or_else(|| io::Error::other("pairing cipher sequence exhausted"))?;
        Ok(plaintext)
    }
}

fn make_nonce(sequence: u64) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[..8].copy_from_slice(&sequence.to_le_bytes());
    nonce
}

pub fn write_packet(writer: &mut impl Write, packet_type: u8, payload: &[u8]) -> io::Result<()> {
    if payload.is_empty() || payload.len() > MAX_PACKET_SIZE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid ADB pairing payload size",
        ));
    }
    let header = PairingPacketHeader {
        version: PAIRING_VERSION,
        packet_type,
        payload_len: payload.len() as u32,
    };
    PairingPacketHeader::decode(header.encode())?;
    writer.write_all(&header.encode())?;
    writer.write_all(payload)
}

pub fn read_packet(reader: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut bytes = [0; 6];
    reader.read_exact(&mut bytes)?;
    let header = PairingPacketHeader::decode(bytes)?;
    let mut payload = vec![0; header.payload_len as usize];
    reader.read_exact(&mut payload)?;
    Ok((header.packet_type, payload))
}

fn other_error(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

const M_POINT: CompressedEdwardsY = CompressedEdwardsY([
    0x5a, 0xda, 0x7e, 0x4b, 0xf6, 0xdd, 0xd9, 0xad, 0xb6, 0x62, 0x6d, 0x32, 0x13, 0x1c, 0x6b, 0x5c,
    0x51, 0xa1, 0xe3, 0x47, 0xa3, 0x47, 0x8f, 0x53, 0xcf, 0xcf, 0x44, 0x1b, 0x88, 0xee, 0xd1, 0x2e,
]);
const N_POINT: CompressedEdwardsY = CompressedEdwardsY([
    0x10, 0xe3, 0xdf, 0x0a, 0xe3, 0x7d, 0x8e, 0x7a, 0x99, 0xb5, 0xfe, 0x74, 0xb4, 0x46, 0x72, 0x10,
    0x3d, 0xbd, 0xdc, 0xbd, 0x06, 0xaf, 0x68, 0x0d, 0x71, 0x32, 0x9a, 0x11, 0x69, 0x3b, 0xc7, 0x78,
]);

#[cfg(test)]
mod tests {
    use super::{
        read_packet, spake2_from_qr_password, write_packet, AospSpake2, PairingCipher,
        PairingPacketHeader, PeerInfo, PEER_INFO, SPAKE2_MSG,
    };
    use std::io::Cursor;

    #[test]
    fn pairing_header_round_trips_big_endian_length() {
        let header = PairingPacketHeader {
            version: 1,
            packet_type: SPAKE2_MSG,
            payload_len: 0x0102,
        };
        assert_eq!(header.encode(), [1, 0, 0, 0, 1, 2]);
        assert_eq!(
            PairingPacketHeader::decode(header.encode()).unwrap(),
            header
        );
    }

    #[test]
    fn peer_info_is_fixed_width_and_nul_terminated() {
        let info = PeerInfo::new(0, b"macmirror@host").unwrap();
        let encoded = info.encode().unwrap();
        assert_eq!(encoded.len(), 8192);
        assert_eq!(PeerInfo::decode(&encoded).unwrap(), info);
    }

    #[test]
    fn spake2_uses_qr_password_without_tls_exporter() {
        let password = "Ab3Cd5Ef7Gh9";
        let client = spake2_from_qr_password(password).unwrap();
        let server = AospSpake2::server(password.as_bytes()).unwrap();
        let client_key = client.process_peer_message(server.message()).unwrap();
        let server_key = server.process_peer_message(client.message()).unwrap();
        assert_eq!(client_key, server_key);

        let wrong_password_server = AospSpake2::server(b"Ab3Cd5Ef7Gh9adb-label").unwrap();
        let wrong_key = wrong_password_server
            .process_peer_message(client.message())
            .unwrap();
        assert_ne!(client_key, wrong_key);
    }

    #[test]
    fn pairing_cipher_authenticates_and_sequences_peer_info() {
        let key = [7u8; 64];
        let mut sender = PairingCipher::from_key_material(&key).unwrap();
        let mut receiver = PairingCipher::from_key_material(&key).unwrap();
        let first = sender.encrypt(&[1, 2, 3]).unwrap();
        let second = sender.encrypt(&[4, 5]).unwrap();
        assert_eq!(receiver.decrypt(&first).unwrap(), [1, 2, 3]);
        assert_eq!(receiver.decrypt(&second).unwrap(), [4, 5]);
        assert!(receiver.decrypt(&first).is_err());
    }

    #[test]
    fn packet_io_round_trips_and_rejects_invalid_types() {
        let mut bytes = Vec::new();
        write_packet(&mut bytes, PEER_INFO, &[9, 8, 7]).unwrap();
        let (kind, payload) = read_packet(&mut Cursor::new(bytes)).unwrap();
        assert_eq!(kind, PEER_INFO);
        assert_eq!(payload, [9, 8, 7]);
        assert!(write_packet(&mut Vec::new(), 99, &[1]).is_err());
    }
}
