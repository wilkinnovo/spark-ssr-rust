//! Opt-in Web Push delivery for declared public notification feeds.
//! Keys and subscription endpoints are local, never exposed by page bindings.
//! Encryption follows RFC 8291/8188 and signing follows RFC 8292.
use crate::{Result, Sql};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ring::{
    aead, agreement, hmac,
    rand::{SecureRandom, SystemRandom},
    signature::{self, KeyPair},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use url::Url;

const LIFETIME: i64 = 900_000;

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "random generation failed")?;
    Ok(bytes)
}
fn hmac256(key: &[u8], data: &[u8]) -> Vec<u8> {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), data)
        .as_ref()
        .to_vec()
}
fn expand(prk: &[u8], info: &[u8], len: usize) -> Vec<u8> {
    let mut data = info.to_vec();
    data.push(1);
    hmac256(prk, &data)[..len].to_vec()
}

#[derive(Clone)]
struct Subscription {
    endpoint: String,
    auth: String,
    p256dh: String,
}
impl Subscription {
    fn parse(value: &Value) -> Option<Self> {
        let result = Self {
            endpoint: value["endpoint"].as_str()?.to_owned(),
            auth: value["keys"]["auth"].as_str()?.to_owned(),
            p256dh: value["keys"]["p256dh"].as_str()?.to_owned(),
        };
        result.valid().then_some(result)
    }
    fn valid(&self) -> bool {
        let Ok(url) = Url::parse(&self.endpoint) else {
            return false;
        };
        let host = url.host_str().unwrap_or("");
        let windows = host.strip_suffix(".notify.windows.com").is_some_and(|s| {
            !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
        self.endpoint.len() <= 2048
            && url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && url.fragment().is_none()
            && url.path() != "/"
            && (windows
                || matches!(
                    host,
                    "fcm.googleapis.com"
                        | "updates.push.services.mozilla.com"
                        | "web.push.apple.com"
                ))
            && self.auth.len() == 22
            && self.p256dh.len() == 87
            && B64.decode(&self.auth).is_ok_and(|b| b.len() == 16)
            && B64
                .decode(&self.p256dh)
                .is_ok_and(|b| b.len() == 65 && b[0] == 4)
    }
}
fn encrypted(sub: &Subscription, payload: &[u8]) -> Result<Vec<u8>> {
    if !sub.valid() || payload.len() > 3900 {
        return Err("invalid Web Push payload".into());
    }
    let rng = SystemRandom::new();
    let private = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &rng)
        .map_err(|_| "Web Push ECDH key generation failed")?;
    let public = private
        .compute_public_key()
        .map_err(|_| "Web Push ECDH key failed")?;
    let receiver = B64.decode(&sub.p256dh)?;
    let peer = agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, &receiver);
    let secret = agreement::agree_ephemeral(private, &peer, |shared| shared.to_vec())
        .map_err(|_| "invalid browser encryption key")?;
    let auth = B64.decode(&sub.auth)?;
    let mut info = b"WebPush: info\0".to_vec();
    info.extend_from_slice(&receiver);
    info.extend_from_slice(public.as_ref());
    let ikm = expand(&hmac256(&auth, &secret), &info, 32);
    let salt = random::<16>()?;
    let prk = hmac256(&salt, &ikm);
    let cek = expand(&prk, b"Content-Encoding: aes128gcm\0", 16);
    let nonce = expand(&prk, b"Content-Encoding: nonce\0", 12);
    let key = aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::AES_128_GCM, &cek)
            .map_err(|_| "Web Push encryption key failed")?,
    );
    let mut record = payload.to_vec();
    record.push(2);
    key.seal_in_place_append_tag(
        aead::Nonce::assume_unique_for_key(nonce.try_into().unwrap()),
        aead::Aad::empty(),
        &mut record,
    )
    .map_err(|_| "Web Push encryption failed")?;
    let mut output = salt.to_vec();
    output.extend_from_slice(&4096_u32.to_be_bytes());
    output.push(public.as_ref().len() as u8);
    output.extend_from_slice(public.as_ref());
    output.extend(record);
    Ok(output)
}

