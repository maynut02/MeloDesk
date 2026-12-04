use hkdf::Hkdf;
use num_bigint::BigUint;
use rand::RngCore;
use sha2::{Digest, Sha512};
use std::collections::HashMap;
use std::io;
use std::sync::OnceLock;

use super::rtsp::Rtsp;
use super::{ZeroizingBytes, ZeroizingKey, ZeroizingVec};
use crate::audio::constant_time_eq;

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
    shared_key: Option<ZeroizingBytes<64>>,
}

impl Default for Pairing {
    fn default() -> Self {
        Self::new()
    }
}

impl Pairing {
    pub fn new() -> Self {
        Self { shared_key: None }
    }

    pub fn derive_key(&self, salt: &str, info: &str) -> Result<ZeroizingKey, PairingError> {
        let shared = self.shared_key.as_ref().ok_or_else(|| {
            PairingError::Crypto("Pairing shared key has not been established".into())
        })?;
        let hk = Hkdf::<Sha512>::new(Some(salt.as_bytes()), &**shared);
        let mut out = ZeroizingKey([0u8; 32]);
        hk.expand(info.as_bytes(), &mut *out)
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
        let b = BigUint::from_bytes_be(server_bytes);
        if b == BigUint::ZERO || b >= *n {
            return Err(PairingError::Crypto("Invalid SRP server public key".into()));
        }

        let mut a_bytes = ZeroizingKey([0u8; 32]);
        rand::thread_rng().fill_bytes(&mut *a_bytes);
        a_bytes[0] |= 1; // Guarantee non-zero private key
        let a = BigUint::from_bytes_be(&*a_bytes);
        drop(a_bytes);

        let (pub_a_bytes, b_bytes, key) = compute_srp_session_key(n, salt, &b, &a)?;

        let n_bytes = big_bytes(n);
        let mut xor = sha512_concat(&[&n_bytes]);
        let hg = sha512_concat(&[&[5]]);
        for (dst, src) in xor.iter_mut().zip(hg.iter()) {
            *dst ^= *src;
        }
        let user_hash = sha512_concat(&[b"Pair-Setup"]);
        let proof = ZeroizingBytes(sha512_concat(&[
            &xor,
            &user_hash,
            salt,
            &pub_a_bytes,
            &b_bytes,
            &*key,
        ]));

        let m3_body = encode_tlv(&[(6, &[3]), (3, &pub_a_bytes), (4, &*proof)]);
        let m4 = rtsp
            .send(
                "POST",
                Some("/pair-setup"),
                Some(&m3_body),
                Some("application/octet-stream"),
                &headers,
                true,
            )
            .await?;

        let final_fields = parse_tlv(&m4.body)?;
        check_state(&final_fields, 4)?;
        let expected_server_proof =
            ZeroizingBytes(sha512_concat(&[&pub_a_bytes, &*proof, &*key]));
        drop(proof);
        let Some(server_proof) = final_fields.get(&4) else {
            return Err(PairingError::Crypto(
                "HomePod SRP proof missing".into(),
            ));
        };
        if !constant_time_eq(server_proof, &*expected_server_proof) {
            return Err(PairingError::Crypto(
                "HomePod SRP proof verification failed".into(),
            ));
        }
        drop(expected_server_proof);

        self.shared_key = Some(key);
        Ok(())
    }
}

