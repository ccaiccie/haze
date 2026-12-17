use std::time::{SystemTime, UNIX_EPOCH};

use ring::digest;
use ring::rand::SecureRandom;
use ring::signature::{ED25519, Ed25519KeyPair, UnparsedPublicKey};

pub const SIGNED_BYTES_VERSION: u8 = 1;

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

pub fn body_hash(body: &[u8]) -> digest::Digest {
    digest::digest(&digest::SHA512, body)
}

pub fn signed_bytes(method: &str, path: &str, timestamp: i64, nonce: &str, body: &[u8]) -> Vec<u8> {
    let hash = body_hash(body);
    let mut out = Vec::with_capacity(40 + nonce.len() + hash.as_ref().len());
    out.push(SIGNED_BYTES_VERSION);
    out.extend_from_slice(method.as_bytes());
    out.push(b' ');
    out.extend_from_slice(path.as_bytes());
    out.push(b' ');
    out.extend_from_slice(&timestamp.to_be_bytes());
    out.push(b' ');
    out.extend_from_slice(nonce.as_bytes());
    out.extend_from_slice(hash.as_ref());
    out
}

pub fn verify(
    public_key: &[u8],
    method: &str,
    path: &str,
    timestamp: i64,
    nonce: &str,
    body: &[u8],
    signature: &[u8],
) -> Result<(), String> {
    let bytes = signed_bytes(method, path, timestamp, nonce, body);
    UnparsedPublicKey::new(&ED25519, public_key)
        .verify(&bytes, signature)
        .map_err(|_| "the signature does not match the agent's public key".to_string())
}

pub fn sign(
    pair: &Ed25519KeyPair,
    method: &str,
    path: &str,
    timestamp: i64,
    nonce: &str,
    body: &[u8],
) -> Vec<u8> {
    pair.sign(&signed_bytes(method, path, timestamp, nonce, body))
        .as_ref()
        .to_vec()
}

pub fn generate_key_pair() -> Ed25519KeyPair {
    let mut seed = [0u8; 32];
    ring::rand::SystemRandom::new()
        .fill(&mut seed)
        .expect("the system random source");
    Ed25519KeyPair::from_seed_unchecked(&seed).expect("an Ed25519 seed is 32 bytes")
}

pub fn fingerprint(public_key: &[u8]) -> String {
    let hash = digest::digest(&ring::digest::SHA256, public_key);
    hash.as_ref()
        .iter()
        .take(FINGERPRINT_BYTES)
        .map(|b| format!("{b:02x}"))
        .collect()
}

const FINGERPRINT_BYTES: usize = 8;

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity((bytes.len().div_ceil(3)) * 4);
    for group in bytes.chunks(3) {
        let value = group
            .iter()
            .fold(0u32, |acc, b| (acc << 8) | *b as u32)
            << (8 * (3 - group.len()));
        for i in (0..4).rev() {
            out.push(ALPHABET[((value >> (6 * i)) & 0x3f) as usize] as char);
        }
    }
    let pad = (3 - bytes.len() % 3) % 3;
    out.truncate(out.len() - pad);
    for _ in 0..pad {
        out.push('=');
    }
    out
}

