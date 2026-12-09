use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use rand_core::OsRng;
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, IsCa, KeyPair, KeyUsagePurpose,
    SerialNumber, PKCS_RSA_SHA256,
};
use rsa::pkcs8::{DecodePrivateKey, EncodePrivateKey, LineEnding};
use rsa::traits::PublicKeyParts;
use rsa::{BigUint, RsaPrivateKey, RsaPublicKey};

const RSA_BITS: usize = 2048;
const RSA_WORDS: usize = RSA_BITS / 32;
const IDENTITY_DIR: &str = "MacMirror";
const PRIVATE_KEY_FILE: &str = "adbkey.pem";
const CERTIFICATE_FILE: &str = "adbcert.pem";
const PAIRED_DEVICE_FILE: &str = "paired-device-guid";
const ADB_KEY_COMMENT: &str = "macmirror@host";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalIdentity {
    pub private_key_pem: String,
    pub certificate_pem: String,
    pub adb_public_key: String,
}

impl LocalIdentity {
    pub fn load_or_create() -> io::Result<Self> {
        Self::load_or_create_at(&identity_directory()?)
    }

    pub fn load_paired_device_guid() -> io::Result<Option<String>> {
        load_paired_device_guid_at(&identity_directory()?)
    }

    pub fn save_paired_device_guid(guid: &str) -> io::Result<()> {
        save_paired_device_guid_at(&identity_directory()?, guid)
    }

    fn load_or_create_at(directory: &Path) -> io::Result<Self> {
        fs::create_dir_all(directory)?;
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;

        let key_path = directory.join(PRIVATE_KEY_FILE);
        let private_key_pem = if key_path.exists() {
            let contents = fs::read_to_string(&key_path)?;
            fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600))?;
            contents
        } else {
            let key = RsaPrivateKey::new(&mut OsRng, RSA_BITS).map_err(other_error)?;
            let pem = key
                .to_pkcs8_pem(LineEnding::LF)
                .map_err(other_error)?
                .to_string();
            write_private_file(&key_path, pem.as_bytes())?;
            pem
        };
        let private_key = RsaPrivateKey::from_pkcs8_pem(&private_key_pem).map_err(other_error)?;

        let certificate_path = directory.join(CERTIFICATE_FILE);
        let signing_key = KeyPair::from_pem_and_sign_algo(&private_key_pem, &PKCS_RSA_SHA256)
            .map_err(other_error)?;
        let certificate = adb_certificate_params()
            .self_signed(&signing_key)
            .map_err(other_error)?;
        let certificate_pem = certificate.pem();
        let existing_certificate = if certificate_path.exists() {
            fs::read_to_string(&certificate_path)?
        } else {
            String::new()
        };
        if existing_certificate != certificate_pem {
            write_private_file(&certificate_path, certificate_pem.as_bytes())?;
        }
        fs::set_permissions(&certificate_path, fs::Permissions::from_mode(0o600))?;

        let adb_public_key = encode_adb_public_key(&RsaPublicKey::from(&private_key));
        Ok(Self {
            private_key_pem,
            certificate_pem,
            adb_public_key,
        })
    }
}

fn identity_directory() -> io::Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is not set"))?;
    Ok(home.join("Library/Application Support").join(IDENTITY_DIR))
}

fn load_paired_device_guid_at(directory: &Path) -> io::Result<Option<String>> {
    let path = directory.join(PAIRED_DEVICE_FILE);
    let guid = match fs::read_to_string(path) {
        Ok(guid) => guid,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let guid = guid.trim().to_owned();
    validate_device_guid(&guid)?;
    Ok(Some(guid))
}

fn save_paired_device_guid_at(directory: &Path, guid: &str) -> io::Result<()> {
    validate_device_guid(guid)?;
    fs::create_dir_all(directory)?;
    fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
    write_private_file(&directory.join(PAIRED_DEVICE_FILE), guid.as_bytes())
}

fn validate_device_guid(guid: &str) -> io::Result<()> {
    if guid.is_empty() || guid.len() > 255 || guid.bytes().any(|byte| byte.is_ascii_control()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid paired ADB device GUID",
        ));
    }
    Ok(())
}

fn adb_certificate_params() -> CertificateParams {
    let mut distinguished_name = DistinguishedName::new();
    distinguished_name.push(DnType::CountryName, "US");
    distinguished_name.push(DnType::OrganizationName, "Android");
    distinguished_name.push(DnType::CommonName, "Adb");

    let mut params = CertificateParams::default();
    params.serial_number = Some(SerialNumber::from(1u64));
    params.distinguished_name = distinguished_name;
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    params
}

