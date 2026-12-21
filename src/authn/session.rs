//! The session and the signature on its cookie.

use chrono::{DateTime, TimeDelta, Utc};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

/// How long before expiry a session is refreshed. Sized for Discord's 7-day token lifetime; adjust it to your
/// provider's.
const REFRESH_BUFFER: TimeDelta = TimeDelta::days(1);
/// Session ids are 32 random bytes in hex.
const SESSION_ID_BYTES: usize = 32;

/// The server-side session, stored as JSON in Valkey. The tokens never leave the server.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserSession {
    pub user_id: String,
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expiration: DateTime<Utc>,
}

impl UserSession {
    /// Whether the session is past, or within a day of, expiry.
    #[must_use]
    pub fn expired_or_expiring_soon(&self, now: DateTime<Utc>) -> bool {
        now >= self.expiration - REFRESH_BUFFER
    }
}

impl std::fmt::Debug for UserSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserSession")
            .field("user_id", &self.user_id)
            .field("expiration", &self.expiration)
            .finish_non_exhaustive()
    }
}

/// Signs the session ids carried in the cookie as `<id>/<hex HMAC-SHA256(id)>`, so a client can't forge or
/// guess one. The session data itself stays in Valkey.
#[derive(Clone)]
pub struct Signer {
    key: Vec<u8>,
}

impl std::fmt::Debug for Signer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Signer(***)")
    }
}

impl Signer {
    #[must_use]
    pub fn new(key: &[u8]) -> Self {
        Self { key: key.to_vec() }
    }

    /// The cookie value for `id`.
    #[must_use]
    pub fn sign(&self, id: &str) -> String {
        format!("{id}/{}", hex::encode(self.mac(id).finalize().into_bytes()))
    }

    /// The session id in a cookie value, if its signature is valid. Compares in constant time.
    #[must_use]
    pub fn verify<'a>(&self, value: &'a str) -> Option<&'a str> {
        let (id, signature) = value.split_once('/')?;
        let signature = hex::decode(signature).ok()?;
        (!id.is_empty() && self.mac(id).verify_slice(&signature).is_ok()).then_some(id)
    }

    fn mac(&self, id: &str) -> Hmac<Sha256> {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.key).expect("HMAC accepts keys of any length");
        mac.update(id.as_bytes());
        mac
    }
}

/// A random, unguessable token in hex: session ids and OAuth states.
pub(super) fn random_token() -> String {
    let mut bytes = [0u8; SESSION_ID_BYTES];
    getrandom::fill(&mut bytes).expect("the OS random number generator is available");
    hex::encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_ids_verify() {
        let signer = Signer::new(b"key");
        let value = signer.sign("abc");
        assert_eq!(signer.verify(&value), Some("abc"));
    }

    #[test]
    fn forged_or_malformed_values_fail() {
        let signer = Signer::new(b"key");
        let other = Signer::new(b"other key").sign("abc");
        for value in [other.as_str(), "abc", "abc/", "abc/zz", "/deadbeef", "someid/deadbeef"] {
            assert_eq!(signer.verify(value), None, "{value}");
        }
    }

    #[test]
    fn refresh_starts_a_day_before_expiry() {
        let now = Utc::now();
        let session = |expiration| UserSession {
            user_id: "u".to_owned(),
            access_token: "a".to_owned(),
            refresh_token: None,
            expiration,
        };
        assert!(!session(now + TimeDelta::days(2)).expired_or_expiring_soon(now));
        assert!(session(now + TimeDelta::hours(23)).expired_or_expiring_soon(now));
        assert!(session(now - TimeDelta::hours(1)).expired_or_expiring_soon(now));
    }

    #[test]
    fn debug_hides_tokens() {
        let session = UserSession {
            user_id: "u".to_owned(),
            access_token: "secret-access".to_owned(),
            refresh_token: Some("secret-refresh".to_owned()),
            expiration: Utc::now(),
        };
        assert!(!format!("{session:?}").contains("secret"));
    }
}
