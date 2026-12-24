//! Server-consumed Spark SSR flash cookies. Initiated on a successful redirect,
//! then cleared by the next full document response that uses the message.
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use sha2::Sha256;

const NAME: &str = "spark_html_flash";
const MAX_MESSAGE: usize = 1024;
const MAX_COOKIE: usize = 2048;
const MAX_AGE: u16 = 120;
type Signature = Hmac<Sha256>;

pub(crate) struct Flash {
    secret: Vec<u8>,
}

impl Flash {
    /// Without an explicit configured key, use a fresh key independent of
    /// session auth. A configured key supports the upstream wire format.
    pub(crate) fn new(secret: Option<&str>) -> crate::Result<Self> {
        let secret = if let Some(secret) = secret {
            if secret.len() < 32 || secret.trim().is_empty() {
                return Err("a flash key must be at least 32 bytes".into());
            }
            secret.as_bytes().to_vec()
        } else {
            let mut key = vec![0; 32];
            getrandom::getrandom(&mut key)?;
            key
        };
        Ok(Self { secret })
    }

    pub(crate) fn issue(&self, message: &str, secure: bool) -> crate::Result<String> {
        if message.is_empty() || message.len() > MAX_MESSAGE {
            return Err("flash message must be between 1 and 1024 UTF-8 bytes".into());
        }
        let data = URL_SAFE_NO_PAD.encode(message.as_bytes());
        let sig = URL_SAFE_NO_PAD.encode(self.mac(&data)?.finalize().into_bytes());
        Ok(cookie(&format!("{data}.{sig}"), secure, MAX_AGE))
    }

    pub(crate) fn read(&self, header: Option<&str>) -> Option<String> {
        let mut matching = header?.split(';').filter_map(|part| {
            let (name, value) = part.trim().split_once('=')?;
            (name.trim() == NAME).then_some(value)
        });
        let raw = matching.next()?;
        if raw.len() > MAX_COOKIE || matching.next().is_some() {
            return None;
        }
        let (data, sig) = raw.split_once('.')?;
        let signature = URL_SAFE_NO_PAD.decode(sig).ok()?;
        if signature.len() != 32 {
            return None;
        }
        self.mac(data).ok()?.verify_slice(&signature).ok()?;
        let decoded = URL_SAFE_NO_PAD.decode(data).ok()?;
        if decoded.is_empty() || decoded.len() > MAX_MESSAGE {
            return None;
        }
        String::from_utf8(decoded).ok()
    }

    /// Return both the message and its clearing header for the same response.
    pub(crate) fn take(&self, header: Option<&str>, secure: bool) -> Option<(String, String)> {
        self.read(header)
            .map(|message| (message, Self::clear(secure)))
    }

    pub(crate) fn clear(secure: bool) -> String {
        cookie("", secure, 0)
    }

    fn mac(&self, data: &str) -> crate::Result<Signature> {
        let mut mac = Signature::new_from_slice(&self.secret)
            .map_err(|_| "failed to initialize flash signing")?;
        mac.update(data.as_bytes());
        Ok(mac)
    }
}

fn cookie(value: &str, secure: bool, age: u16) -> String {
    let secure = if secure { "; Secure" } else { "" };
    format!("{NAME}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={age}{secure}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interoperates_with_upstream_signed_flash() {
        // Generated using the upstream Node crypto implementation and a test-only key.
        let fixture = "spark_html_flash=U2F2ZWQhIOKaoQ.OQlHLMCmzavInm-WrfjvVhAjiFIY9q89a8RKaHoaON4";
        let flash = Flash::new(Some("fixture secret for signed flash interoperability")).unwrap();
        assert_eq!(flash.read(Some(fixture)).as_deref(), Some("Saved! ⚡"));
        let header = flash.issue("Saved! ⚡", true).unwrap();
        assert_eq!(header.split_once(';').unwrap().0, fixture);
        assert!(header.ends_with("; HttpOnly; SameSite=Lax; Max-Age=120; Secure"));
    }

    #[test]
    fn rejects_bad_cookies_and_expires_after_consumption() {
        let flash = Flash::new(None).unwrap();
        let header = flash.issue("Saved", false).unwrap();
        let fixture = header.split_once(';').unwrap().0;
        assert_eq!(flash.read(Some(fixture)).as_deref(), Some("Saved"));
        assert!(flash.read(Some(&fixture.replace("=U", "=X"))).is_none());
        assert!(flash.read(Some(&format!("{fixture}; {fixture}"))).is_none());
        assert!(Flash::new(None).unwrap().read(Some(fixture)).is_none());
        assert!(flash.issue(&"a".repeat(1025), false).is_err());
        let (taken, clear) = flash.take(Some(fixture), false).unwrap();
        assert_eq!(taken, "Saved");
        assert!(clear.ends_with("; Max-Age=0"));
        assert!(flash.read(Some(&clear)).is_none());
    }
}
