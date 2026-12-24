//! SMTP delivery from a transactional outbox. The default app has no transport.
use crate::Result;
use lettre::{
    Message, SmtpTransport, Transport, message::Mailbox,
    transport::smtp::authentication::Credentials,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::Value;
use std::{env, sync::Mutex, time::Duration};

pub struct MailMessage<'a> {
    pub to: &'a str,
    pub subject: &'a str,
    pub text: &'a str,
}

pub fn queue_mail(tx: &Transaction<'_>, msg: MailMessage<'_>) -> Result<i64> {
    let _recipient: Mailbox = msg.to.parse()?;
    if msg.subject.chars().any(char::is_control) || msg.subject.trim().is_empty() {
        return Err("invalid mail subject".into());
    }
    tx.execute(
        "INSERT INTO spark_mail_outbox (recipient, subject, body) VALUES (?1,?2,?3)",
        [msg.to, msg.subject, msg.text],
    )?;
    Ok(tx.last_insert_rowid())
}

pub(crate) struct Mailer {
    transport: MailTransport,
    from: Mailbox,
}

enum MailTransport {
    Smtp(SmtpTransport),
    Webhook {
        agent: ureq::Agent,
        url: String,
        headers: std::collections::BTreeMap<String, String>,
    },
}
struct Item {
    id: i64,
    to: String,
    subject: String,
    text: String,
    attempt: u32,
}

