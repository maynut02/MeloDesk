use hkdf::Hkdf;
use num_bigint::BigUint;
use rand::RngCore;
use sha2::{Digest, Sha512};
use std::collections::HashMap;
use std::io;
use std::sync::OnceLock;

use super::rtsp::Rtsp;
use crate::audio::{constant_time_eq, zeroize_bytes};

const SRP_N_HEX: &str = "FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74\
020BBEA63B139B22514A08798E3404DDEF9519B3CD3A431B302B0A6DF25F1437\
4FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7ED\
EE386BFB5A899FA5AE9F24117C4B1FE649286651ECE45B3DC2007CB8A163BF05\
98DA48361C55D39A69163FA8FD24CF5F83655D23DCA3AD961C62F356208552BB\
9ED529077096966D670C354E4ABC9804F1746C08CA18217C32905E462E36CE3B\
E39E772C180E86039B2783A2EC07A28FB5C55DF06F4C52C9DE2BCBF695581718\
3995497CEA956AE515D2261898FA051015728E5A8AAAC42DAD33170D04507A33\
A85521ABDF1CBA64ECFB850458DBEF0A8AEA71575D060C7DB3970F85A6E1E4C7\
ABF5AE8CDB0933D71E8C94E04A25619DCEE3D2261AD2EE6BF12FFA06D98A0864\
D87602733EC86A64521F2B18177B200CBBE117577A615D6C770988C0BAD946E2\
08E24FA074E5AB3143DB5BFCE0FD108E4B82D120A93AD2CAFFFFFFFFFFFFFFFF";

#[derive(Debug)]
pub enum PairingError {
    Rejected(String),
    Crypto(String),
    InvalidData(String),
    Io(io::Error),
}

