//! Explicit PostgreSQL SQL bindings. Named parameters never interpolate client values.
use crate::{
    Result,
    sql::{Input, Sql},
};
use bytes::BytesMut;
use postgres::{
    Client, NoTls,
    config::SslMode,
    fallible_iterator::FallibleIterator,
    types::{Format, IsNull, ToSql, Type, to_sql_checked},
};
use postgres_native_tls::MakeTlsConnector;
use rusqlite::types::Value as SqlValue;
use serde_json::Value;
use std::{
    error::Error,
    ops::{Deref, DerefMut},
    sync::{Condvar, Mutex},
    time::{Duration, Instant},
};
use url::Url;

pub(crate) struct Pg {
    config: postgres::Config,
    plaintext_test: bool,
    tls: MakeTlsConnector,
    pool: Mutex<Pool>,
    available: Condvar,
    max_connections: usize,
}

#[derive(Default)]
struct Pool {
    idle: Vec<Client>,
    total: usize,
}

pub(crate) struct Lease<'a> {
    pg: &'a Pg,
    client: Option<Client>,
}
impl Deref for Lease<'_> {
    type Target = Client;
    fn deref(&self) -> &Client {
        self.client.as_ref().expect("checked out connection")
    }
}
impl DerefMut for Lease<'_> {
    fn deref_mut(&mut self) -> &mut Client {
        self.client.as_mut().expect("checked out connection")
    }
}
impl Drop for Lease<'_> {
    fn drop(&mut self) {
        let Some(client) = self.client.take() else {
            return;
        };
        if let Ok(mut pool) = self.pg.pool.lock() {
            if client.is_closed() {
                pool.total = pool.total.saturating_sub(1);
            } else {
                pool.idle.push(client);
            }
        }
        self.pg.available.notify_one();
    }
}
impl Drop for Pg {
    fn drop(&mut self) {
        // Synchronous postgres clients own runtimes. Drop the idle clients
        // on a plain thread if the Axum state happens to finish inside Tokio.
        if let Ok(pool) = self.pool.get_mut() {
            let idle = std::mem::take(&mut pool.idle);
            if !idle.is_empty() {
                if tokio::runtime::Handle::try_current().is_ok() {
                    std::thread::spawn(move || drop(idle));
                } else {
                    drop(idle);
                }
            }
        }
    }
}

#[derive(Debug)]
struct TextParam(Option<String>);
impl ToSql for TextParam {
    fn to_sql(
        &self,
        _: &Type,
        out: &mut BytesMut,
    ) -> std::result::Result<IsNull, Box<dyn Error + Sync + Send>> {
        if let Some(value) = &self.0 {
            out.extend_from_slice(value.as_bytes());
            Ok(IsNull::No)
        } else {
            Ok(IsNull::Yes)
        }
    }
    fn accepts(_: &Type) -> bool {
        true
    }
    fn encode_format(&self, _: &Type) -> Format {
        Format::Text
    }
    to_sql_checked!();
}

fn params(sql: &Sql, input: &Input) -> Result<Vec<TextParam>> {
    sql.values(input)?
        .into_iter()
        .map(|v| match v {
            SqlValue::Null => Ok(TextParam(None)),
            SqlValue::Text(v) => Ok(TextParam(Some(v))),
            SqlValue::Integer(v) => Ok(TextParam(Some(v.to_string()))),
            SqlValue::Real(v) => Ok(TextParam(Some(v.to_string()))),
            SqlValue::Blob(_) => Err("Spark PostgreSQL parameters must be scalar".into()),
        })
        .collect()
}

impl Pg {
    pub fn new(raw: &str, max_connections: usize) -> Result<Self> {
        let url = Url::parse(raw).map_err(|_| "invalid PostgreSQL database URL")?;
        if !matches!(url.scheme(), "postgres" | "postgresql") || url.host().is_none() {
            return Err("expected a PostgreSQL TCP database URL".into());
        }
        if url
            .query_pairs()
            .any(|(k, _)| !matches!(k.as_ref(), "sslmode" | "application_name"))
        {
            return Err(
                "PostgreSQL URL only accepts sslmode and application_name query options".into(),
            );
        }
        let loopback = url
            .host_str()
            .and_then(|host| {
                host.trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .ok()
            })
            .is_some_and(|ip| ip.is_loopback());
        let disabled = url
            .query_pairs()
            .any(|(key, value)| key == "sslmode" && value == "disable");
        if disabled && !loopback {
            return Err("PostgreSQL requires TLS outside literal loopback".into());
        }
        let mut config = raw
            .parse::<postgres::Config>()
            .map_err(|_| "invalid PostgreSQL connection configuration")?;
        config
            .ssl_mode(if disabled {
                SslMode::Disable
            } else {
                SslMode::Require
            })
            .connect_timeout(Duration::from_secs(5))
            .options("-c statement_timeout=5000 -c lock_timeout=2000");
        Ok(Self {
            config,
            plaintext_test: disabled,
            tls: MakeTlsConnector::new(native_tls::TlsConnector::new()?),
            pool: Mutex::new(Pool::default()),
            available: Condvar::new(),
            max_connections,
        })
    }

    fn new_connection(&self) -> Result<Client> {
        let result = if self.plaintext_test {
            self.config.connect(NoTls)
        } else {
            self.config.connect(self.tls.clone())
        };
        result.map_err(|err| format!("PostgreSQL connection failed: {err}").into())
    }

