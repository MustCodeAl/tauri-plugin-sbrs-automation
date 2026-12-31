//! Local user authentication, HMAC-SHA256 session tokens, and RFC 6238 TOTP.

use std::fmt;
use std::num::NonZeroU32;
use std::time::{SystemTime, UNIX_EPOCH};

use ring::{hmac, pbkdf2};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// PBKDF2-HMAC-SHA256 iteration count for local user passwords.
const PBKDF2_ITERATIONS: NonZeroU32 = NonZeroU32::MIN.saturating_add(99_999);
const SALT_LEN: usize = 16;
const HASH_LEN: usize = 32;
const TOTP_SECRET_BYTES: usize = 20;
const TOTP_PERIOD_SECS: u64 = 30;
const TOTP_DIGITS: u32 = 6;
const TOTP_SKEW_STEPS: i64 = 1;

/// Default lifetime (in seconds) of an issued user session token.
pub const SESSION_TTL_SECS: u64 = 1800;

const BASE32_ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const BASE64URL_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Persisted local account credentials (salted PBKDF2-HMAC-SHA256 hash).
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoredUser {
    pub username: String,
    pub salt_hex: String,
    pub password_hash_hex: String,
}

impl fmt::Debug for StoredUser {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredUser")
            .field("username", &self.username)
            .field("salt_hex", &"<redacted>")
            .field("password_hash_hex", &"<redacted>")
            .finish()
    }
}

/// Persisted RFC 6238 TOTP configuration.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoredTotp {
    pub secret_base32: String,
    pub enabled: bool,
}

impl fmt::Debug for StoredTotp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredTotp")
            .field("secret_base32", &"<redacted>")
            .field("enabled", &self.enabled)
            .finish()
    }
}

/// Persistent authentication state stored inside the encrypted profile vault.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoredAuth {
    #[serde(default)]
    pub user: Option<StoredUser>,
    #[serde(default)]
    pub totp: Option<StoredTotp>,
}

/// Verified claims extracted from an HMAC-SHA256 session token.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionClaims {
    pub sub: String,
    pub jti: String,
    pub iat: u64,
    pub exp: u64,
}

/// Errors returned by local authentication, token verification, and TOTP operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthError {
    InvalidInput(&'static str),
    InvalidCredentials,
    TotpRequired,
    InvalidTotpCode,
    TotpNotSetup,
    InvalidToken,
    ExpiredToken,
    RandomFailed,
    ClockError,
}

impl fmt::Display for AuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(msg) => f.write_str(msg),
            Self::InvalidCredentials => f.write_str("Invalid username or password"),
            Self::TotpRequired => f.write_str("Two-factor verification code is required"),
            Self::InvalidTotpCode => f.write_str("Invalid two-factor verification code"),
            Self::TotpNotSetup => f.write_str(
                "Two-factor authentication has not been initialized; call /api/v1/2fa/setup first",
            ),
            Self::InvalidToken => f.write_str("Invalid session token"),
            Self::ExpiredToken => f.write_str("Session token has expired"),
            Self::RandomFailed => f.write_str("Operating system failed to supply random bytes"),
            Self::ClockError => f.write_str("System clock precedes Unix epoch"),
        }
    }
}

impl std::error::Error for AuthError {}

/// Signs and verifies local session tokens using an OS-random 256-bit HMAC-SHA256 key.
#[derive(Clone)]
pub struct SessionSigner {
    key: [u8; 32],
}

impl fmt::Debug for SessionSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionSigner")
            .field("key", &"<redacted>")
            .finish()
    }
}

impl SessionSigner {
    /// Creates a signer backed by 256 bits from the OS CSPRNG.
    pub fn generate() -> Self {
        let mut key = [0u8; 32];
        key[..16].copy_from_slice(Uuid::new_v4().as_bytes());
        key[16..].copy_from_slice(Uuid::new_v4().as_bytes());
        Self { key }
    }

    /// Creates a signer from an explicit 256-bit key.
    #[cfg(test)]
    pub fn from_bytes(key: [u8; 32]) -> Self {
        Self { key }
    }