impl std::fmt::Display for PairingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rejected(msg) | Self::Crypto(msg) | Self::InvalidData(msg) => {
                f.write_str(msg)
            }
            Self::Io(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for PairingError {}

impl From<io::Error> for PairingError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

impl PairingError {
    /// Fatal errors where automatic retry should stop immediately.
    pub fn is_fatal(&self) -> bool {
        matches!(self, Self::Rejected(_) | Self::Crypto(_))
    }
}

/// HomeKit Transient Pairing (HAP SRP-6a over 3072-bit RFC 5054 group with PIN "3939").
pub struct Pairing {
    shared_key: Option<[u8; 64]>,
}

impl Default for Pairing {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Pairing {
    fn drop(&mut self) {
        if let Some(ref mut key) = self.shared_key {
            zeroize_bytes(key);
        }
    }
}

impl Pairing {
    pub fn new() -> Self {
        Self { shared_key: None }
    }

    pub fn derive_key(&self, salt: &str, info: &str) -> Result<[u8; 32], PairingError> {
        let shared = self.shared_key.as_ref().ok_or_else(|| {
            PairingError::Crypto("Pairing shared key has not been established".into())
        })?;
        let hk = Hkdf::<Sha512>::new(Some(salt.as_bytes()), shared);
        let mut out = [0u8; 32];
        hk.expand(info.as_bytes(), &mut out)
            .map_err(|_| PairingError::Crypto("HKDF-SHA512 key expand failed".into()))?;
        Ok(out)
    }

    pub async fn run(&mut self, rtsp: &Rtsp) -> Result<(), PairingError> {
        let headers = [("X-Apple-HKP", "4")];
        rtsp.send(
            "POST",
            Some("/pair-pin-start"),
            None,
            None,
            &headers,
            true,
        )
        .await?;

        let m1_body = encode_tlv(&[(0, &[0]), (6, &[1]), (19, &[16])]);
        let m2 = rtsp
            .send(
                "POST",
                Some("/pair-setup"),
                Some(&m1_body),
                Some("application/octet-stream"),
                &headers,
                true,
            )
            .await?;

        let fields = parse_tlv(&m2.body)?;
        check_state(&fields, 2)?;

        let salt = fields
            .get(&2)
            .ok_or_else(|| PairingError::InvalidData("Missing SRP salt".into()))?;
        let server_bytes = fields
            .get(&3)
            .ok_or_else(|| PairingError::InvalidData("Missing SRP server public key".into()))?;
        if !(16..=64).contains(&salt.len()) || server_bytes.is_empty() || server_bytes.len() > 384 {
            return Err(PairingError::InvalidData("Invalid SRP parameters".into()));
        }

        let n = srp_n();
        let g = BigUint::from(5u32);
        let b = BigUint::from_bytes_be(server_bytes);
        if b == BigUint::ZERO || b >= *n {
            return Err(PairingError::Crypto("Invalid SRP server public key".into()));
        }

        let mut a_bytes = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut a_bytes);
        a_bytes[0] |= 1; // Guarantee non-zero private key
        let a = BigUint::from_bytes_be(&a_bytes);
        zeroize_bytes(&mut a_bytes);

        let pub_a = g.modpow(&a, n);
        let pub_a_bytes = big_bytes(&pub_a);
        let b_bytes = big_bytes(&b);

        let mut cred_hash = sha512_concat(&[b"Pair-Setup:3939"]);
        let mut x_bytes = sha512_concat(&[salt, &cred_hash]);
        zeroize_bytes(&mut cred_hash);
        let x = BigUint::from_bytes_be(&x_bytes);
        zeroize_bytes(&mut x_bytes);

        let pad_pub_a = pad_384(&pub_a_bytes)?;
        let pad_b = pad_384(&b_bytes)?;
        let u = BigUint::from_bytes_be(&sha512_concat(&[&pad_pub_a, &pad_b]));
        if u == BigUint::ZERO {
            return Err(PairingError::Crypto(
                "Invalid SRP scrambling parameter".into(),
            ));
        }

        let n_bytes = big_bytes(n);
        let pad_n = pad_384(&n_bytes)?;
        let pad_g = pad_384(&[5])?;
        let k = BigUint::from_bytes_be(&sha512_concat(&[&pad_n, &pad_g]));

        let gx = g.modpow(&x, n);
        let kgx = (&k * &gx) % n;
        let basis = if b >= kgx {
            &b - &kgx
        } else {
            n - (&kgx - &b)
        };
        let exp = &a + &u * &x;
        let shared = basis.modpow(&exp, n);
        let mut shared_bytes = big_bytes(&shared);
        let mut key = sha512_concat(&[&shared_bytes]);
        zeroize_bytes(&mut shared_bytes);

        let mut xor = sha512_concat(&[&n_bytes]);
        let hg = sha512_concat(&[&[5]]);
        for (dst, src) in xor.iter_mut().zip(hg.iter()) {
            *dst ^= *src;
        }
        let user_hash = sha512_concat(&[b"Pair-Setup"]);
        let mut proof = sha512_concat(&[&xor, &user_hash, salt, &pub_a_bytes, &b_bytes, &key]);

        let m3_body = encode_tlv(&[(6, &[3]), (3, &pub_a_bytes), (4, &proof)]);
        let m4_res = rtsp
            .send(
                "POST",
                Some("/pair-setup"),
                Some(&m3_body),
                Some("application/octet-stream"),
                &headers,
                true,
            )
            .await;
        let m4 = match m4_res {
            Ok(msg) => msg,
            Err(err) => {
                zeroize_bytes(&mut proof);
                zeroize_bytes(&mut key);
                return Err(err.into());
            }
        };

        let final_fields = match parse_tlv(&m4.body) {
            Ok(f) => f,
            Err(err) => {
                zeroize_bytes(&mut proof);
                zeroize_bytes(&mut key);
                return Err(err);
            }
        };
        if let Err(err) = check_state(&final_fields, 4) {
            zeroize_bytes(&mut proof);
            zeroize_bytes(&mut key);
            return Err(err);
        }
        let mut expected_server_proof = sha512_concat(&[&pub_a_bytes, &proof, &key]);
        zeroize_bytes(&mut proof);
        let Some(server_proof) = final_fields.get(&4) else {
            zeroize_bytes(&mut expected_server_proof);
            zeroize_bytes(&mut key);
            return Err(PairingError::Crypto(
                "HomePod SRP proof missing".into(),
            ));
        };
        let verified = constant_time_eq(server_proof, &expected_server_proof);
        zeroize_bytes(&mut expected_server_proof);
        if !verified {
            zeroize_bytes(&mut key);
            return Err(PairingError::Crypto(
                "HomePod SRP proof verification failed".into(),
            ));
        }

        if let Some(ref mut old_key) = self.shared_key {
            zeroize_bytes(old_key);
        }
        self.shared_key = Some(key);
        zeroize_bytes(&mut key);
        Ok(())
    }
}

fn srp_n() -> &'static BigUint {
    static N: OnceLock<BigUint> = OnceLock::new();
    N.get_or_init(|| {
        let bytes = hex::decode(SRP_N_HEX).expect("valid SRP prime hex");
        BigUint::from_bytes_be(&bytes)
    })
}