pub fn base64_decode(text: &str) -> Result<Vec<u8>, String> {
    let table = |c: u8| -> Option<u8> {
        match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return Err("the base64 length is not a multiple of four".into());
    }
    let padding = bytes.iter().rev().take_while(|&&c| c == b'=').count();
    if padding > 2 {
        return Err("the base64 has more than two padding characters".into());
    }
    let mut out = vec![0u8; bytes.len() / 4 * 3 - padding];
    let mut at = 0;
    for group in bytes.chunks(4) {
        let pad = group.iter().rev().take_while(|&&c| c == b'=').count();
        let digits: Vec<u8> = group[..4 - pad]
            .iter()
            .map(|&c| table(c).ok_or_else(|| format!("`{}` is not base64", c as char)))
            .collect::<Result<_, _>>()?;
        let value = digits.iter().fold(0u32, |acc, d| (acc << 6) | *d as u32) << (6 * pad);
        for i in 0..3 - pad {
            out[at + i] = (value >> (8 * (2 - i))) as u8;
        }
        at += 3 - pad;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::KeyPair;

    fn pair(seed: u8) -> Ed25519KeyPair {
        Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap()
    }

    #[test]
    fn a_signed_request_verifies_and_a_changed_one_does_not() {
        let agent = pair(7);
        let key = agent.public_key().as_ref();
        let sign = |m, p, t, n, b| agent.sign(&signed_bytes(m, p, t, n, b)).as_ref().to_vec();
        let good = sign("POST", "/agent/v1/steps", 1_700_000_000_000, "abc123", b"{\"n\":1}");
        verify(
            key,
            "POST",
            "/agent/v1/steps",
            1_700_000_000_000,
            "abc123",
            b"{\"n\":1}",
            &good,
        )
        .expect("a valid signature");
        for (method, path, timestamp, nonce, body) in [
            (
                "GET",
                "/agent/v1/steps",
                1_700_000_000_000,
                "abc123",
                &b"{\"n\":1}"[..],
            ),
            (
                "POST",
                "/agent/v1/assignment",
                1_700_000_000_000,
                "abc123",
                &b"{\"n\":1}"[..],
            ),
            (
                "POST",
                "/agent/v1/steps",
                1_700_000_000_001,
                "abc123",
                &b"{\"n\":1}"[..],
            ),
            (
                "POST",
                "/agent/v1/steps",
                1_700_000_000_000,
                "abc124",
                &b"{\"n\":1}"[..],
            ),
            (
                "POST",
                "/agent/v1/steps",
                1_700_000_000_000,
                "abc123",
                &b"{\"n\":2}"[..],
            ),
        ] {
            assert!(verify(key, method, path, timestamp, nonce, body, &good).is_err());
        }
        let other = pair(8);
        assert!(verify(
            other.public_key().as_ref(),
            "POST",
            "/agent/v1/steps",
            1_700_000_000_000,
            "abc123",
            b"{\"n\":1}",
            &good
        )
        .is_err());
    }

    #[test]
    fn a_generated_key_is_usable() {
        let pair = generate_key_pair();
        assert_eq!(pair.public_key().as_ref().len(), 32);
        let bytes = signed_bytes("GET", "/agent/v1/assignment", 0, "n", b"");
        let signature = pair.sign(&bytes).as_ref().to_vec();
        verify(
            pair.public_key().as_ref(),
            "GET",
            "/agent/v1/assignment",
            0,
            "n",
            b"",
            &signature,
        )
        .expect("the generated key signs and verifies");
    }

    #[test]
    fn base64_round_trips_every_length() {
        for len in 0..40usize {
            let bytes: Vec<u8> = (0..len).map(|i| (i * 7 + 3) as u8).collect();
            let text = base64_encode(&bytes);
            assert_eq!(text.len() % 4, 0, "{len}");
            assert_eq!(base64_decode(&text).unwrap(), bytes, "{len}");
        }
        assert_eq!(base64_encode(&[3]), "Aw==");
        assert_eq!(base64_decode("Aw==").unwrap(), vec![3]);
        assert_eq!(base64_encode(&[0xff, 0xfe, 0xfd]), "//79");
        assert_eq!(base64_decode("//79").unwrap(), vec![0xff, 0xfe, 0xfd]);
        assert!(base64_decode("not base64!").is_err());
        assert!(base64_decode("AAA").is_err());
        assert!(base64_decode("A===").is_err());
    }

    #[test]
    fn the_fingerprint_is_short_hex_of_the_key() {
        let key = pair(3).public_key().as_ref().to_vec();
        let fp = fingerprint(&key);
        assert_eq!(fp.len(), 16);
        assert!(fp.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(fp, fingerprint(&key), "the same key gives the same fingerprint");
        assert_ne!(fp, fingerprint(&pair(4).public_key().as_ref().to_vec()));
    }
}