    /// Issues a signed session token for `username` valid for `ttl_secs` starting at `now_secs`.
    ///
    /// # Errors
    ///
    /// Returns [`AuthError::InvalidInput`] if `username` is empty or `ttl_secs` is zero.
    pub fn issue_token_at(
        &self,
        username: &str,
        now_secs: u64,
        ttl_secs: u64,
    ) -> Result<String, AuthError> {
        let trimmed = username.trim();
        if trimmed.is_empty() {
            return Err(AuthError::InvalidInput("Username must not be empty"));
        }
        if ttl_secs == 0 {
            return Err(AuthError::InvalidInput("Token TTL must be positive"));
        }
        let claims = SessionClaims {
            sub: trimmed.to_owned(),
            jti: Uuid::new_v4().to_string(),
            iat: now_secs,
            exp: now_secs.saturating_add(ttl_secs),
        };
        let payload_json =
            serde_json::to_vec(&claims).map_err(|_| AuthError::InvalidInput("Invalid claims"))?;
        let payload_b64 = encode_base64url(&payload_json);
        let signing_key = hmac::Key::new(hmac::HMAC_SHA256, &self.key);
        let tag = hmac::sign(&signing_key, payload_b64.as_bytes());
        let sig_b64 = encode_base64url(tag.as_ref());
        Ok(format!("{payload_b64}.{sig_b64}"))
    }

    /// Verifies `token` signature and checks expiration against `now_secs`.
    ///
    /// # Errors
    ///
    /// Returns [`AuthError::InvalidToken`] on malformed input or signature mismatch, or
    /// [`AuthError::ExpiredToken`] when `now_secs >= claims.exp`.
    pub fn verify_token_at(&self, token: &str, now_secs: u64) -> Result<SessionClaims, AuthError> {
        let (payload_b64, sig_b64) = token
            .trim()
            .split_once('.')
            .ok_or(AuthError::InvalidToken)?;
        if payload_b64.is_empty() || sig_b64.is_empty() || sig_b64.contains('.') {
            return Err(AuthError::InvalidToken);
        }
        let sig_bytes = decode_base64url(sig_b64).ok_or(AuthError::InvalidToken)?;
        let signing_key = hmac::Key::new(hmac::HMAC_SHA256, &self.key);
        hmac::verify(&signing_key, payload_b64.as_bytes(), &sig_bytes)
            .map_err(|_| AuthError::InvalidToken)?;
        let payload_bytes = decode_base64url(payload_b64).ok_or(AuthError::InvalidToken)?;
        let claims: SessionClaims =
            serde_json::from_slice(&payload_bytes).map_err(|_| AuthError::InvalidToken)?;
        if now_secs >= claims.exp {
            return Err(AuthError::ExpiredToken);
        }
        Ok(claims)
    }
}

/// Returns current Unix timestamp in seconds.
///
/// # Errors
///
/// Returns [`AuthError::ClockError`] if the system clock precedes `UNIX_EPOCH`.
pub fn current_unix_secs() -> Result<u64, AuthError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| AuthError::ClockError)
}

/// Hashes `password` with a fresh 16-byte OS-random salt using PBKDF2-HMAC-SHA256.
///
/// # Errors
///
/// Returns [`AuthError::InvalidInput`] for an empty password or [`AuthError::RandomFailed`] if
/// the OS CSPRNG fails.
pub fn hash_password(password: &str) -> Result<(String, String), AuthError> {
    if password.is_empty() {
        return Err(AuthError::InvalidInput("Password must not be empty"));
    }
    let mut salt = [0u8; SALT_LEN];
    getrandom::fill(&mut salt).map_err(|_| AuthError::RandomFailed)?;
    let mut hash = [0u8; HASH_LEN];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        PBKDF2_ITERATIONS,
        &salt,
        password.as_bytes(),
        &mut hash,
    );
    Ok((encode_hex(&salt), encode_hex(&hash)))
}

