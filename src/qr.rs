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
        // Android recognizes QR-code ADB pairing only for Studio-style
        // instance names. A different prefix is treated as a Wi-Fi SSID.
        let service_name = format!("studio-{}", random_token(10));
        let password = random_token(12);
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

fn random_token(len: usize) -> String {
    const ALPHABET: &[u8; 62] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut token = String::with_capacity(len);
    while token.len() < len {
        let mut byte = [0u8; 1];
        getrandom::getrandom(&mut byte).expect("OS entropy unavailable");
        // 248 is the largest multiple of 62 below 256, avoiding modulo bias.
        if byte[0] < 248 {
            token.push(ALPHABET[(byte[0] % 62) as usize] as char);
        }
    }
    token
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
        assert!(session.service_name.starts_with("studio-"));
        assert_eq!(session.service_name.len(), "studio-".len() + 10);
        assert_eq!(session.password.len(), 12);
        assert!(session
            .password
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric()));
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
