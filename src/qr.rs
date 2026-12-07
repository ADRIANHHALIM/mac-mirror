use qrcode::{Color, QrCode};

pub struct PairingSession {
    pub service_name: String,
    pub password: String,
    pub payload: String,
    pub matrix: Vec<bool>,
    pub size: usize,
}

impl PairingSession {
    pub fn generate() -> Self {
        let suffix = random_hex(4);
        let service_name = format!("MacMirror-{suffix}");
        let password = random_digits(6);
        let payload = format!("WIFI:T:ADB;S:{service_name};P:{password};;");

        let code = QrCode::new(payload.as_bytes()).expect("failed to encode QR payload");
        let size = code.width();
        let mut matrix = Vec::with_capacity(size * size);

        for y in 0..size {
            for x in 0..size {
                matrix.push(code[(x, y)] == Color::Dark);
            }
        }

        Self {
            service_name,
            password,
            payload,
            matrix,
            size,
        }
    }
}

fn random_hex(bytes_len: usize) -> String {
    let mut buf = vec![0u8; bytes_len];
    getrandom::getrandom(&mut buf).expect("OS entropy unavailable");
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

fn random_digits(len: usize) -> String {
    let mut digits = String::with_capacity(len);
    while digits.len() < len {
        let mut byte = [0u8; 1];
        getrandom::getrandom(&mut byte).expect("OS entropy unavailable");
        if byte[0] < 250 {
            digits.push((b'0' + byte[0] % 10) as char);
        }
    }
    digits
}

#[cfg(test)]
mod tests {
    use super::PairingSession;

    #[test]
    fn payload_uses_android_adb_wifi_schema() {
        let session = PairingSession::generate();
        assert_eq!(
            session.payload,
            format!(
                "WIFI:T:ADB;S:{};P:{};;",
                session.service_name, session.password
            )
        );
        assert!(session.service_name.starts_with("MacMirror-"));
        assert_eq!(session.service_name.len(), "MacMirror-".len() + 8);
        assert_eq!(session.password.len(), 6);
        assert!(session.password.bytes().all(|digit| digit.is_ascii_digit()));
    }

    #[test]
    fn generated_sessions_use_random_values() {
        let first = PairingSession::generate();
        let second = PairingSession::generate();
        assert_ne!(first.service_name, second.service_name);
        assert_ne!(first.password, second.password);
    }

    #[test]
    fn matrix_dimensions_match_module_count() {
        let session = PairingSession::generate();
        assert!(session.size > 0);
        assert_eq!(session.matrix.len(), session.size * session.size);
    }
}