/// Verifies `password` against stored hex salt and PBKDF2-HMAC-SHA256 hash.
///
/// # Errors
///
/// Returns [`AuthError::InvalidCredentials`] if stored hex metadata is malformed.
pub fn verify_password(password: &str, salt_hex: &str, hash_hex: &str) -> Result<bool, AuthError> {
    let salt = decode_hex(salt_hex).ok_or(AuthError::InvalidCredentials)?;
    let expected = decode_hex(hash_hex).ok_or(AuthError::InvalidCredentials)?;
    Ok(pbkdf2::verify(
        pbkdf2::PBKDF2_HMAC_SHA256,
        PBKDF2_ITERATIONS,
        &salt,
        password.as_bytes(),
        &expected,
    )
    .is_ok())
}

/// Generates a 160-bit OS-random TOTP secret and its unpadded Base32 encoding.
///
/// # Errors
///
/// Returns [`AuthError::RandomFailed`] if the OS CSPRNG fails.
pub fn generate_totp_secret() -> Result<(Vec<u8>, String), AuthError> {
    let mut secret = vec![0u8; TOTP_SECRET_BYTES];
    getrandom::fill(&mut secret).map_err(|_| AuthError::RandomFailed)?;
    let encoded = encode_base32(&secret);
    Ok((secret, encoded))
}

/// Builds an `otpauth://totp/...` URI for authenticator apps.
pub fn build_otpauth_uri(issuer: &str, account: &str, secret_base32: &str) -> String {
    let enc_issuer = percent_encode(issuer);
    let enc_account = percent_encode(account);
    format!(
        "otpauth://totp/{enc_issuer}:{enc_account}?secret={secret_base32}&issuer={enc_issuer}&algorithm=SHA1&digits={TOTP_DIGITS}&period={TOTP_PERIOD_SECS}"
    )
}

/// Computes an RFC 6238 HMAC-SHA1 TOTP code of `digits` length at `unix_secs`.
#[cfg(test)]
pub fn generate_totp_at(secret: &[u8], unix_secs: u64, digits: u32) -> String {
    let counter = unix_secs / TOTP_PERIOD_SECS;
    generate_hotp(secret, counter, digits)
}

/// Verifies a 6-digit RFC 6238 TOTP `code` against `secret` at `unix_secs` (+/- 1 step skew).
pub fn verify_totp_at(secret: &[u8], code: &str, unix_secs: u64) -> bool {
    let trimmed = code.trim();
    if trimmed.len() != TOTP_DIGITS as usize || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let current_step = i64::try_from(unix_secs / TOTP_PERIOD_SECS).unwrap_or(i64::MAX);
    let mut matched = false;
    for offset in -TOTP_SKEW_STEPS..=TOTP_SKEW_STEPS {
        if let Some(step) = current_step.checked_add(offset)
            && let Ok(counter) = u64::try_from(step)
        {
            let expected = generate_hotp(secret, counter, TOTP_DIGITS);
            if constant_time_eq(trimmed.as_bytes(), expected.as_bytes()) {
                matched = true;
            }
        }
    }
    matched
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter()
        .zip(b.iter())
        .fold(0u8, |acc, (&x, &y)| acc | (x ^ y))
        == 0
}

fn generate_hotp(secret: &[u8], counter: u64, digits: u32) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret);
    let tag = hmac::sign(&key, &counter.to_be_bytes());
    let digest = tag.as_ref();
    let offset = usize::from(digest[digest.len() - 1] & 0x0f);
    let bin_code = (u32::from(digest[offset] & 0x7f) << 24)
        | (u32::from(digest[offset + 1]) << 16)
        | (u32::from(digest[offset + 2]) << 8)
        | u32::from(digest[offset + 3]);
    let modulo = 10_u32.pow(digits);
    let otp = bin_code % modulo;
    let width = digits as usize;
    format!("{otp:0width$}")
}

/// Encodes `bytes` in unpadded RFC 4648 Base32.
pub fn encode_base32(bytes: &[u8]) -> String {
    let mut out = String::with_capacity((bytes.len() * 8).div_ceil(5));
    let mut buffer: u16 = 0;
    let mut bits_left: u8 = 0;
    for &byte in bytes {
        buffer = (buffer << 8) | u16::from(byte);
        bits_left += 8;
        while bits_left >= 5 {
            bits_left -= 5;
            let idx = usize::from((buffer >> bits_left) & 0x1f);
            out.push(char::from(BASE32_ALPHABET[idx]));
        }
    }
    if bits_left > 0 {
        let idx = usize::from((buffer << (5 - bits_left)) & 0x1f);
        out.push(char::from(BASE32_ALPHABET[idx]));
    }
    out
}

