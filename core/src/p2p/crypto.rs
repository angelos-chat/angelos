//! P2P cryptographic primitives (Appendix A): CSPRNG seed generation, RFC 8032 Ed25519
//! public-key derivation (cross-checked against `hyperdht`'s `DHT.keyPair`), HKDF-SHA256
//! invite derivations, strict base64url-nopad, and constant-time equality.

use ring::digest;
use ring::hkdf;
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{Ed25519KeyPair, KeyPair};
use zeroize::Zeroizing;

use crate::error::{HermesError, Result};

/// HKDF-SHA256 salt mandated by Appendix A.
pub const INVITE_HKDF_SALT: &[u8] = b"hermes-p2p-invite-v1";
pub const INVITE_INFO_KEYPAIR: &[u8] = b"keypair";
pub const INVITE_INFO_AUTH: &[u8] = b"auth";
pub const INVITE_INFO_ID: &[u8] = b"id";

/// Generate a 32-byte device seed from the OS CSPRNG (`ring::rand::SystemRandom`).
pub fn generate_seed() -> Result<Zeroizing<[u8; 32]>> {
    let rng = SystemRandom::new();
    let mut seed = Zeroizing::new([0u8; 32]);
    rng.fill(&mut seed[..]).map_err(|_| HermesError::Storage {
        message: "OS random number generator failed".into(),
    })?;
    Ok(seed)
}

/// Derive the 32-byte RFC 8032 Ed25519 public key from a 32-byte seed.
/// Matches `hyperdht` `DHT.keyPair(seed).publicKey` (libsodium `crypto_sign_seed_keypair`).
pub fn ed25519_public_key(seed: &[u8; 32]) -> Result<[u8; 32]> {
    let kp = Ed25519KeyPair::from_seed_unchecked(seed).map_err(|_| HermesError::Protocol {
        message: "Ed25519 key derivation failed".into(),
    })?;
    let mut out = [0u8; 32];
    out.copy_from_slice(kp.public_key().as_ref());
    Ok(out)
}

/// SHA-256 digest of `data`.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let d = digest::digest(&digest::SHA256, data);
    let mut out = [0u8; 32];
    out.copy_from_slice(d.as_ref());
    out
}

/// Helper `KeyType` for `ring::hkdf::Okm::fill` with arbitrary output length.
struct Len(usize);

impl hkdf::KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

/// HKDF-SHA256 extract + expand with `INVITE_HKDF_SALT`, `ikm = t`, and `info`.
pub fn hkdf_invite(t: &[u8; 32], info: &[u8], out: &mut [u8]) -> Result<()> {
    let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, INVITE_HKDF_SALT);
    let prk = salt.extract(t);
    let info_slices = [info];
    let okm = prk
        .expand(&info_slices, Len(out.len()))
        .map_err(|_| HermesError::Protocol {
            message: "HKDF expand failed".into(),
        })?;
    okm.fill(out).map_err(|_| HermesError::Protocol {
        message: "HKDF fill failed".into(),
    })?;
    Ok(())
}

/// Derived material from an invite's 32-byte secret `t` (Appendix A).
pub struct DerivedInviteKeys {
    pub listener_seed: Zeroizing<[u8; 32]>,
    pub listener_public_key: [u8; 32],
    pub auth: Zeroizing<[u8; 32]>,
    pub auth_sha256: [u8; 32],
    pub id: [u8; 16],
}

/// Derive invite listener keypair, auth secret, `sha256(auth)`, and 16-byte invite id from `t`.
pub fn derive_invite_keys(t: &[u8; 32]) -> Result<DerivedInviteKeys> {
    let mut listener_seed = Zeroizing::new([0u8; 32]);
    hkdf_invite(t, INVITE_INFO_KEYPAIR, &mut listener_seed[..])?;
    let listener_public_key = ed25519_public_key(&listener_seed)?;

    let mut auth = Zeroizing::new([0u8; 32]);
    hkdf_invite(t, INVITE_INFO_AUTH, &mut auth[..])?;
    let auth_sha256 = sha256(&auth[..]);

    let mut id = [0u8; 16];
    hkdf_invite(t, INVITE_INFO_ID, &mut id)?;

    Ok(DerivedInviteKeys {
        listener_seed,
        listener_public_key,
        auth,
        auth_sha256,
        id,
    })
}

/// Constant-time slice equality (no early exit on mismatch when lengths match).
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