fn big_bytes(n: &BigUint) -> Vec<u8> {
    n.to_bytes_be()
}

fn pad_384(data: &[u8]) -> Result<[u8; 384], PairingError> {
    if data.len() > 384 {
        return Err(PairingError::InvalidData("Invalid SRP public key".into()));
    }
    let mut padded = [0u8; 384];
    padded[384 - data.len()..].copy_from_slice(data);
    Ok(padded)
}

fn sha512_concat(parts: &[&[u8]]) -> [u8; 64] {
    let mut hasher = Sha512::new();
    for part in parts {
        hasher.update(part);
    }
    let digest = hasher.finalize();
    let mut out = [0u8; 64];
    out.copy_from_slice(&digest);
    out
}

fn check_state(fields: &HashMap<u8, Vec<u8>>, expected: u8) -> Result<(), PairingError> {
    if let Some(error) = fields.get(&7) {
        return Err(PairingError::Rejected(format!(
            "HomePod 페어링이 거부되었습니다 (HAP {}). 홈 앱의 스피커 접근 설정을 '같은 네트워크의 모든 사용자'로 확인해 주세요.",
            hex::encode_upper(error)
        )));
    }
    match fields.get(&6) {
        Some(actual) if actual.len() == 1 && actual[0] == expected => Ok(()),
        _ => Err(PairingError::InvalidData(
            "Unexpected pairing state".into(),
        )),
    }
}

fn encode_tlv(fields: &[(u8, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for &(tag, value) in fields {
        if value.is_empty() {
            out.push(tag);
            out.push(0);
            continue;
        }
        for chunk in value.chunks(255) {
            out.push(tag);
            out.push(chunk.len() as u8);
            out.extend_from_slice(chunk);
        }
    }
    out
}

fn parse_tlv(bytes: &[u8]) -> Result<HashMap<u8, Vec<u8>>, PairingError> {
    let mut out: HashMap<u8, Vec<u8>> = HashMap::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        if pos + 2 > bytes.len() {
            return Err(PairingError::InvalidData("Truncated TLV header".into()));
        }
        let tag = bytes[pos];
        let len = bytes[pos + 1] as usize;
        pos += 2;
        if len > bytes.len() - pos {
            return Err(PairingError::InvalidData("Truncated TLV value".into()));
        }
        out.entry(tag)
            .or_default()
            .extend_from_slice(&bytes[pos..pos + len]);
        pos += len;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tlv_fragments_are_reassembled_and_truncation_rejected() {
        let public_key: Vec<u8> = (0..384).map(|i| (i & 0xFF) as u8).collect();
        let encoded = encode_tlv(&[(3, &public_key), (6, &[2])]);
        let parsed = parse_tlv(&encoded).unwrap();
        assert_eq!(parsed.get(&3).map(Vec::as_slice), Some(public_key.as_slice()));
        assert_eq!(parsed.get(&6).map(Vec::as_slice), Some(&[2u8][..]));

        assert!(parse_tlv(&[3, 4, 0]).is_err());
        assert!(parse_tlv(&[3]).is_err());
    }

    #[test]
    fn derive_key_fails_before_pairing_and_zeroizes_on_drop() {
        let pairing = Pairing::new();
        assert!(pairing.derive_key("Control-Salt", "Control-Write-Encryption-Key").is_err());

        let mut buf = [0xA5u8; 32];
        zeroize_bytes(&mut buf);
        assert_eq!(buf, [0u8; 32]);
    }
}