impl Mailer {
    pub fn configure(
        cfg: &Value,
        db: &Connection,
        pg: Option<&crate::postgres_db::Pg>,
    ) -> Result<Option<Self>> {
        if cfg.is_null() || cfg == &Value::Bool(false) {
            return Ok(None);
        }
        let object = cfg
            .as_object()
            .ok_or("HTML mode mail expects an SMTP or HTTPS webhook configuration object")?;
        for key in object.keys() {
            if !matches!(
                key.as_str(),
                "host" | "port" | "from" | "tls" | "username" | "password" | "url" | "headers"
            ) {
                return Err(format!("unsupported mail option: {key}").into());
            }
        }
        let from: Mailbox = cfg["from"]
            .as_str()
            .ok_or("mail.from is required")?
            .parse()?;
        let transport = if let Some(raw) = cfg["url"].as_str() {
            if !cfg["host"].is_null() || !cfg["username"].is_null() || !cfg["password"].is_null() {
                return Err("choose SMTP or webhook mail, not both".into());
            }
            let url = url::Url::parse(raw)?;
            let loopback = matches!(url.host(),Some(url::Host::Ipv4(ip)) if ip.is_loopback())
                || matches!(url.host(),Some(url::Host::Ipv6(ip)) if ip.is_loopback());
            if (!url.scheme().eq("https") && !(url.scheme() == "http" && loopback))
                || !url.username().is_empty()
                || url.password().is_some()
                || url.fragment().is_some()
            {
                return Err("mail webhook needs HTTPS (or literal loopback for tests) without credentials/fragments".into());
            }
            let mut headers = std::collections::BTreeMap::new();
            if let Some(object) = cfg["headers"].as_object() {
                for (key, value) in object {
                    let key = key.to_ascii_lowercase();
                    axum::http::HeaderName::from_bytes(key.as_bytes())?;
                    if matches!(
                        key.as_str(),
                        "host"
                            | "cookie"
                            | "content-type"
                            | "content-length"
                            | "transfer-encoding"
                            | "connection"
                    ) {
                        return Err("unsafe mail webhook header".into());
                    }
                    let value = value
                        .as_str()
                        .ok_or("mail webhook headers must be strings")?;
                    let value = if value.starts_with("ENV.") {
                        secret(&Value::String(value.into()))?.ok_or("missing header secret")?
                    } else if matches!(key.as_str(), "authorization" | "x-api-key") {
                        return Err("mail webhook credentials must use ENV.NAME".into());
                    } else {
                        value.to_owned()
                    };
                    axum::http::HeaderValue::from_str(&value)?;
                    headers.insert(key, value);
                }
            }
            let tls = ureq::tls::TlsConfig::builder()
                .unversioned_rustls_crypto_provider(std::sync::Arc::new(
                    rustls::crypto::aws_lc_rs::default_provider(),
                ))
                .build();
            let agent = ureq::Agent::config_builder()
                .timeout_global(Some(Duration::from_secs(5)))
                .max_redirects(0)
                .max_redirects_will_error(true)
                .tls_config(tls)
                .build()
                .into();
            MailTransport::Webhook {
                agent,
                url: url.into(),
                headers,
            }
        } else {
            let host = cfg["host"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() < 254)
                .ok_or("mail.host is required")?;
            let tls = cfg["tls"].as_str().unwrap_or("starttls");
            let mut builder = match tls {
                "starttls" => SmtpTransport::starttls_relay(host)?,
                "implicit" => SmtpTransport::relay(host)?,
                "loopback-test"
                    if matches!(host, "127.0.0.1" | "::1")
                        && cfg["username"].is_null()
                        && cfg["password"].is_null() =>
                {
                    SmtpTransport::builder_dangerous(host)
                }
                _ => {
                    return Err(
                        "mail.tls must be starttls, implicit, or unauthenticated loopback-test"
                            .into(),
                    );
                }
            }
            .timeout(Some(Duration::from_secs(5)));
            if let Some(port) = cfg["port"].as_u64() {
                builder = builder.port(
                    u16::try_from(port)
                        .ok()
                        .filter(|n| *n != 0)
                        .ok_or("invalid SMTP port")?,
                );
            } else if !cfg["port"].is_null() {
                return Err("invalid SMTP port".into());
            }
            match (secret(&cfg["username"])?, secret(&cfg["password"])?) {
                (Some(user), Some(password)) => {
                    builder = builder.credentials(Credentials::new(user, password))
                }
                (None, None) => {}
                _ => return Err("mail credentials require both username and password".into()),
            }
            MailTransport::Smtp(builder.build())
        };
        let common = "recipient TEXT NOT NULL CHECK(length(recipient) BETWEEN 3 AND 254),
            subject TEXT NOT NULL CHECK(length(subject) BETWEEN 1 AND 200),
            body TEXT NOT NULL CHECK(length(body) <= 65536),
            state TEXT NOT NULL DEFAULT 'pending', attempts INTEGER NOT NULL DEFAULT 0,
            retry_at BIGINT NOT NULL DEFAULT 0, sent_at BIGINT";
        let pk = if pg.is_some() {
            "BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY"
        } else {
            "INTEGER PRIMARY KEY AUTOINCREMENT"
        };
        let schema = format!(
            "CREATE TABLE IF NOT EXISTS spark_mail_outbox (id {pk},{common});
            CREATE INDEX IF NOT EXISTS spark_mail_pending ON spark_mail_outbox(state,retry_at);"
        );
        if let Some(pg) = pg {
            pg.apply_schema(&schema)?;
        } else {
            db.execute_batch(&schema)?;
        }
        Ok(Some(Self { from, transport }))
    }

    pub fn process_one(&self, db: &Mutex<Connection>) -> Result<()> {
        let item = {
            let mut db = db.lock().map_err(|_| "mail DB lock poisoned")?;
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let item = tx
                .query_row(
                    "SELECT id, recipient, subject, body, attempts
                FROM spark_mail_outbox WHERE state='pending' AND retry_at <= unixepoch()
                ORDER BY id LIMIT 1",
                    [],
                    |r| {
                        Ok(Item {
                            id: r.get(0)?,
                            to: r.get(1)?,
                            subject: r.get(2)?,
                            text: r.get(3)?,
                            attempt: r.get(4)?,
                        })
                    },
                )
                .optional()?;
            if let Some(item) = &item {
                // If the daemon stops mid-send, expire the lease and retry with
                // the same Message-ID. SMTP cannot guarantee exactly-once delivery.
                tx.execute(
                    "UPDATE spark_mail_outbox SET retry_at=unixepoch()+60 WHERE id=?1",
                    [item.id],
                )?;
            }
            tx.commit()?;
            item
        };
        let Some(item) = item else {
            return Ok(());
        };
        let sent = self.send(&item).is_ok();
        let db = db.lock().map_err(|_| "mail DB lock poisoned")?;
        if sent {
            db.execute("UPDATE spark_mail_outbox SET state='sent',sent_at=unixepoch(),attempts=attempts+1 WHERE id=?1", [item.id])?;
        } else {
            let attempt = item.attempt.saturating_add(1);
            let state = if attempt >= 5 { "failed" } else { "pending" };
            let wait = 15_i64 * (1 << attempt.min(6));
            db.execute("UPDATE spark_mail_outbox SET state=?2,retry_at=unixepoch()+?3,attempts=?4 WHERE id=?1",
                params![item.id,state,wait,attempt])?;
            eprintln!(
                "Mail delivery attempt failed (outbox {}, attempt {})",
                item.id, attempt
            );
        }
        Ok(())
    }