fn encode_adb_public_key(public_key: &RsaPublicKey) -> String {
    let modulus = public_key.n();
    let modulus_bytes = fixed_width_be(modulus, RSA_BITS / 8);
    let r_squared = (BigUint::from(1u8) << (RSA_BITS * 2)) % modulus;
    let r_squared_bytes = fixed_width_be(&r_squared, RSA_BITS / 8);

    let low_word = u32::from_be_bytes(
        modulus_bytes[RSA_BITS / 8 - 4..]
            .try_into()
            .expect("fixed-size modulus"),
    );
    let inverse = inverse_modulo_2_32(low_word).wrapping_neg();

    let mut encoded = Vec::with_capacity(4 + 4 + RSA_WORDS * 8 + 4);
    encoded.extend_from_slice(&(RSA_WORDS as u32).to_le_bytes());
    encoded.extend_from_slice(&inverse.to_le_bytes());
    append_little_endian_words(&mut encoded, &modulus_bytes);
    append_little_endian_words(&mut encoded, &r_squared_bytes);
    let exponent_bytes = public_key.e().to_bytes_be();
    let mut exponent = [0u8; 4];
    exponent[4 - exponent_bytes.len()..].copy_from_slice(&exponent_bytes);
    encoded.extend_from_slice(&u32::from_be_bytes(exponent).to_le_bytes());

    format!("{} {ADB_KEY_COMMENT}", STANDARD.encode(encoded))
}

fn fixed_width_be(number: &BigUint, width: usize) -> Vec<u8> {
    let bytes = number.to_bytes_be();
    let mut output = vec![0; width];
    output[width - bytes.len()..].copy_from_slice(&bytes);
    output
}

fn append_little_endian_words(output: &mut Vec<u8>, big_endian: &[u8]) {
    for word in big_endian.rchunks_exact(4) {
        output.extend_from_slice(
            &u32::from_be_bytes(word.try_into().expect("four-byte word")).to_le_bytes(),
        );
    }
}

fn inverse_modulo_2_32(value: u32) -> u32 {
    let mut inverse = 1u32;
    for _ in 0..5 {
        inverse = inverse.wrapping_mul(2u32.wrapping_sub(value.wrapping_mul(inverse)));
    }
    inverse
}

fn write_private_file(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut random = [0u8; 8];
    getrandom::getrandom(&mut random).map_err(other_error)?;
    let suffix: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    let temporary_path = path.with_extension(format!("tmp-{suffix}"));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary_path)?;
        file.write_all(contents)?;
        file.sync_all()?;
        fs::rename(&temporary_path, path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary_path);
    }
    result
}

fn other_error(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

#[cfg(test)]
mod tests {
    use super::{
        load_paired_device_guid_at, save_paired_device_guid_at, LocalIdentity, ADB_KEY_COMMENT,
        CERTIFICATE_FILE, PAIRED_DEVICE_FILE, PRIVATE_KEY_FILE,
    };
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    fn temporary_directory() -> PathBuf {
        let mut random = [0u8; 8];
        getrandom::getrandom(&mut random).unwrap();
        let suffix: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        std::env::temp_dir().join(format!("macmirror-identity-test-{suffix}"))
    }

    #[test]
    fn generates_and_reloads_persistent_identity() {
        let directory = temporary_directory();
        let first = LocalIdentity::load_or_create_at(&directory).unwrap();
        let second = LocalIdentity::load_or_create_at(&directory).unwrap();
        assert_eq!(first, second);
        assert_eq!(
            fs::metadata(directory.join(PRIVATE_KEY_FILE))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(directory.join(CERTIFICATE_FILE))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn adb_public_key_has_android_serialization_shape() {
        let directory = temporary_directory();
        let identity = LocalIdentity::load_or_create_at(&directory).unwrap();
        let (encoded, comment) = identity.adb_public_key.split_once(' ').unwrap();
        assert_eq!(comment, ADB_KEY_COMMENT);
        let bytes = STANDARD.decode(encoded).unwrap();
        assert_eq!(bytes.len(), 524);
        assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), 64);
        assert_eq!(
            u32::from_le_bytes(bytes[520..524].try_into().unwrap()),
            65_537
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn paired_device_guid_persists_with_private_permissions() {
        let directory = temporary_directory();
        assert_eq!(load_paired_device_guid_at(&directory).unwrap(), None);
        save_paired_device_guid_at(&directory, "device-guid-123").unwrap();
        assert_eq!(
            load_paired_device_guid_at(&directory).unwrap().as_deref(),
            Some("device-guid-123")
        );
        assert_eq!(
            fs::metadata(directory.join(PAIRED_DEVICE_FILE))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        fs::remove_dir_all(directory).unwrap();
    }
}
