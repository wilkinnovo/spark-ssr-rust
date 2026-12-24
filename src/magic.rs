//! Opt-in passwordless sign-in. A confirmation POST consumes a short-lived
//! token; previews and email security scanners can safely GET the link.
use crate::{Result, postgres_db::Pg};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::sync::Mutex;
use url::Url;

pub(crate) struct Magic {
    base: Url,
}

struct Claim {
    id: i64,
    digest: Vec<u8>,
    identity: String,
    link: String,
}

impl Magic {
    pub(crate) fn configure(
        cfg: &Value,
        mail: bool,
        sqlite: &Connection,
        pg: Option<&Pg>,
    ) -> Result<Option<Self>> {
        if cfg.is_null() || cfg == &Value::Bool(false) {
            return Ok(None);
        }
        if !mail {
            return Err("auth.magicLink requires an explicitly configured mail transport".into());
        }
        let object = cfg.as_object().ok_or("auth.magicLink needs a baseUrl")?;
        if object.keys().any(|key| key != "baseUrl") {
            return Err("unsupported magic link option".into());
        }
        let base = Url::parse(
            cfg["baseUrl"]
                .as_str()
                .ok_or("auth.magicLink.baseUrl is required")?,
        )?;
        let loopback = base.host_str().is_some_and(|s| {
            s == "localhost"
                || s.trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        });
        if !(base.scheme() == "https" || base.scheme() == "http" && loopback)
            || base.host().is_none()
            || base.path() != "/"
            || base.query().is_some()
            || base.fragment().is_some()
            || !base.username().is_empty()
            || base.password().is_some()
        {
            return Err(
                "auth.magicLink.baseUrl must be an HTTPS origin (HTTP only on loopback)".into(),
            );
        }
        if let Some(pg) = pg {
            pg.apply_schema("CREATE TABLE IF NOT EXISTS __spark_magic_tokens (
                id BIGINT NOT NULL, identity TEXT NOT NULL, digest BYTEA PRIMARY KEY, expires BIGINT NOT NULL
            ); CREATE INDEX IF NOT EXISTS spark_magic_identity ON __spark_magic_tokens(id);")?;
        } else {
            sqlite.execute_batch("CREATE TABLE IF NOT EXISTS __spark_magic_tokens (
                id INTEGER NOT NULL, identity TEXT NOT NULL, digest BLOB PRIMARY KEY, expires INTEGER NOT NULL
            ); CREATE INDEX IF NOT EXISTS spark_magic_identity ON __spark_magic_tokens(id);")?;
        }
        Ok(Some(Self { base }))
    }

    fn claim(&self, id: i64, identity: &str) -> Result<Claim> {
        let mut random = [0_u8; 32];
        getrandom::getrandom(&mut random)?;
        let token: String = random.into_iter().map(|b| format!("{b:02x}")).collect();
        let digest = Sha256::digest(token.as_bytes()).to_vec();
        let mut url = self.base.join("login/magic")?;
        url.query_pairs_mut().append_pair("token", &token);
        Ok(Claim {
            id,
            digest,
            identity: identity.into(),
            link: format!("Open this link to confirm sign-in. It expires in 10 minutes.\n\n{url}"),
        })
    }

    pub(crate) fn issue(
        &self,
        sqlite: &Mutex<Connection>,
        pg: Option<&Pg>,
        id: i64,
        identity: &str,
    ) -> Result<()> {
        let claim = self.claim(id, identity)?;
        let subject = "Your Spark sign-in link";
        if let Some(pg) = pg {
            let mut client = pg.connect()?;
            let mut tx = client.transaction()?;
            tx.query_one("SELECT pg_advisory_xact_lock($1)", &[&claim.id])?;
            tx.execute("DELETE FROM __spark_magic_tokens WHERE id=$1 OR expires<extract(epoch from clock_timestamp())::bigint",&[&claim.id])?;
            tx.execute("INSERT INTO __spark_magic_tokens VALUES ($1,$2,$3,extract(epoch from clock_timestamp())::bigint+600)",
                &[&claim.id,&claim.identity,&claim.digest])?;
            tx.execute(
                "INSERT INTO spark_mail_outbox (recipient,subject,body) VALUES ($1,$2,$3)",
                &[&claim.identity, &subject, &claim.link],
            )?;
            tx.commit()?;
        } else {
            let mut db = sqlite.lock().map_err(|_| "auth DB lock poisoned")?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute(
                "DELETE FROM __spark_magic_tokens WHERE id=?1 OR expires<unixepoch()",
                [claim.id],
            )?;
            tx.execute(
                "INSERT INTO __spark_magic_tokens VALUES (?1,?2,?3,unixepoch()+600)",
                params![claim.id, claim.identity, claim.digest],
            )?;
            crate::mail::queue_mail(
                &tx,
                crate::mail::MailMessage {
                    to: &claim.identity,
                    subject,
                    text: &claim.link,
                },
            )?;
            tx.commit()?;
        }
        Ok(())
    }

    pub(crate) fn valid_token(token: &str) -> bool {
        token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit())
    }

    pub(crate) fn consume(
        &self,
        sqlite: &Mutex<Connection>,
        pg: Option<&Pg>,
        token: &str,
    ) -> Result<Option<(i64, String)>> {
        if !Self::valid_token(token) {
            return Ok(None);
        }
        let digest = Sha256::digest(token.as_bytes()).to_vec();
        if let Some(pg) = pg {
            let mut client = pg.connect()?;
            Ok(client.query_opt("DELETE FROM __spark_magic_tokens WHERE digest=$1 AND expires>=extract(epoch from clock_timestamp())::bigint RETURNING id,identity",&[&digest])?
                .map(|r|(r.get(0),r.get(1))))
        } else {
            let db = sqlite.lock().map_err(|_| "auth DB lock poisoned")?;
            Ok(db.query_row("DELETE FROM __spark_magic_tokens WHERE digest=?1 AND expires>=unixepoch() RETURNING id,identity",
                [digest],|r|Ok((r.get(0)?,r.get(1)?))).optional()?)
        }
    }
}