/// Decodes an RFC 4648 Base32 string (case-insensitive, ignoring optional `=` padding).
///
/// # Errors
///
/// Returns [`AuthError::InvalidInput`] if `input` is empty or contains non-Base32 characters.
pub fn decode_base32(input: &str) -> Result<Vec<u8>, AuthError> {
    let cleaned = input.trim().trim_end_matches('=');
    if cleaned.is_empty() {
        return Err(AuthError::InvalidInput("Base32 secret must not be empty"));
    }
    let mut out = Vec::with_capacity((cleaned.len() * 5) / 8);
    let mut buffer: u16 = 0;
    let mut bits_left: u8 = 0;
    for byte in cleaned.bytes() {
        let val: u16 = match byte.to_ascii_uppercase() {
            b'A'..=b'Z' => u16::from(byte.to_ascii_uppercase() - b'A'),
            b'2'..=b'7' => u16::from(byte - b'2' + 26),
            _ => return Err(AuthError::InvalidInput("Invalid Base32 character")),
        };
        buffer = (buffer << 5) | val;
        bits_left += 5;
        if bits_left >= 8 {
            bits_left -= 8;
            out.push(((buffer >> bits_left) & 0xff) as u8);
        }
    }
    Ok(out)
}

fn encode_base64url(bytes: &[u8]) -> String {
    let mut out = String::with_capacity((bytes.len() * 4).div_ceil(3));
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(char::from(BASE64URL_ALPHABET[((n >> 18) & 0x3f) as usize]));
        out.push(char::from(BASE64URL_ALPHABET[((n >> 12) & 0x3f) as usize]));
        if chunk.len() > 1 {
            out.push(char::from(BASE64URL_ALPHABET[((n >> 6) & 0x3f) as usize]));
        }
        if chunk.len() > 2 {
            out.push(char::from(BASE64URL_ALPHABET[(n & 0x3f) as usize]));
        }
    }
    out
}