    pub fn process_postgres(&self, pg: &crate::postgres_db::Pg) -> Result<()> {
        let item = {
            let mut connection = pg.connect()?;
            let mut tx = connection.transaction()?;
            let item = tx
                .query_opt(
                    "SELECT id,recipient,subject,body,attempts FROM spark_mail_outbox
                WHERE state='pending' AND retry_at<=extract(epoch from clock_timestamp())::bigint
                ORDER BY id LIMIT 1 FOR UPDATE SKIP LOCKED",
                    &[],
                )?
                .map(|row| Item {
                    id: row.get(0),
                    to: row.get(1),
                    subject: row.get(2),
                    text: row.get(3),
                    attempt: u32::try_from(row.get::<_, i32>(4)).unwrap_or_default(),
                });
            if let Some(item) = &item {
                tx.execute("UPDATE spark_mail_outbox SET retry_at=extract(epoch from clock_timestamp())::bigint+60 WHERE id=$1",&[&item.id])?;
            }
            tx.commit()?;
            item
        };
        let Some(item) = item else {
            return Ok(());
        };
        let sent = self.send(&item).is_ok();
        let mut client = pg.connect()?;
        if sent {
            client.execute("UPDATE spark_mail_outbox SET state='sent',sent_at=extract(epoch from clock_timestamp())::bigint,attempts=attempts+1 WHERE id=$1",&[&item.id])?;
        } else {
            let attempt = item.attempt.saturating_add(1);
            let state = if attempt >= 5 { "failed" } else { "pending" };
            let wait = 15_i64 * (1 << attempt.min(6));
            client.execute("UPDATE spark_mail_outbox SET state=$2,retry_at=extract(epoch from clock_timestamp())::bigint+$3,attempts=attempts+1 WHERE id=$1",&[&item.id,&state,&wait])?;
            eprintln!(
                "Mail delivery attempt failed (outbox {}, attempt {})",
                item.id, attempt
            );
        }
        Ok(())
    }

    fn send(&self, item: &Item) -> Result<()> {
        if item.subject.chars().any(char::is_control) {
            return Err("invalid mail subject".into());
        }
        let to: Mailbox = item.to.parse()?;
        let id = format!("<spark-outbox-{}@{}>", item.id, self.from.email.domain());
        match &self.transport {
            MailTransport::Smtp(transport) => {
                let message = Message::builder()
                    .from(self.from.clone())
                    .to(to)
                    .message_id(Some(id))
                    .subject(&item.subject)
                    .body(item.text.clone())?;
                transport.send(&message)?;
            }
            MailTransport::Webhook {
                agent,
                url,
                headers,
            } => {
                let mut request = agent
                    .post(url)
                    .header("Content-Type", "application/json")
                    .header("X-Spark-Message-Id", &id);
                for (key, value) in headers {
                    request = request.header(key, value);
                }
                let body=serde_json::json!({"from":self.from.to_string(),"to":item.to,"subject":item.subject,"text":item.text}).to_string();
                let response = request.send(&body)?;
                if !response.status().is_success() {
                    return Err("mail webhook rejected message".into());
                }
            }
        }
        Ok(())
    }
}

fn secret(value: &Value) -> Result<Option<String>> {
    if value.is_null() {
        return Ok(None);
    }
    let key = value
        .as_str()
        .and_then(|s| s.strip_prefix("ENV."))
        .filter(|key| {
            !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
        .ok_or("SMTP credentials must be ENV.NAME references")?;
    Ok(Some(env::var(key).map_err(|_| {
        format!("SMTP credential {key} is unavailable")
    })?))
}