    pub fn connect(&self) -> Result<Lease<'_>> {
        let deadline = Instant::now() + Duration::from_secs(6);
        let mut pool = self
            .pool
            .lock()
            .map_err(|_| "PostgreSQL pool lock poisoned")?;
        loop {
            while let Some(client) = pool.idle.pop() {
                if !client.is_closed() {
                    return Ok(Lease {
                        pg: self,
                        client: Some(client),
                    });
                }
                pool.total -= 1;
            }
            if pool.total < self.max_connections {
                pool.total += 1;
                drop(pool);
                return match self.new_connection() {
                    Ok(client) => Ok(Lease {
                        pg: self,
                        client: Some(client),
                    }),
                    Err(err) => {
                        if let Ok(mut pool) = self.pool.lock() {
                            pool.total -= 1;
                        }
                        self.available.notify_one();
                        Err(err)
                    }
                };
            }
            let available = deadline.saturating_duration_since(Instant::now());
            if available.is_zero() {
                return Err("PostgreSQL pool checkout timed out".into());
            }
            let (next, _) = self
                .available
                .wait_timeout(pool, available)
                .map_err(|_| "PostgreSQL pool lock poisoned")?;
            pool = next;
        }
    }

    pub fn apply_schema(&self, schema: &str) -> Result<()> {
        let mut client = self.connect()?;
        let mut tx = client.transaction()?;
        tx.batch_execute(schema)?;
        tx.commit()?;
        Ok(())
    }

    pub fn validate(&self, sql: &Sql, read: bool) -> Result<()> {
        sql.validate_scopes()?;
        let mut client = self.connect()?;
        let statement = if read {
            wrapper(&sql.pg_text)
        } else {
            sql.pg_text.clone()
        };
        let stmt = client.prepare(&statement)?;
        if stmt.params().len() != sql.param_count() || (!read && !stmt.columns().is_empty()) {
            return Err(
                "PostgreSQL binding parameters do not match or the write returns rows".into(),
            );
        }
        Ok(())
    }

    pub fn read(&self, sql: &Sql, input: &Input) -> Result<Vec<Value>> {
        let mut client = self.connect()?;
        let arguments = params(sql, input)?;
        let mut tx = client.build_transaction().read_only(true).start()?;
        let mut result = Vec::new();
        let mut bytes = 0;
        {
            let mut rows = tx.query_raw(&wrapper(&sql.pg_text), arguments.iter())?;
            while let Some(row) = rows.next()? {
                if result.len() >= 1000 {
                    return Err("PostgreSQL query returned more than 1000 rows".into());
                }
                let mut value: Value = row.try_get(0)?;
                // Named public data must not accidentally serialize an identity
                // password/hash when a PostgreSQL SELECT * is used.
                fn remove_passwords(value: &mut Value) {
                    match value {
                        Value::Object(map) => {
                            map.retain(|k, _| {
                                !matches!(
                                    k.to_ascii_lowercase().as_str(),
                                    "password" | "password_hash" | "passhash"
                                )
                            });
                            for v in map.values_mut() {
                                remove_passwords(v);
                            }
                        }
                        Value::Array(items) => {
                            for item in items {
                                remove_passwords(item);
                            }
                        }
                        _ => {}
                    }
                }
                remove_passwords(&mut value);
                bytes += value.to_string().len();
                if bytes > 1024 * 1024 {
                    return Err("PostgreSQL output exceeds 1 MiB".into());
                }
                result.push(value);
            }
        }
        tx.commit()?;
        Ok(result)
    }
}

fn wrapper(sql: &str) -> String {
    let safe = sql.trim().trim_end_matches(';');
    format!("SELECT to_jsonb(spark_row) FROM ({safe}) AS spark_row LIMIT 1001")
}

pub(crate) fn execute_values(
    tx: &mut postgres::Transaction<'_>,
    sql: &str,
    values: &[SqlValue],
) -> Result<u64> {
    let params = values
        .iter()
        .map(|v| match v {
            SqlValue::Null => Ok(TextParam(None)),
            SqlValue::Text(v) => Ok(TextParam(Some(v.clone()))),
            SqlValue::Integer(v) => Ok(TextParam(Some(v.to_string()))),
            SqlValue::Real(v) => Ok(TextParam(Some(v.to_string()))),
            SqlValue::Blob(_) => Err("PostgreSQL generic fields must be scalar".into()),
        })
        .collect::<Result<Vec<_>>>()?;
    let args: Vec<&(dyn ToSql + Sync)> = params
        .iter()
        .map(|arg| arg as &(dyn ToSql + Sync))
        .collect();
    Ok(tx.execute(sql, &args)?)
}

pub(crate) fn json_values(
    tx: &mut postgres::Transaction<'_>,
    sql: &str,
    values: &[SqlValue],
    read: bool,
) -> Result<Vec<Value>> {
    let params = values
        .iter()
        .map(|v| match v {
            SqlValue::Null => Ok(TextParam(None)),
            SqlValue::Text(v) => Ok(TextParam(Some(v.clone()))),
            SqlValue::Integer(v) => Ok(TextParam(Some(v.to_string()))),
            SqlValue::Real(v) => Ok(TextParam(Some(v.to_string()))),
            SqlValue::Blob(_) => Err("PostgreSQL generic fields must be scalar".into()),
        })
        .collect::<Result<Vec<_>>>()?;
    let query = if read { wrapper(sql) } else { sql.to_owned() };
    let mut iterator = tx.query_raw(&query, params.iter())?;
    let mut found = Vec::new();
    let mut bytes = 0;
    while let Some(row) = iterator.next()? {
        if found.len() >= 1000 {
            return Err("too many PostgreSQL rows".into());
        }
        let value: Value = row.try_get(0)?;
        bytes += value.to_string().len();
        if bytes > 1024 * 1024 {
            return Err("PostgreSQL output exceeds 1 MiB".into());
        }
        found.push(value);
    }
    Ok(found)
}
