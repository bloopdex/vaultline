//! Passwords, random tokens, TOTP and recovery codes (ADR-015 decisions 2, 3 and 7).

use argon2::{Algorithm, Argon2, Params, PasswordHash, PasswordHasher, PasswordVerifier, Version};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use std::sync::{Condvar, Mutex};

/// Argon2id with the OWASP baseline: 19 MiB, 2 passes, 1 lane.
fn argon2() -> Argon2<'static> {
    let params = Params::new(19 * 1024, 2, 1, None).expect("valid argon2 parameters");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

/// At most two hashes at once: each takes 19 MiB and most of a core.
static HASHING: Mutex<usize> = Mutex::new(0);
static HASHING_FREE: Condvar = Condvar::new();
const MAX_HASHING: usize = 2;

fn with_hash_slot<T>(f: impl FnOnce() -> T) -> T {
    let mut busy = HASHING.lock().expect("hash slots");
    while *busy >= MAX_HASHING {
        busy = HASHING_FREE.wait(busy).expect("hash slots");
    }
    *busy += 1;
    drop(busy);
    let out = f();
    *HASHING.lock().expect("hash slots") -= 1;
    HASHING_FREE.notify_one();
    out
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).expect("the operating system's random source");
    buf
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

/// A new session or CSRF token: 32 random bytes, base64url without padding.
pub fn token() -> String {
    base64url(&random_bytes::<32>())
}