fn compute_srp_session_key(
    n: &BigUint,
    salt: &[u8],
    b: &BigUint,
    a: &BigUint,
) -> Result<(Vec<u8>, Vec<u8>, ZeroizingBytes<64>), PairingError> {
    let g = BigUint::from(5u32);
    let pub_a = g.modpow(a, n);
    let pub_a_bytes = big_bytes(&pub_a);
    let b_bytes = big_bytes(b);

    let cred_hash = ZeroizingBytes(sha512_concat(&[b"Pair-Setup:3939"]));
    let x_bytes = ZeroizingBytes(sha512_concat(&[salt, &*cred_hash]));
    drop(cred_hash);
    let x = BigUint::from_bytes_be(&*x_bytes);
    drop(x_bytes);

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
    let basis = if b >= &kgx {
        b - &kgx
    } else {
        n - (&kgx - b)
    };
    if basis == BigUint::ZERO {
        return Err(PairingError::Crypto("Invalid SRP basis".into()));
    }
    let exp = a + &u * &x;
    let shared = basis.modpow(&exp, n);
    if shared == BigUint::ZERO {
        return Err(PairingError::Crypto("Invalid SRP shared secret".into()));
    }
    let shared_bytes = ZeroizingVec(big_bytes(&shared));
    let key = ZeroizingBytes(sha512_concat(&[&*shared_bytes]));
    Ok((pub_a_bytes, b_bytes, key))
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
    let mut prev_tag: Option<u8> = None;
    let mut prev_len: usize = 0;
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
        // HAP TLV8 separator (0xFF) MUST have zero length and terminates any prior fragmentation.
        if tag == 0xFF {
            if len != 0 {
                return Err(PairingError::InvalidData(
                    "Invalid TLV separator length".into(),
                ));
            }
            prev_tag = None;
            prev_len = 0;
            continue;
        }
        let slice = &bytes[pos..pos + len];
        if let Some(existing) = out.get_mut(&tag) {
            if prev_tag == Some(tag) && prev_len == 255 {
                existing.extend_from_slice(slice);
            } else {
                return Err(PairingError::InvalidData(
                    "Duplicate or non-contiguous TLV tag".into(),
                ));
            }
        } else {
            out.insert(tag, slice.to_vec());
        }
        prev_tag = Some(tag);
        prev_len = len;
        pos += len;
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod prop_bridge {
    use super::*;

    pub(crate) fn encode_tlv(fields: &[(u8, &[u8])]) -> Vec<u8> {
        super::encode_tlv(fields)
    }

    pub(crate) fn parse_tlv(bytes: &[u8]) -> Result<HashMap<u8, Vec<u8>>, String> {
        super::parse_tlv(bytes).map_err(|e| e.to_string())
    }

    pub(crate) fn derive_key_before_pair_fails(salt: &str, info: &str) -> bool {
        let p = Pairing::new();
        p.derive_key(salt, info).is_err()
    }

    /// AP-06: Computes the adversarial peer pubkey `B = (k * g^x) mod N` for arbitrary `salt`
    /// and verifies `compute_srp_session_key` rejects it (zero basis / zero shared secret),
    /// while accepting a legitimate server pubkey `B = (k*g^x + g^b) mod N` and depending on `a`.
    pub(crate) fn test_srp_zero_basis_rejection_and_secret_dependence(
        salt: &[u8],
        a1_bytes: &[u8; 32],
        a2_bytes: &[u8; 32],
        b_priv_bytes: &[u8; 32],
    ) -> Result<(), String> {
        let n = srp_n();
        let g = BigUint::from(5u32);
        let cred = sha512_concat(&[b"Pair-Setup:3939"]);
        let x = BigUint::from_bytes_be(&sha512_concat(&[salt, &cred]));
        let n_bytes = big_bytes(n);
        let pad_n = pad_384(&n_bytes).map_err(|e| e.to_string())?;
        let pad_g = pad_384(&[5]).map_err(|e| e.to_string())?;
        let k = BigUint::from_bytes_be(&sha512_concat(&[&pad_n, &pad_g]));
        let gx = g.modpow(&x, n);
        let kgx = (&k * &gx) % n;

        let mut a1_b = *a1_bytes;
        a1_b[0] |= 1;
        let a1 = BigUint::from_bytes_be(&a1_b);
        let mut a2_b = *a2_bytes;
        a2_b[0] |= 1;
        let a2 = BigUint::from_bytes_be(&a2_b);

        // Degenerate B = k * g^x mod N -> basis == 0 -> MUST be rejected!
        if compute_srp_session_key(n, salt, &kgx, &a1).is_ok() {
            return Err("AP-06: SRP accepted degenerate B = k*g^x mod N (basis=0)".into());
        }
        // Legitimate B = (k*g^x + g^b_priv) mod N -> MUST succeed and yield distinct keys for distinct a1 != a2.
        let mut bp = *b_priv_bytes;
        bp[0] |= 1;
        let b_legit = (&kgx + g.modpow(&BigUint::from_bytes_be(&bp), n)) % n;
        if b_legit != BigUint::ZERO && b_legit != kgx {
            let (_, _, k1) =
                compute_srp_session_key(n, salt, &b_legit, &a1).map_err(|e| e.to_string())?;
            let (_, _, k2) =
                compute_srp_session_key(n, salt, &b_legit, &a2).map_err(|e| e.to_string())?;
            if a1 != a2 && *k1 == *k2 {
                return Err("AP-06: SRP session key K did not depend on client secret a".into());
            }
        }
        Ok(())
    }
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
        crate::audio::zeroize_bytes(&mut buf);
        assert_eq!(buf, [0u8; 32]);
    }

    #[test]
    fn ap05_tlv_rejects_interleaved_duplicate_short_fragments_and_bad_separators() {
        // Interleaved tags: [3, 2, AA, BB, 6, 1, 2, 3, 2, CC, DD]
        assert!(parse_tlv(&[3, 2, 0xAA, 0xBB, 6, 1, 2, 3, 2, 0xCC, 0xDD]).is_err());
        // Duplicate empty state tags: [6, 0, 6, 1, 2, 6, 0]
        assert!(parse_tlv(&[6, 0, 6, 1, 2, 6, 0]).is_err());
        // Short consecutive fragments (prev_len < 255)
        let mut short_frag = vec![2, 8];
        short_frag.extend_from_slice(&[1u8; 8]);
        short_frag.extend_from_slice(&[2, 8]);
        short_frag.extend_from_slice(&[2u8; 8]);
        assert!(parse_tlv(&short_frag).is_err());
        // Invalid non-zero 0xFF separator
        assert!(parse_tlv(&[0xFF, 1, 0]).is_err());
        // Valid 0xFF separator resets fragmentation (cannot merge across 0xFF)
        let mut sep_ok = vec![6, 1, 2, 0xFF, 0, 2, 1, 0x99];
        let parsed = parse_tlv(&sep_ok).unwrap();
        assert_eq!(parsed.get(&6).map(Vec::as_slice), Some(&[2u8][..]));
        assert_eq!(parsed.get(&2).map(Vec::as_slice), Some(&[0x99u8][..]));
        assert!(!parsed.contains_key(&0xFF));
        // 255-byte chunk followed by 0xFF separator then same tag must reject
        sep_ok.clear();
        sep_ok.push(3);
        sep_ok.push(255);
        sep_ok.extend_from_slice(&[0xAB; 255]);
        sep_ok.extend_from_slice(&[0xFF, 0, 3, 1, 0xCD]);
        assert!(parse_tlv(&sep_ok).is_err());
    }

    #[test]
    fn ap06_srp_rejects_degenerate_zero_basis_server_pubkey() {
        let n = srp_n();
        let g = BigUint::from(5u32);
        let salt = [0x42u8; 16];
        let cred_hash = sha512_concat(&[b"Pair-Setup:3939"]);
        let x = BigUint::from_bytes_be(&sha512_concat(&[&salt, &cred_hash]));
        let pad_n = pad_384(&big_bytes(n)).unwrap();
        let pad_g = pad_384(&[5]).unwrap();
        let k = BigUint::from_bytes_be(&sha512_concat(&[&pad_n, &pad_g]));
        let degenerate_b = (&k * g.modpow(&x, n)) % n;
        assert!(degenerate_b > BigUint::ZERO && degenerate_b < *n);

        let a1 = BigUint::from_bytes_be(&[0x11u8; 32]);
        let err = compute_srp_session_key(n, &salt, &degenerate_b, &a1);
        assert!(
            matches!(err, Err(PairingError::Crypto(_))),
            "B = (k*g^x) mod N yields S=0 and must be rejected as Crypto error"
        );

        // Non-degenerate B succeeds and depends on client secret `a`.
        let server_priv = BigUint::from_bytes_be(&[0x33u8; 32]);
        let honest_b = (&degenerate_b + g.modpow(&server_priv, n)) % n;
        let a2 = BigUint::from_bytes_be(&[0x22u8; 32]);
        let (_, _, k1) = compute_srp_session_key(n, &salt, &honest_b, &a1).unwrap();
        let (_, _, k2) = compute_srp_session_key(n, &salt, &honest_b, &a2).unwrap();
        assert_ne!(&*k1, &*k2);
    }
}
