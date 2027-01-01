use crate::{Result, sql::Input};
use rusqlite::Transaction;
use serde_json::Value;
use std::collections::BTreeMap;

pub type DataFn = fn(&Input) -> Result<Value>;
pub type WriteFn = fn(&Transaction<'_>, &Input) -> Result<usize>;
pub type JobFn = fn(&Transaction<'_>, &JobInput<'_>) -> Result<()>;
pub type MiddlewareFn = fn(&MiddlewareInput<'_>) -> Result<MiddlewareAction>;

pub type DbSourceFn = fn(&ReadContext<'_>, &Input) -> Result<Value>;
pub type DbActionFn = fn(&mut WriteContext<'_, '_>, &Input) -> Result<usize>;
pub type DbJobFn = fn(&mut WriteContext<'_, '_>, &JobInput<'_>) -> Result<()>;

pub struct ReadContext<'a> {
    pub(crate) sqlite: &'a rusqlite::Connection,
    pub(crate) pg: Option<&'a crate::postgres_db::Pg>,
    pub(crate) protect: bool,
}
impl ReadContext<'_> {
    /// Parameterized read against the configured backend; no client SQL.
    pub fn query(&self, raw: &str, input: &Input) -> Result<Vec<Value>> {
        let sql = crate::sql::Sql::new(raw);
        sql.validate_scopes()?;
        if let Some(pg) = self.pg {
            pg.read(&sql, input)
        } else {
            let _guard = crate::guard_read(self.sqlite, self.protect);
            crate::check_sql(self.sqlite, &sql, true)?;
            crate::query_rows(self.sqlite, &sql, input)
        }
    }
}
enum WriteDb<'a, 'b> {
    Sqlite(&'a Transaction<'b>),
    Postgres(&'a mut postgres::Transaction<'b>),
}
pub struct WriteContext<'a, 'b> {
    db: WriteDb<'a, 'b>,
}
impl<'a, 'b> WriteContext<'a, 'b> {
    pub(crate) fn sqlite(tx: &'a Transaction<'b>) -> Self {
        Self {
            db: WriteDb::Sqlite(tx),
        }
    }
    pub(crate) fn postgres(tx: &'a mut postgres::Transaction<'b>) -> Self {
        Self {
            db: WriteDb::Postgres(tx),
        }
    }
    pub fn execute(&mut self, raw: &str, input: &Input) -> Result<usize> {
        if !crate::writable(raw) {
            return Err("native transactional write requires INSERT/UPDATE/DELETE".into());
        }
        let sql = crate::sql::Sql::new(raw);
        sql.validate_scopes()?;
        let args = sql.values(input)?;
        match &mut self.db {
            WriteDb::Sqlite(tx) => Ok(tx.execute(&sql.text, rusqlite::params_from_iter(args))?),
            WriteDb::Postgres(tx) => {
                Ok(crate::postgres_db::execute_values(tx, &sql.pg_text, &args)? as usize)
            }
        }
    }
    pub fn query(&mut self, raw: &str, input: &Input) -> Result<Vec<Value>> {
        let sql = crate::sql::Sql::new(raw);
        sql.validate_scopes()?;
        match &mut self.db {
            WriteDb::Sqlite(tx) => {
                crate::check_sql(tx, &sql, true)?;
                crate::query_rows(tx, &sql, input)
            }
            WriteDb::Postgres(tx) => {
                crate::postgres_db::json_values(tx, &sql.pg_text, &sql.values(input)?, true)
            }
        }
    }
    pub fn queue_mail(&mut self, msg: crate::MailMessage<'_>) -> Result<()> {
        let _: lettre::message::Mailbox = msg.to.parse()?;
        if msg.subject.is_empty() || msg.subject.chars().any(char::is_control) {
            return Err("invalid mail subject".into());
        }
        match &mut self.db {
            WriteDb::Sqlite(tx) => {
                crate::queue_mail(tx, msg)?;
            }
            WriteDb::Postgres(tx) => {
                tx.execute(
                    "INSERT INTO spark_mail_outbox(recipient,subject,body) VALUES ($1,$2,$3)",
                    &[&msg.to, &msg.subject, &msg.text],
                )?;
            }
        }
        Ok(())
    }
}

/// Verify an identity-provider assertion, returning only the proven account.
pub type AuthProviderFn = fn(&str) -> Result<Option<String>>;

pub struct JobInput<'a> {
    pub event: &'a str,
    pub table: Option<&'a str>,
    pub path: Option<&'a str>,
    pub row: Option<&'a Value>,
}

pub struct MiddlewareInput<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub session_id: Option<i64>,
    pub query: &'a crate::sql::Fields,
    pub headers: &'a crate::sql::Fields,
    pub profile: Option<&'a crate::Data>,
}

pub enum MiddlewareAction {
    Continue,
    Headers(std::collections::BTreeMap<String, String>),
    Respond {
        status: u16,
        body: String,
        content_type: Option<String>,
    },
    Reject {
        status: u16,
        body: String,
    },
    Redirect {
        to: String,
    },
}