/// Encode bytes as lowercase hex.
pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Decode strict lowercase hex of exact byte length `N`.
pub fn hex_decode_lower_fixed<const N: usize>(s: &str) -> Option<[u8; N]> {
    let bytes = s.as_bytes();
    if bytes.len() != N * 2 {
        return None;
    }
    let val = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            _ => None,
        }
    };
    let mut out = [0u8; N];
    for i in 0..N {
        let hi = val(bytes[i * 2])?;
        let lo = val(bytes[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

/// Format a 64-hex public key as a short human-readable fingerprint (`abcd1234…ef56`).
pub fn short_key_fingerprint(hex_key: &str) -> String {
    let s = hex_key.trim();
    let char_count = s.chars().count();
    if char_count <= 14 {
        return s.to_owned();
    }
    let prefix: String = s.chars().take(8).collect();
    let suffix: String = s.chars().skip(char_count - 4).collect();
    format!("{prefix}…{suffix}")
}

const B64URL_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Encode bytes as RFC 4648 §5 base64url without padding (`=`).
pub fn base64url_encode_nopad(input: &[u8]) -> String {
    let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
    let mut chunks = input.chunks_exact(3);
    for chunk in &mut chunks {
        let n = ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | (chunk[2] as u32);
        out.push(B64URL_ALPHABET[((n >> 18) & 0x3f) as usize] as char);
        out.push(B64URL_ALPHABET[((n >> 12) & 0x3f) as usize] as char);
        out.push(B64URL_ALPHABET[((n >> 6) & 0x3f) as usize] as char);
        out.push(B64URL_ALPHABET[(n & 0x3f) as usize] as char);
    }
    let rem = chunks.remainder();
    if rem.len() == 1 {
        let n = (rem[0] as u32) << 16;
        out.push(B64URL_ALPHABET[((n >> 18) & 0x3f) as usize] as char);
        out.push(B64URL_ALPHABET[((n >> 12) & 0x3f) as usize] as char);
    } else if rem.len() == 2 {
        let n = ((rem[0] as u32) << 16) | ((rem[1] as u32) << 8);
        out.push(B64URL_ALPHABET[((n >> 18) & 0x3f) as usize] as char);
        out.push(B64URL_ALPHABET[((n >> 12) & 0x3f) as usize] as char);
        out.push(B64URL_ALPHABET[((n >> 6) & 0x3f) as usize] as char);
    }
    out
}

/// Strict RFC 4648 §5 base64url decoder without padding.
/// Rejects padding `=`, non-alphabet characters, `len % 4 == 1`, and non-zero trailing bits.
pub fn base64url_decode_nopad(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.len() % 4 == 1 {
        return None;
    }
    let val = |c: u8| -> Option<u8> {
        match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'-' => Some(62),
            b'_' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity((bytes.len() * 3) / 4);
    let mut chunks = bytes.chunks_exact(4);
    for chunk in &mut chunks {
        let a = val(chunk[0])? as u32;
        let b = val(chunk[1])? as u32;
        let c = val(chunk[2])? as u32;
        let d = val(chunk[3])? as u32;
        let n = (a << 18) | (b << 12) | (c << 6) | d;
        out.push(((n >> 16) & 0xff) as u8);
        out.push(((n >> 8) & 0xff) as u8);
        out.push((n & 0xff) as u8);
    }
    let rem = chunks.remainder();
    if rem.len() == 2 {
        let a = val(rem[0])? as u32;
        let b = val(rem[1])? as u32;
        // Canonical check: low 4 bits of `b` must be zero.
        if (b & 0x0f) != 0 {
            return None;
        }
        out.push(((a << 2) | (b >> 4)) as u8);
    } else if rem.len() == 3 {
        let a = val(rem[0])? as u32;
        let b = val(rem[1])? as u32;
        let c = val(rem[2])? as u32;
        // Canonical check: low 2 bits of `c` must be zero.
        if (c & 0x03) != 0 {
            return None;
        }
        let n = (a << 18) | (b << 12) | (c << 6);
        out.push(((n >> 16) & 0xff) as u8);
        out.push(((n >> 8) & 0xff) as u8);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ed25519_matches_rfc8032_and_hyperdht_smoke_vector() {
        // RFC 8032 Section 7.1 Test Vector 1 (also checked in p2p-sidecar/server.mjs).
        let seed = hex_decode_lower_fixed::<32>(
            "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
        )
        .unwrap();
        let pubkey = ed25519_public_key(&seed).unwrap();
        assert_eq!(
            hex_encode(&pubkey),
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        );
    }

    #[test]
    fn base64url_nopad_roundtrip_and_strictness() {
        for len in 0..=40 {
            let data: Vec<u8> = (0..len).map(|i| (i * 37 + 13) as u8).collect();
            let enc = base64url_encode_nopad(&data);
            assert!(!enc.contains('='));
            assert!(!enc.contains('+'));
            assert!(!enc.contains('/'));
            assert_eq!(base64url_decode_nopad(&enc).unwrap(), data);
        }
        // Reject padding, non-canonical trailing bits, and invalid length.
        assert!(base64url_decode_nopad("AA==").is_none());
        assert!(base64url_decode_nopad("A").is_none());
        assert!(base64url_decode_nopad("AB").is_none()); // 'B' = 1 -> low 4 bits non-zero
        assert!(base64url_decode_nopad("AAB").is_none()); // 'B' = 1 -> low 2 bits non-zero
    }

    #[test]
    fn short_key_fingerprint_is_char_safe_on_multibyte_utf8() {
        assert_eq!(short_key_fingerprint("a🎉🎉🎉🎉"), "a🎉🎉🎉🎉");
        let long_emoji = "a🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉🎉z";
        assert_eq!(short_key_fingerprint(long_emoji), "a🎉🎉🎉🎉🎉🎉🎉…🎉🎉🎉z");
        let hex = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
        assert_eq!(short_key_fingerprint(hex), "d75a9801…511a");
    }
}