pub(crate) struct Push {
    db: Mutex<Connection>,
    subject: String,
    name: String,
    icon: Option<String>,
    key: signature::EcdsaKeyPair,
    agent: ureq::Agent,
    pub(crate) events: Sql,
}
impl Push {
    pub(crate) fn open(root: &Path, config: &Value, events: Sql) -> Result<Self> {
        let subject = config["subject"]
            .as_str()
            .ok_or("notification push subject is required")?;
        let url = Url::parse(subject)?;
        if !matches!(url.scheme(), "https" | "mailto")
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err("notification push subject must be HTTPS or mailto".into());
        }
        let name = config["name"].as_str().unwrap_or("Spark").to_owned();
        if name.is_empty() || name.len() > 80 {
            return Err("notification name must be 1–80 bytes".into());
        }
        let icon = config["icon"].as_str().map(str::to_owned);
        if icon.as_ref().is_some_and(|p| !crate::local_redirect(p)) {
            return Err("notification icon must be local".into());
        }
        let folder = root.join(".spark");
        fs::create_dir_all(&folder)?;
        if !fs::symlink_metadata(&folder)?.is_dir() {
            return Err("notification storage must be a real directory".into());
        }
        let file = folder.join("browser-push.db");
        if fs::symlink_metadata(&file).is_ok_and(|m| !m.is_file() || m.file_type().is_symlink()) {
            return Err("notification database must be a regular file".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            fs::OpenOptions::new()
                .write(true)
                .create(true)
                .mode(0o600)
                .open(&file)?;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o600))?;
        }
        let db = Connection::open(file)?;
        db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA busy_timeout=4000;
          CREATE TABLE IF NOT EXISTS vapid(id INTEGER PRIMARY KEY CHECK(id=1),key BLOB NOT NULL);
          CREATE TABLE IF NOT EXISTS devices(id INTEGER PRIMARY KEY,endpoint TEXT UNIQUE NOT NULL,auth TEXT NOT NULL,p256dh TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS follows(device INTEGER REFERENCES devices ON DELETE CASCADE,token TEXT,since INTEGER,PRIMARY KEY(device,token));
          CREATE INDEX IF NOT EXISTS follows_token ON follows(token,since);
          CREATE TABLE IF NOT EXISTS delivery(device INTEGER REFERENCES devices ON DELETE CASCADE,event TEXT,expires INTEGER,retry INTEGER,PRIMARY KEY(device,event));
          CREATE TABLE IF NOT EXISTS tests(endpoint TEXT PRIMARY KEY,auth TEXT,p256dh TEXT,receipt TEXT UNIQUE,due INTEGER,state TEXT,expires INTEGER);")?;
        let rng = SystemRandom::new();
        let stored: Option<Vec<u8>> = db
            .query_row("SELECT key FROM vapid WHERE id=1", [], |r| r.get(0))
            .optional()?;
        let bytes = if let Some(bytes) = stored {
            bytes
        } else {
            let generated = signature::EcdsaKeyPair::generate_pkcs8(
                &signature::ECDSA_P256_SHA256_FIXED_SIGNING,
                &rng,
            )
            .map_err(|_| "VAPID key generation failed")?;
            db.execute(
                "INSERT OR IGNORE INTO vapid VALUES(1,?)",
                [generated.as_ref()],
            )?;
            db.query_row("SELECT key FROM vapid WHERE id=1", [], |r| r.get(0))?
        };
        let key = signature::EcdsaKeyPair::from_pkcs8(
            &signature::ECDSA_P256_SHA256_FIXED_SIGNING,
            &bytes,
            &rng,
        )
        .map_err(|_| "invalid stored VAPID key")?;
        let tls = ureq::tls::TlsConfig::builder()
            .unversioned_rustls_crypto_provider(Arc::new(
                rustls::crypto::aws_lc_rs::default_provider(),
            ))
            .build();
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(8)))
            .max_redirects(0)
            .max_redirects_will_error(true)
            .http_status_as_error(false)
            .tls_config(tls)
            .build()
            .into();
        Ok(Self {
            db: Mutex::new(db),
            subject: subject.into(),
            name,
            icon,
            key,
            agent,
            events,
        })
    }
    fn public_key(&self) -> String {
        B64.encode(self.key.public_key().as_ref())
    }
    fn authorization(&self, endpoint: &str) -> Result<String> {
        let claims = json!({"aud":Url::parse(endpoint)?.origin().ascii_serialization(),
            "exp":now()/1000+12*3600,"sub":self.subject});
        let jwt = format!(
            "{}.{}",
            B64.encode(br#"{"typ":"JWT","alg":"ES256"}"#),
            B64.encode(claims.to_string())
        );
        let sig = self
            .key
            .sign(&SystemRandom::new(), jwt.as_bytes())
            .map_err(|_| "VAPID signing failed")?;
        Ok(format!(
            "vapid t={}.{}, k={}",
            jwt,
            B64.encode(sig.as_ref()),
            self.public_key()
        ))
    }
    fn send(&self, sub: &Subscription, mut payload: Value, ttl: i64) -> Result<u16> {
        if !sub.valid() {
            return Err("invalid subscription".into());
        }
        if let Some(icon) = &self.icon {
            payload["icon"] = json!(icon);
        }
        let body = encrypted(sub, payload.to_string().as_bytes())?;
        let response = self
            .agent
            .post(&sub.endpoint)
            .header("Authorization", self.authorization(&sub.endpoint)?)
            .header("Content-Encoding", "aes128gcm")
            .header("Content-Type", "application/octet-stream")
            .header("TTL", ttl.max(1).to_string())
            .header("Urgency", "high")
            .send(body)?;
        Ok(response.status().as_u16())
    }
    pub(crate) fn api(&self, data: &Value) -> Result<Option<Value>> {
        let t = now();
        let mut db = self.db.lock().map_err(|_| "push database lock poisoned")?;
        let action = data["action"].as_str().unwrap_or("");
        if action == "key" {
            return Ok(Some(json!({"publicKey":self.public_key()})));
        }
        if action == "displayed" {
            if let Some(receipt) = data["receipt"].as_str().filter(|s| s.len() == 22) {
                db.execute("UPDATE tests SET state='displayed' WHERE receipt=? AND expires>? AND state IN ('sending','accepted','failed')",params![receipt,t])?;
            }
            return Ok(Some(json!({"ok":true})));
        }
        let Some(sub) = Subscription::parse(&data["subscription"]) else {
            return Ok(None);
        };
        let tx = db.transaction()?;
        let existing: Option<(i64, String, String)> = tx
            .query_row(
                "SELECT id,auth,p256dh FROM devices WHERE endpoint=?",
                [&sub.endpoint],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if existing
            .as_ref()
            .is_some_and(|(_, a, k)| a != &sub.auth || k != &sub.p256dh)
        {
            return Ok(None);
        }
        let previous: Option<(String, String, i64, String)> = tx
            .query_row(
                "SELECT auth,p256dh,due,state FROM tests WHERE endpoint=? AND expires>?",
                params![sub.endpoint, t],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        if previous
            .as_ref()
            .is_some_and(|(a, k, _, _)| a != &sub.auth || k != &sub.p256dh)
        {
            return Ok(None);
        }
        if action == "test" || action == "status" {
            if action == "status"
                || previous
                    .as_ref()
                    .is_some_and(|(_, _, due, _)| t < due + 40_000)
            {
                return Ok(Some(previous.map_or(
                    json!({"state":"none"}),
                    |(_, _, due, state)| json!({"state":state,"due":due}),
                )));
            }
            let count: i64 =
                tx.query_row("SELECT count(*) FROM tests WHERE expires>?", [t], |r| {
                    r.get(0)
                })?;
            if previous.is_none() && count >= 1000 {
                return Ok(None);
            }
            let due = t + 20_000;
            tx.execute(
                "INSERT OR REPLACE INTO tests VALUES(?,?,?,?,?,'queued',?)",
                params![
                    sub.endpoint,
                    sub.auth,
                    sub.p256dh,
                    B64.encode(random::<16>()?),
                    due,
                    t + LIFETIME
                ],
            )?;
            tx.commit()?;
            return Ok(Some(json!({"state":"queued","due":due})));
        }
        if !action.is_empty() {
            return Ok(None);
        }
        let Some(tokens) = data["tokens"].as_array().filter(|items| items.len() <= 500) else {
            return Ok(None);
        };
        let mut wanted = BTreeSet::new();
        for token in tokens {
            let Some(token) = token.as_str().filter(|s| valid_token(s)) else {
                return Ok(None);
            };
            if token == "*" && tokens.len() != 1 {
                return Ok(None);
            }
            wanted.insert(token);
        }
        if wanted.is_empty() {
            if let Some((id, _, _)) = existing {
                tx.execute("DELETE FROM devices WHERE id=?", [id])?;
            }
        } else {
            let id = if let Some((id, _, _)) = existing {
                id
            } else {
                let count: i64 = tx.query_row("SELECT count(*) FROM devices", [], |r| r.get(0))?;
                if count >= 1000 {
                    return Ok(None);
                }
                tx.execute(
                    "INSERT INTO devices(endpoint,auth,p256dh) VALUES(?,?,?)",
                    params![sub.endpoint, sub.auth, sub.p256dh],
                )?;
                tx.last_insert_rowid()
            };
            let list = json!(wanted).to_string();
            tx.execute("DELETE FROM follows WHERE device=? AND token NOT IN (SELECT value FROM json_each(?))",params![id,list])?;
            for token in wanted {
                tx.execute(
                    "INSERT OR IGNORE INTO follows VALUES(?,?,?)",
                    params![id, token, t],
                )?;
            }
        }
        if data["cancelTest"] == true || tokens.is_empty() {
            tx.execute(
                "DELETE FROM tests WHERE endpoint=? AND auth=?",
                params![sub.endpoint, sub.auth],
            )?;
        }
        tx.commit()?;
        Ok(Some(json!({"ok":true})))
    }
    pub(crate) fn has_work(&self) -> Result<bool> {
        let db = self.db.lock().map_err(|_| "push database lock poisoned")?;
        let t = now();
        db.execute("DELETE FROM delivery WHERE expires<=?", [t])?;
        db.execute("DELETE FROM tests WHERE expires<=?", [t])?;
        db.execute(
            "UPDATE tests SET state='failed' WHERE state IN ('queued','sending') AND due<?",
            [t - 60_000],
        )?;
        Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM follows) OR EXISTS(SELECT 1 FROM tests WHERE state='queued' AND due<=?)",[t],|r|r.get(0))?)
    }
    pub(crate) fn dispatch(&self, events: &[Value]) -> Result<()> {
        let t = now();
        // No network I/O under either the application DB lock or push DB lock.
        let tests: Vec<(Subscription, String)> = {
            let db = self.db.lock().map_err(|_| "push database lock poisoned")?;
            let mut q=db.prepare("UPDATE tests SET state='sending' WHERE receipt IN (SELECT receipt FROM tests WHERE due<=? AND state='queued' LIMIT 4) RETURNING endpoint,auth,p256dh,receipt")?;
            q.query_map([t], |r| {
                Ok((
                    Subscription {
                        endpoint: r.get(0)?,
                        auth: r.get(1)?,
                        p256dh: r.get(2)?,
                    },
                    r.get(3)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?
        };
        for (sub, receipt) in tests {
            let code=self.send(&sub,json!({"title":format!("{} · Push test",self.name),"body":format!("Your browser received a push from {}.",self.name),"href":"/forecasts","tag":"spark-push-test","receipt":receipt}),90).unwrap_or(0);
            let state = if (200..300).contains(&code) {
                "accepted"
            } else if matches!(code, 404 | 410) {
                "expired"
            } else {
                "failed"
            };
            let db = self.db.lock().map_err(|_| "push database lock poisoned")?;
            db.execute(
                "UPDATE tests SET state=? WHERE receipt=? AND state='sending'",
                params![state, receipt],
            )?;
            if state == "expired" {
                db.execute(
                    "DELETE FROM devices WHERE endpoint=? AND auth=?",
                    params![sub.endpoint, sub.auth],
                )?;
            }
        }
        let mut remaining = 20;
        for event in events {
            let Some(id) = event["id"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() < 100)
            else {
                continue;
            };
            let Some(token) = event["token"]
                .as_str()
                .filter(|s| valid_token(s) && *s != "*")
            else {
                continue;
            };
            let Some(at) = event["at_ms"].as_i64() else {
                continue;
            };
            if at > t || at + LIFETIME <= t {
                continue;
            }
            let Some(href) = event["href"].as_str().filter(|s| crate::local_redirect(s)) else {
                continue;
            };
            let Some(title) = event["title"].as_str().filter(|s| s.len() < 500) else {
                continue;
            };
            let Some(body) = event["body"].as_str().filter(|s| s.len() < 2000) else {
                continue;
            };
            let targets: Vec<(i64, Subscription)> = {
                let mut db = self.db.lock().map_err(|_| "push database lock poisoned")?;
                let tx = db.transaction()?;
                let selected = {
                    let mut q=tx.prepare("SELECT DISTINCT d.id,d.endpoint,d.auth,d.p256dh FROM devices d JOIN follows f ON f.device=d.id LEFT JOIN delivery s ON s.device=d.id AND s.event=? WHERE f.token IN ('*',?) AND f.since<=? AND (s.device IS NULL OR s.retry<=?) LIMIT ?")?;
                    q.query_map(params![id, token, at, t, remaining], |r| {
                        Ok((
                            r.get(0)?,
                            Subscription {
                                endpoint: r.get(1)?,
                                auth: r.get(2)?,
                                p256dh: r.get(3)?,
                            },
                        ))
                    })?
                    .collect::<std::result::Result<Vec<_>, _>>()?
                };
                let mut claimed = Vec::new();
                for (device, sub) in selected {
                    if tx.execute("INSERT INTO delivery VALUES(?,?,?,?) ON CONFLICT(device,event) DO UPDATE SET retry=excluded.retry WHERE delivery.retry<=?",
                        params![device,id,at+LIFETIME,t+60_000,t])?>0{claimed.push((device,sub));}
                }
                tx.commit()?;
                claimed
            };
            for (device, sub) in targets {
                // Recheck the opt-in immediately before delivery.
                let allowed = {
                    let db = self.db.lock().map_err(|_| "push database lock poisoned")?;
                    db.query_row("SELECT EXISTS(SELECT 1 FROM follows WHERE device=? AND token IN ('*',?) AND since<=?)",params![device,token,at],|r|r.get::<_,bool>(0))?
                };
                if !allowed || now() >= at + LIFETIME {
                    continue;
                }
                let code=self.send(&sub,json!({"title":title,"body":body,"href":href,"tag":format!("spark-notice-{id}")}),((at+LIFETIME-now())/1000).max(1)).unwrap_or(0);
                let db = self.db.lock().map_err(|_| "push database lock poisoned")?;
                if matches!(code, 404 | 410) {
                    db.execute(
                        "DELETE FROM devices WHERE id=? AND endpoint=?",
                        params![device, sub.endpoint],
                    )?;
                } else if (200..300).contains(&code) || matches!(code, 400 | 413) {
                    db.execute(
                        "UPDATE delivery SET retry=NULL WHERE device=? AND event=?",
                        params![device, id],
                    )?;
                }
                remaining -= 1;
                if remaining <= 0 {
                    return Ok(());
                }
            }
        }
        Ok(())
    }
}
fn valid_token(s: &str) -> bool {
    s == "*"
        || s.len() <= 200
            && s.split_once(':').is_some_and(|(a, b)| {
                !a.is_empty()
                    && !b.is_empty()
                    && s.bytes().all(|c| {
                        c.is_ascii_alphanumeric() || matches!(c, b':' | b'-' | b'_' | b'.')
                    })
            })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::hkdf;
    struct Length(usize);
    impl hkdf::KeyType for Length {
        fn len(&self) -> usize {
            self.0
        }
    }
    // Independent receiver via the library's HKDF API, not sender helper code.
    #[test]
    fn web_push_round_trip_and_vapid_signature() {
        let rng = SystemRandom::new();
        let receiver =
            agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &rng).unwrap();
        let receiver_pk = receiver.compute_public_key().unwrap();
        let auth = [7u8; 16];
        let sub = Subscription {
            endpoint: "https://fcm.googleapis.com/fcm/send/offline-test".into(),
            p256dh: B64.encode(receiver_pk.as_ref()),
            auth: B64.encode(auth),
        };
        let message = br#"{"title":"offline interoperability check"}"#;
        let encoded = encrypted(&sub, message).unwrap();
        assert_eq!(&encoded[16..20], &4096_u32.to_be_bytes());
        assert_eq!(encoded[20], 65);
        let sender_pk = &encoded[21..86];
        let shared = agreement::agree_ephemeral(
            receiver,
            &agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, sender_pk),
            |s| s.to_vec(),
        )
        .unwrap();
        let mut info = b"WebPush: info\0".to_vec();
        info.extend(receiver_pk.as_ref());
        info.extend(sender_pk);
        let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, &auth);
        let prk = salt.extract(&shared);
        let mut ikm = [0u8; 32];
        prk.expand(&[&info], Length(32))
            .unwrap()
            .fill(&mut ikm)
            .unwrap();
        let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, &encoded[..16]);
        let prk = salt.extract(&ikm);
        let mut cek = [0u8; 16];
        let mut nonce = [0u8; 12];
        prk.expand(&[b"Content-Encoding: aes128gcm\0"], Length(16))
            .unwrap()
            .fill(&mut cek)
            .unwrap();
        prk.expand(&[b"Content-Encoding: nonce\0"], Length(12))
            .unwrap()
            .fill(&mut nonce)
            .unwrap();
        let key = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_128_GCM, &cek).unwrap());
        let mut ciphertext = encoded[86..].to_vec();
        let clear = key
            .open_in_place(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::empty(),
                &mut ciphertext,
            )
            .unwrap();
        assert_eq!(clear.last(), Some(&2));
        assert_eq!(&clear[..clear.len() - 1], message);
        let folder = std::env::temp_dir().join(format!(
            "spark-push-test-{}",
            B64.encode(random::<12>().unwrap())
        ));
        fs::create_dir(&folder).unwrap();
        let push = Push::open(
            &folder,
            &json!({"subject":"https://example.invalid/contact"}),
            Sql::new("SELECT 1"),
        )
        .unwrap();
        let authorization = push.authorization(&sub.endpoint).unwrap();
        let (jwt, public) = authorization
            .strip_prefix("vapid t=")
            .unwrap()
            .split_once(", k=")
            .unwrap();
        let (signed, sig) = jwt.rsplit_once('.').unwrap();
        signature::UnparsedPublicKey::new(
            &signature::ECDSA_P256_SHA256_FIXED,
            B64.decode(public).unwrap(),
        )
        .verify(signed.as_bytes(), &B64.decode(sig).unwrap())
        .unwrap();
        let claims: Value =
            serde_json::from_slice(&B64.decode(signed.split('.').nth(1).unwrap()).unwrap())
                .unwrap();
        assert_eq!(claims["aud"], "https://fcm.googleapis.com");
        assert!(claims["exp"].as_i64().unwrap() > now() / 1000);
        assert!(Subscription::parse(&json!({"endpoint":"https://example.invalid/not-a-push-server","keys":{"auth":sub.auth,"p256dh":sub.p256dh}})).is_none());
        let browser = json!({"endpoint":sub.endpoint,"keys":{"auth":sub.auth,"p256dh":sub.p256dh}});
        assert!(
            push.api(&json!({"subscription":browser,"tokens":["cmc:1"]}))
                .unwrap()
                .is_some()
        );
        assert!(
            push.api(&json!({"action":"test","subscription":browser}))
                .unwrap()
                .unwrap()["state"]
                == "queued"
        );
        assert!(
            push.api(&json!({"subscription":browser,"tokens":[],"cancelTest":true}))
                .unwrap()
                .is_some()
        );
        assert!(!push.has_work().unwrap()); // No outbound send was attempted.
        drop(push);
        fs::remove_dir_all(folder).unwrap();
    }
}