/// Optional compiled Rust functions, available to app templates only by name.
#[derive(Default)]
pub struct NativeRegistry {
    reads: BTreeMap<String, DataFn>,
    db_reads: BTreeMap<String, DbSourceFn>,
    db_actions: BTreeMap<String, DbActionFn>,
    db_jobs: BTreeMap<String, DbJobFn>,
    writes: BTreeMap<String, WriteFn>,
    jobs: BTreeMap<String, JobFn>,
    middleware: BTreeMap<String, MiddlewareFn>,
    auth_providers: BTreeMap<String, AuthProviderFn>,
    workers: BTreeMap<String, crate::WorkerFn>,
}

impl NativeRegistry {
    /// Register a standalone native worker, started by the worker CLI.
    pub fn add_worker(&mut self, name: &str, run: crate::WorkerFn) -> Result<()> {
        if !crate::worker::valid_name(name) || self.workers.contains_key(name) {
            return Err("invalid or duplicate Rust worker name".into());
        }
        self.workers.insert(name.to_owned(), run);
        Ok(())
    }

    pub(crate) fn worker(&self, name: &str) -> Option<crate::WorkerFn> {
        self.workers.get(name).copied()
    }

    pub fn worker_names(&self) -> impl Iterator<Item = &str> {
        self.workers.keys().map(String::as_str)
    }

    pub fn add_db_source(&mut self, name: &str, run: DbSourceFn) -> Result<()> {
        if !crate::identifier(name)
            || self.reads.contains_key(name)
            || self.db_reads.contains_key(name)
        {
            return Err("invalid or duplicate DB source".into());
        }
        self.db_reads.insert(name.into(), run);
        Ok(())
    }
    pub fn add_db_action(&mut self, name: &str, run: DbActionFn) -> Result<()> {
        if !crate::identifier(name)
            || self.writes.contains_key(name)
            || self.db_actions.contains_key(name)
        {
            return Err("invalid or duplicate DB action".into());
        }
        self.db_actions.insert(name.into(), run);
        Ok(())
    }
    pub fn add_db_job(&mut self, name: &str, run: DbJobFn) -> Result<()> {
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            || self.jobs.contains_key(name)
            || self.db_jobs.contains_key(name)
        {
            return Err("invalid or duplicate DB job".into());
        }
        self.db_jobs.insert(name.into(), run);
        Ok(())
    }
    pub(crate) fn db_source(&self, name: &str) -> Option<DbSourceFn> {
        self.db_reads.get(name).copied()
    }
    pub(crate) fn db_action(&self, name: &str) -> Option<DbActionFn> {
        self.db_actions.get(name).copied()
    }
    pub(crate) fn db_job(&self, name: &str) -> Option<DbJobFn> {
        self.db_jobs.get(name).copied()
    }
    pub fn add_source(&mut self, name: &str, read: DataFn) -> Result<()> {
        if !crate::identifier(name)
            || (self.reads.contains_key(name) || self.db_reads.contains_key(name))
        {
            return Err("invalid or duplicate Rust data source name".into());
        }
        self.reads.insert(name.to_owned(), read);
        Ok(())
    }

    pub fn add_action(&mut self, name: &str, write: WriteFn) -> Result<()> {
        if !crate::identifier(name)
            || (self.writes.contains_key(name) || self.db_actions.contains_key(name))
        {
            return Err("invalid or duplicate Rust action name".into());
        }
        self.writes.insert(name.to_owned(), write);
        Ok(())
    }

    pub fn add_job(&mut self, name: &str, run: JobFn) -> Result<()> {
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            || self.jobs.contains_key(name)
            || self.db_jobs.contains_key(name)
        {
            return Err("invalid or duplicate Rust job name".into());
        }
        self.jobs.insert(name.to_owned(), run);
        Ok(())
    }

    pub fn add_middleware(&mut self, name: &str, middleware: MiddlewareFn) -> Result<()> {
        if !crate::identifier(name) || self.middleware.contains_key(name) {
            return Err("invalid or duplicate Rust middleware name".into());
        }
        self.middleware.insert(name.to_owned(), middleware);
        Ok(())
    }

    pub(crate) fn job(&self, name: &str) -> Option<JobFn> {
        self.jobs.get(name).copied()
    }

    pub(crate) fn middleware(&self, name: &str) -> Option<MiddlewareFn> {
        self.middleware.get(name).copied()
    }

    pub fn add_auth_provider(&mut self, name: &str, verify: AuthProviderFn) -> Result<()> {
        if !crate::identifier(name) || self.auth_providers.contains_key(name) {
            return Err("invalid or duplicate Rust auth provider name".into());
        }
        self.auth_providers.insert(name.into(), verify);
        Ok(())
    }

    pub(crate) fn auth_provider(&self, name: &str) -> Option<AuthProviderFn> {
        self.auth_providers.get(name).copied()
    }

    pub(crate) fn source(&self, name: &str) -> Option<DataFn> {
        self.reads.get(name).copied()
    }

    pub(crate) fn action(&self, name: &str) -> Option<WriteFn> {
        self.writes.get(name).copied()
    }
}