pub fn base64url(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        let chars = chunk.len() + 1;
        for i in 0..chars {
            out.push(A[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

/// Constant-time equality for secrets of public length.
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn hash_password(password: &str) -> String {
    let salt = random_bytes::<16>();
    with_hash_slot(|| {
        argon2()
            .hash_password_with_salt(password.as_bytes(), &salt)
            .expect("argon2 hashing")
            .to_string()
    })
}

pub fn verify_password(password: &str, phc: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(phc) else {
        return false;
    };
    with_hash_slot(|| {
        argon2()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok()
    })
}

/// The hash checked when the username does not exist, so that an unknown
/// name takes as long as a wrong password.
pub fn dummy_verify(password: &str) {
    static DUMMY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let phc = DUMMY.get_or_init(|| hash_password("not a real password, never valid"));
    let _ = verify_password(password, phc);
}

const COMMON: &[&str] = &[
    "password1234",
    "password12345",
    "password123456",
    "passwordpassword",
    "123456789012",
    "1234567890123",
    "12345678901234",
    "qwertyuiopasdf",
    "qwertyuiop123",
    "qwerty123456",
    "administrator",
    "administrator1",
    "changeme1234",
    "letmein12345",
    "welcome12345",
    "iloveyou1234",
    "aaaaaaaaaaaa",
    "abcdefghijkl",
    "abc123456789",
    "vaultline123",
    "vaultlinevaultline",
    "backupbackup",
];

/// The password rules (ADR-015 decision 2). Returns the reason a password
/// is refused, for people.
pub fn password_problem(username: &str, password: &str) -> Option<&'static str> {
    let chars = password.chars().count();
    if chars < 12 {
        return Some("The password must have at least 12 characters.");
    }
    if chars > 256 {
        return Some("The password must have at most 256 characters.");
    }
    let lower = password.to_lowercase();
    if !username.is_empty() && lower.contains(&username.to_lowercase()) {
        return Some("The password must not contain the username.");
    }
    if COMMON.contains(&lower.as_str()) {
        return Some("This password is too common.");
    }
    let mut distinct: Vec<char> = password.chars().collect();
    distinct.sort_unstable();
    distinct.dedup();
    if distinct.len() < 5 {
        return Some("The password must use at least 5 different characters.");
    }
    None
}

// ---- TOTP (RFC 6238) ------------------------------------------------------

const B32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

pub fn base32(bytes: &[u8]) -> String {
    let mut out = String::new();
    let (mut buffer, mut bits) = (0u32, 0u32);
    for &b in bytes {
        buffer = (buffer << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            out.push(B32[((buffer >> (bits - 5)) & 31) as usize] as char);
            bits -= 5;
        }
    }
    if bits > 0 {
        out.push(B32[((buffer << (5 - bits)) & 31) as usize] as char);
    }
    out
}

pub fn unbase32(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut buffer, mut bits) = (0u32, 0u32);
    for c in text.chars().filter(|c| *c != '=' && !c.is_whitespace()) {
        let v = B32
            .iter()
            .position(|&x| x as char == c.to_ascii_uppercase())? as u32;
        buffer = (buffer << 5) | v;
        bits += 5;
        if bits >= 8 {
            out.push((buffer >> (bits - 8)) as u8);
            bits -= 8;
        }
    }
    Some(out)
}

pub fn new_totp_secret() -> String {
    base32(&random_bytes::<20>())
}

fn hotp(secret: &[u8], counter: u64) -> u32 {
    let mut mac = <Hmac<sha1::Sha1> as KeyInit>::new_from_slice(secret).expect("any key length");
    mac.update(&counter.to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = (digest[19] & 0x0f) as usize;
    let code = (u32::from(digest[offset] & 0x7f) << 24)
        | (u32::from(digest[offset + 1]) << 16)
        | (u32::from(digest[offset + 2]) << 8)
        | u32::from(digest[offset + 3]);
    code % 1_000_000
}

/// The 30-second step a Unix time falls in.
pub fn totp_step(unix: i64) -> i64 {
    unix.div_euclid(30)
}

/// Checks a 6-digit code against the steps around `now` (one step of
/// drift). Returns the matching step, which must be newer than
/// `last_used` (no code is accepted twice).
pub fn totp_match(
    secret_b32: &str,
    code: &str,
    now_unix: i64,
    last_used: Option<i64>,
) -> Option<i64> {
    let code = code.trim().replace(' ', "");
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let wanted: u32 = code.parse().ok()?;
    let secret = unbase32(secret_b32)?;
    let now = totp_step(now_unix);
    for step in [now - 1, now, now + 1] {
        if last_used.is_some_and(|l| step <= l) {
            continue;
        }
        if step >= 0 && hotp(&secret, step as u64) == wanted {
            return Some(step);
        }
    }
    None
}

#[cfg(test)]
pub fn totp_code(secret_b32: &str, unix: i64) -> String {
    let secret = unbase32(secret_b32).expect("base32");
    format!("{:06}", hotp(&secret, totp_step(unix) as u64))
}

pub fn otpauth_uri(issuer: &str, account: &str, secret: &str) -> String {
    fn enc(s: &str) -> String {
        s.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect()
    }
    format!(
        "otpauth://totp/{}:{}?secret={secret}&issuer={}&algorithm=SHA1&digits=6&period=30",
        enc(issuer),
        enc(account),
        enc(issuer)
    )
}

/// Ten single-use recovery codes, `xxxxx-xxxxx` (50 bits each), and their hashes.
pub fn recovery_codes() -> (Vec<String>, Vec<String>) {
    let codes: Vec<String> = (0..10)
        .map(|_| {
            let raw = base32(&random_bytes::<7>()).to_lowercase();
            format!("{}-{}", &raw[..5], &raw[5..10])
        })
        .collect();
    let hashes = codes.iter().map(|c| recovery_hash(c)).collect();
    (codes, hashes)
}

pub fn recovery_hash(code: &str) -> String {
    let normal: String = code
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    sha256_hex(normal.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_hash_with_argon2id_and_verify() {
        let phc = hash_password("correct horse battery staple");
        assert!(phc.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"), "{phc}");
        assert!(verify_password("correct horse battery staple", &phc));
        assert!(!verify_password("correct horse battery stapl", &phc));
        assert!(!verify_password("x", "not a phc string"));
        // A salt per hash.
        assert_ne!(phc, hash_password("correct horse battery staple"));
    }

    #[test]
    fn password_rules() {
        assert!(password_problem("amina", "short").is_some());
        assert!(password_problem("amina", "amina-is-the-best-1").is_some());
        assert!(password_problem("amina", "password1234").is_some());
        assert!(password_problem("amina", "aaaaaaaaaaaaaaa").is_some());
        assert!(password_problem("amina", &"x".repeat(257)).is_some());
        assert_eq!(password_problem("amina", "tram-lantern-ochre-47"), None);
    }

    #[test]
    fn totp_matches_rfc6238_vectors() {
        // RFC 6238 appendix B, SHA-1 secret "12345678901234567890".
        let secret = base32(b"12345678901234567890");
        assert_eq!(totp_code(&secret, 59), "287082");
        assert_eq!(totp_code(&secret, 1_111_111_109), "081804");
        assert_eq!(totp_code(&secret, 1_234_567_890), "005924");
        assert_eq!(totp_code(&secret, 2_000_000_000), "279037");
    }

    #[test]
    fn totp_allows_one_step_of_drift_and_no_replay() {
        let secret = new_totp_secret();
        let now = 1_800_000_000;
        let code = totp_code(&secret, now - 30);
        let step = totp_match(&secret, &code, now, None).expect("previous step accepted");
        assert_eq!(
            totp_match(&secret, &code, now, Some(step)),
            None,
            "replay refused"
        );
        assert_eq!(
            totp_match(&secret, &totp_code(&secret, now - 90), now, None),
            None
        );
        assert_eq!(totp_match(&secret, "12345", now, None), None);
        assert_eq!(totp_match(&secret, "abcdef", now, None), None);
    }

    #[test]
    fn base32_round_trips() {
        for n in 0..25 {
            let data: Vec<u8> = (0..n).map(|i| (i * 37 + 11) as u8).collect();
            assert_eq!(unbase32(&base32(&data)).expect("valid"), data);
        }
        assert_eq!(unbase32("not base32!"), None);
    }

    #[test]
    fn tokens_are_long_and_distinct() {
        let a = token();
        assert_eq!(a.len(), 43);
        assert!(
            a.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
        assert_ne!(a, token());
        assert_eq!(base64url(b"\xfb\xff"), "-_8");
    }

    #[test]
    fn recovery_codes_hash_after_normalising() {
        let (codes, hashes) = recovery_codes();
        assert_eq!(codes.len(), 10);
        assert_eq!(
            recovery_hash(&codes[0].to_uppercase().replace('-', " ")),
            hashes[0]
        );
        assert!(
            codes
                .iter()
                .all(|c| c.len() == 11 && c.as_bytes()[5] == b'-')
        );
    }
}
