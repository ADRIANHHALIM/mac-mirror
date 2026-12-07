use qrcode::{Color, QrCode};

pub struct PairingSession {
    pub service_name: String,
    pub password: String,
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
    let mut buf = vec![0u8; len];
    getrandom::getrandom(&mut buf).expect("OS entropy unavailable");
    buf.into_iter()
        .map(|b| (b'0' + (b % 10)) as char)
        .collect()
}