fn decode_base64url(input: &str) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some(u32::from(b - b'A')),
            b'a'..=b'z' => Some(u32::from(b - b'a' + 26)),
            b'0'..=b'9' => Some(u32::from(b - b'0' + 52)),
            b'-' => Some(62),
            b'_' => Some(63),
            _ => None,
        }
    }
    let bytes = input.as_bytes();
    if bytes.is_empty() || bytes.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity((bytes.len() * 3) / 4);
    for chunk in bytes.chunks(4) {
        let v0 = val(chunk[0])?;
        let v1 = val(chunk[1])?;
        let v2 = if chunk.len() > 2 { val(chunk[2])? } else { 0 };
        let v3 = if chunk.len() > 3 { val(chunk[3])? } else { 0 };
        let n = (v0 << 18) | (v1 << 12) | (v2 << 6) | v3;
        out.push(((n >> 16) & 0xff) as u8);
        if chunk.len() > 2 {
            out.push(((n >> 8) & 0xff) as u8);
        }
        if chunk.len() > 3 {
            out.push((n & 0xff) as u8);
        }
    }
    Some(out)
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn decode_hex(input: &str) -> Option<Vec<u8>> {
    if !input.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(input.len() / 2);
    for pair in input.as_bytes().as_chunks::<2>().0 {
        let s = std::str::from_utf8(pair).ok()?;
        let byte = u8::from_str_radix(s, 16).ok()?;
        out.push(byte);
    }
    Some(out)
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base32_round_trips_and_rejects_invalid_characters() {
        let raw = b"12345678901234567890";
        let encoded = encode_base32(raw);
        assert_eq!(encoded, "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
        assert_eq!(
            decode_base32(&encoded).expect("decode base32 should succeed"),
            raw
        );
        assert_eq!(
            decode_base32(&encoded.to_lowercase()).expect("decode base32 should succeed"),
            raw
        );
        assert!(decode_base32("").is_err());
        assert!(decode_base32("INVALID!1").is_err());
    }

    #[test]
    fn totp_matches_rfc_6238_sha1_test_vectors() {
        let secret = b"12345678901234567890";
        // RFC 6238 Appendix B SHA-1 test vectors (8-digit and 6-digit truncation).
        assert_eq!(generate_totp_at(secret, 59, 8), "94287082");
        assert_eq!(generate_totp_at(secret, 1_111_111_109, 8), "07081804");
        assert_eq!(generate_totp_at(secret, 1_234_567_890, 8), "89005924");

        let six_digit = generate_totp_at(secret, 1_700_000_000, 6);
        assert_eq!(six_digit.len(), 6);
        assert!(verify_totp_at(secret, &six_digit, 1_700_000_000));
        // +/- 1 period (30s) accepted for clock skew; +/- 2 periods rejected.
        assert!(verify_totp_at(secret, &six_digit, 1_700_000_000 + 30));
        assert!(verify_totp_at(secret, &six_digit, 1_700_000_000 - 30));
        assert!(!verify_totp_at(secret, &six_digit, 1_700_000_000 + 60));
        assert!(!verify_totp_at(secret, &six_digit, 1_700_000_000 - 60));
        assert!(!verify_totp_at(secret, "000000", 59));
        assert!(!verify_totp_at(secret, "12345", 59));
    }

    #[test]
    fn otpauth_uri_encodes_issuer_and_account() {
        let uri = build_otpauth_uri("SeleniumBase RS", "alice@example.com", "JBSWY3DPEHPK3PXP");
        assert!(uri.starts_with("otpauth://totp/SeleniumBase%20RS:alice%40example.com?"));
        assert!(uri.contains("secret=JBSWY3DPEHPK3PXP"));
        assert!(uri.contains("algorithm=SHA1&digits=6&period=30"));
    }

    #[test]
    fn password_hash_and_verification_succeed_only_for_matching_password() {
        let (salt, hash) =
            hash_password("correct-horse-battery").expect("hash password should succeed");
        assert!(verify_password("correct-horse-battery", &salt, &hash).expect("verify password"));
        assert!(!verify_password("wrong-password", &salt, &hash).expect("verify password"));
    }

    #[test]
    fn session_signer_verifies_valid_tokens_and_rejects_tampering_or_expiry() {
        let signer = SessionSigner::from_bytes([7u8; 32]);
        let token = signer
            .issue_token_at("alice", 1000, 1800)
            .expect("issue token at should succeed");

        let claims = signer
            .verify_token_at(&token, 1500)
            .expect("verify auth token");
        assert_eq!(claims.sub, "alice");
        assert_eq!(claims.iat, 1000);
        assert_eq!(claims.exp, 2800);

        let expired = signer
            .verify_token_at(&token, 2800)
            .expect_err("verify token at should fail");
        assert_eq!(expired, AuthError::ExpiredToken);

        let mut tampered = token.clone();
        let last = tampered.pop().expect("collection should be non-empty");
        tampered.push(if last == 'A' { 'B' } else { 'A' });
        assert_eq!(
            signer
                .verify_token_at(&tampered, 1500)
                .expect_err("verify token at should fail"),
            AuthError::InvalidToken
        );

        let other_signer = SessionSigner::from_bytes([9u8; 32]);
        assert_eq!(
            other_signer
                .verify_token_at(&token, 1500)
                .expect_err("verify token at should fail"),
            AuthError::InvalidToken
        );
    }

    #[test]
    fn debug_output_redacts_secrets() {
        let signer = SessionSigner::from_bytes([42u8; 32]);
        let user = StoredUser {
            username: "alice".into(),
            salt_hex: "deadbeef".into(),
            password_hash_hex: "cafebabe".into(),
        };
        let totp = StoredTotp {
            secret_base32: "SUPERSECRETBASE32".into(),
            enabled: true,
        };
        let rendered = format!("{signer:?} {user:?} {totp:?}");
        assert!(!rendered.contains("deadbeef"));
        assert!(!rendered.contains("cafebabe"));
        assert!(!rendered.contains("SUPERSECRETBASE32"));
    }
}
