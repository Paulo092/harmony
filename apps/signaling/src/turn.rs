//! Time-limited TURN credentials (coturn `use-auth-secret`, TURN REST API).

use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, Mac};
use sha1::Sha1;

/// Returns `(username, credential)` valid until `expires_at` (Unix time).
/// The username is `<expiry>:harmony`; the credential is
/// `base64(HMAC-SHA1(secret, username))`.
pub fn credentials(secret: &str, expires_at: Duration) -> (String, String) {
    let username = format!("{}:harmony", expires_at.as_secs());
    // HMAC accepts keys of any length, so this never falls back in practice.
    let credential = match Hmac::<Sha1>::new_from_slice(secret.as_bytes()) {
        Ok(mut mac) => {
            mac.update(username.as_bytes());
            STANDARD.encode(mac.finalize().into_bytes())
        }
        Err(_) => String::new(),
    };
    (username, credential)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_reference_hmac() {
        let (user, cred) = credentials("secret", Duration::from_secs(1_700_003_600));
        assert_eq!(user, "1700003600:harmony");
        // python: base64(hmac.new(b"secret", b"1700003600:harmony", sha1).digest())
        assert_eq!(cred, "lpWE1sgDTMy9xDpBnXja2chwsqg=");
    }
}
