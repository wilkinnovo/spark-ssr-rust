use rusqlite::fallible_iterator::FallibleIterator;
mod api_doc;
mod auth;
mod browser_stream;
mod bundle;
mod cli;
mod command;
mod compat;
mod components;
mod content;
mod crud;
mod expression;
mod flash;
mod http_source;
mod image_source;
mod magic;
mod mail;
mod media;
mod modules;
mod module_sdk;
mod native;
mod notifications;
mod panel_delta;
mod postgres_db;
mod rate;
mod sql;
mod compact_price;
mod table_declarations;
mod template;
mod uploads;
pub mod worker;

pub use bundle::{build_bundle, mounted_root};
pub use cli::{dev, schema_plan, schema_plan_force, static_build};
pub use command::run_cli;
pub use mail::{MailMessage, queue_mail};
pub use native::{
    AuthProviderFn, DataFn, DbActionFn, DbJobFn, DbSourceFn, JobFn, JobInput, MiddlewareAction,
    MiddlewareFn, MiddlewareInput, NativeRegistry, ReadContext, WriteContext, WriteFn,
};
pub use rusqlite::Transaction;
pub use serde_json::{Value as JsonValue, json};
pub use sql::Input as RequestInput;
pub use worker::{WorkerContext, WorkerFn};

use axum::{
    Json, Router,
    body::to_bytes,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{
        Html, IntoResponse, Redirect, Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::get,
};
use regex::Regex;
use rusqlite::{Connection, params_from_iter, types::ValueRef};
use serde_json::{Map, Value};
use sql::{Fields, Input, Sql};
use std::{
    collections::{BTreeMap, BTreeSet},
    convert::Infallible,
    env,
    error::Error,
    fs,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};
use tokio::sync::broadcast;
use tokio_stream::{StreamExt, wrappers::BroadcastStream};

pub type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;
pub type Data = Map<String, Value>;

struct Page {
    template: template::Template,
    bindings: BTreeMap<String, Binding>,
    // GET route SQL not referenced by HTML stays available to JSON views.
    unused_inline_reads: BTreeSet<String>,
    relations: Vec<crud::Relation>,
    live: bool,
    guard: Option<table_declarations::Guard>,
    api: Option<bool>,
    navigation: Option<String>,
    noindex: bool,
    pager: bool,
    controls: bool,
    client_state: bool,
    cache: Option<u64>,
}
enum Binding {
    Query(Sql),
    Native(native::DataFn),
    DbNative(native::DbSourceFn),
    Table(String),
    Content(content::Content),
    Http(http_source::Source),
}
struct Write {
    program: WriteProgram,
    source: String,
}
enum WriteProgram {
    Sql(Sql),
    Native(native::WriteFn),
    DbNative(native::DbActionFn),
}
struct Job {
    name: String,
    program: JobProgram,
    trigger: Trigger,
    notify: Option<String>,
    fetch: Option<http_source::Source>,
    request: Option<Sql>,
    on_missing: Vec<Sql>,
}
enum JobProgram {
    Sql(Vec<Sql>),
    Postgres(String),
    Native(native::JobFn),
    DbNative(native::DbJobFn),
}
enum Trigger {
    Every(Duration),
    Post(String),
    Table(String, String),
}
struct App {
    pages: BTreeMap<String, Page>,
    error_templates: BTreeMap<u16, template::Template>,
    writes: BTreeMap<String, Write>,
    assets: media::Assets,
    media: media::Media,
    browser_streams: browser_stream::Streams,
    browser_order_flow: bool,
    browser_actions: bool,
    compress_html: bool,
    browser_notifications: bool,
    push: Option<notifications::Push>,
    db: Mutex<Connection>,
    events: broadcast::Sender<String>,
    data_cache: Mutex<BindingCache>,
    dev_epoch: Option<String>,
    jobs: Vec<Job>,
    auth: Option<auth::Auth>,
    signup: bool,
    panel_history: Mutex<panel_delta::History>,
    catalog: crud::Catalog,
    table_pages: BTreeMap<String, String>,
    endpoints: compat::Endpoints,
    private: bool,
    api_mode: bool,
    api_health: bool,
    cors: Option<BTreeSet<String>>,
    openapi: bool,
    api_models: api_doc::Models,
    flash: flash::Flash,
    components: components::Components,
    component_templates: Mutex<BTreeMap<String, Arc<template::Template>>>,
    fragments: BTreeMap<String, String>,
    uploads: Option<uploads::Policy>,
    middleware: Option<native::MiddlewareFn>,
    mailer: Option<mail::Mailer>,
    magic: Option<magic::Magic>,
    auth_provider: Option<native::AuthProviderFn>,
    provider_signup: bool,
    request_headers: BTreeSet<String>,
    response_headers: HeaderMap,
    data_endpoints: bool,
    limiter: Option<rate::Limiter>,
    site_origin: Option<String>,
    external_origin: Option<String>,
    image_origins: BTreeSet<String>,
    image_sources: Option<image_source::Sources>,
    lan_host: Option<Ipv4Addr>,
    pg: Option<postgres_db::Pg>,
}
type CachedBindings = (Data, BTreeMap<String, (u64, u64)>);
type CachedMarkup = (String, Option<u16>);
#[derive(Default)]
struct BindingCache {
    epoch: u64,
    entries: BTreeMap<String, (std::time::Instant, CachedBindings)>,
    queries: BTreeMap<String, (std::time::Instant, Value)>,
    markup: BTreeMap<String, CachedMarkup>,
}
impl BindingCache {
    fn get(
        &mut self,
        key: &str,
        markup_only: bool,
    ) -> Option<(std::time::Instant, CachedBindings, Option<CachedMarkup>)> {
        let now = std::time::Instant::now();
        self.entries.retain(|_, (expires, _)| *expires > now);
        self.markup.retain(|key, _| self.entries.contains_key(key));
        self.entries.get(key).map(|(expires, value)| {
            let markup = self.markup.get(key).cloned();
            let bindings = if markup_only && markup.is_some() {
                (Data::new(), BTreeMap::new())
            } else {
                value.clone()
            };
            (*expires, bindings, markup)
        })
    }
    fn insert_markup(
        &mut self,
        key: &str,
        expires: std::time::Instant,
        epoch: u64,
        value: CachedMarkup,
    ) {
        // Only reuse markup for the identical still-live binding snapshot. A
        // background transaction or concurrent expiration must not resurrect it.
        if epoch == self.epoch
            && value.0.len() <= 512 * 1024
            && expires > std::time::Instant::now()
            && self
                .entries
                .get(key)
                .is_some_and(|entry| entry.0 == expires)
        {
            self.markup.insert(key.to_owned(), value);
        }
    }
    fn insert(
        &mut self,
        key: String,
        expires: std::time::Instant,
        epoch: u64,
        value: CachedBindings,
    ) {
        if epoch != self.epoch || json!(value.0).to_string().len() > 1024 * 1024 {
            return;
        }
        if self.entries.len() >= 16 {
            if let Some(old) = self
                .entries
                .iter()
                .min_by_key(|(_, v)| v.0)
                .map(|(k, _)| k.clone())
            {
                self.entries.remove(&old);
                self.markup.remove(&old);
            }
        }
        self.markup.remove(&key);
        self.entries.insert(key, (expires, value));
    }
    fn query(&mut self, key: &str) -> Option<(std::time::Instant, Value)> {
        let now = std::time::Instant::now();
        self.queries.retain(|_, (expires, _)| *expires > now);
        self.queries.get(key).cloned()
    }
    fn insert_query(&mut self, key: String, expires: std::time::Instant, epoch: u64, value: Value) {
        if epoch != self.epoch || key.len() > 32 * 1024 || value.to_string().len() > 256 * 1024 {
            return;
        }
        if self.queries.len() >= 64 {
            if let Some(old) = self
                .queries
                .iter()
                .min_by_key(|(_, v)| v.0)
                .map(|(k, _)| k.clone())
            {
                self.queries.remove(&old);
            }
        }
        self.queries.insert(key, (expires, value));
    }
}
fn emit_change(app: &App, event: String) {
    if let Ok(mut cache) = app.data_cache.lock() {
        cache.epoch = cache.epoch.wrapping_add(1);
        cache.entries.clear();
        cache.queries.clear();
        cache.markup.clear();
    }
    let _ = app.events.send(event);
}
static ROOT_STATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<html\b[^>]*\sdata-spark-state\s*=").unwrap());
static ONE_ROW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bLIMIT\s+1\s*;?$").unwrap());
type Shared = Arc<App>;

fn files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    if !dir.symlink_metadata()?.file_type().is_dir() {
        return Err(format!("{} must be a directory, not a symlink", dir.display()).into());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_str()
            .is_none_or(|s| s.starts_with('.'))
        {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_dir() {
            files(&entry.path(), out)?;
        } else if kind.is_file() {
            out.push(entry.path());
        }
        if out.len() > 1024 {
            return Err("too many app files".into());
        }
    }
    Ok(())
}

fn text_file(path: &Path) -> Result<String> {
    let meta = path.symlink_metadata()?;
    if !meta.file_type().is_file() || meta.len() > 256 * 1024 {
        return Err("app source must be a regular file up to 256 KiB".into());
    }
    Ok(fs::read_to_string(path)?)
}

// Keep legacy schema.sql first. Optional numbered schema files follow in
// lexical order; all are ordinary, developer-authored idempotent SQL.
fn schema_files(root: &Path) -> Result<Vec<PathBuf>> {
    let mut result = Vec::new();
    let legacy = root.join("schema.sql");
    if legacy.exists() {
        result.push(legacy);
    }
    let mut modules = Vec::new();
    files(&root.join("schema"), &mut modules)?;
    modules.retain(|path| path.extension().is_some_and(|ext| ext == "sql"));
    modules.sort();
    result.extend(modules);
    Ok(result)
}

fn page_files(root: &Path, out: &mut Vec<PathBuf>) -> Result<PathBuf> {
    let pages = root.join("pages");
    if pages.exists() {
        files(&pages, out)?;
        return Ok(pages);
    }
    fn scan(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.')
                || matches!(
                    name.as_str(),
                    "components"
                        | "modules"
                        | "api"
                        | "jobs"
                        | "queries"
                        | "schema"
                        | "public"
                        | "seed"
                        | "content"
                        | "lib"
                        | "node_modules"
                        | "target"
                        | "dist"
                        | "dist-html"
                        | "uploads"
                        | "runtime"
                        | "tests"
                        | "scripts"
                )
            {
                continue;
            }
            let kind = entry.file_type()?;
            if kind.is_dir() {
                scan(&entry.path(), out)?;
            } else if kind.is_file() {
                out.push(entry.path());
            }
        }
        Ok(())
    }
    scan(root, out)?;
    Ok(root.to_owned())
}

fn local(root: &Path, path: &str) -> Result<PathBuf> {
    let path = path.strip_prefix("./").unwrap_or(path);
    if path.is_empty()
        || path.split('/').any(|s| {
            s.is_empty()
                || s.starts_with('.')
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
        })
    {
        return Err("expected an app-local file path".into());
    }
    let mut resolved = root.to_path_buf();
    for part in path.split('/') {
        resolved.push(part);
        if resolved
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_symlink())
        {
            return Err("app file paths cannot cross symlinks".into());
        }
    }
    Ok(resolved)
}

fn local_redirect(path: &str) -> bool {
    compat::local_redirect(path)
}

fn identifier(name: &str) -> bool {
    name.as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn seed(root: &Path, config: &Value, db: &mut Connection, auth: Option<&auth::Auth>) -> Result<()> {
    if config.is_null() {
        return Ok(());
    }
    let seed = config
        .as_object()
        .ok_or("spark.json seed must map table names to JSON files")?;
    if seed.is_empty() {
        return Ok(());
    }
    let tx = db.transaction()?;
    tx.execute(
        "CREATE TABLE IF NOT EXISTS __spark_seeds (name TEXT PRIMARY KEY)",
        [],
    )?;
    for (table, value) in seed {
        if !identifier(table) || table.to_ascii_lowercase().starts_with("__spark_") {
            return Err("invalid seed table name".into());
        }
        let path = value.as_str().ok_or("expected a seed file path")?;
        let inserted = tx.execute("INSERT OR IGNORE INTO __spark_seeds VALUES (?1)", [table])?;
        if inserted == 0 {
            continue;
        }
        let has_rows = tx.query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM \"{table}\" LIMIT 1)"),
            [],
            |row| row.get::<_, bool>(0),
        )?;
        if has_rows {
            continue;
        }
        let rows: Vec<Data> = serde_json::from_str(&text_file(&local(root, path)?)?)?;
        let credentials = auth.filter(|auth| table.eq_ignore_ascii_case(auth.table()));
        if credentials.is_some() && rows.len() > 256 {
            return Err("auth seed exceeds 256 rows".into());
        }
        for mut row in rows {
            if let Some(auth) = credentials {
                auth.prepare_seed(&mut row)?;
            }
            if row.is_empty() || row.keys().any(|key| !identifier(key)) {
                return Err("invalid seed column".into());
            }
            let names: Vec<_> = row.keys().map(|col| format!("\"{col}\"")).collect();
            let slots = vec!["?"; names.len()].join(",");
            let mut values = Vec::new();
            for v in row.values() {
                values.push(match v {
                    Value::Null => rusqlite::types::Value::Null,
                    Value::Bool(b) => i64::from(*b).into(),
                    Value::String(s) => s.clone().into(),
                    Value::Number(n) => n
                        .as_i64()
                        .map(|n| n.into())
                        .or_else(|| n.as_f64().map(|n| n.into()))
                        .ok_or("invalid seed number")?,
                    _ => return Err("seed fields must be scalar".into()),
                });
            }
            tx.execute(
                &format!(
                    "INSERT INTO \"{table}\" ({}) VALUES ({slots})",
                    names.join(",")
                ),
                params_from_iter(values),
            )?;
        }
    }
    tx.commit()?;
    Ok(())
}

fn external_sql(root: &Path, raw: &str) -> Result<Option<(PathBuf, String)>> {
    if raw.starts_with("./queries/") && raw.ends_with(".sql") {
        let path = local(root, raw)?;
        let source = text_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Some((path, source)))
    } else {
        Ok(None)
    }
}

fn binding_error(
    page: &Path,
    external: Option<&(PathBuf, String)>,
    binding: &str,
    error: impl std::fmt::Display,
) -> String {
    let source = external.map_or(page, |(path, _)| path.as_path());
    format!("{}: binding {binding}: {error}", source.display())
}

fn writable(raw: &str) -> bool {
    let upper = raw.trim_start().to_ascii_uppercase();
    ["INSERT INTO ", "UPDATE ", "DELETE FROM "]
        .iter()
        .any(|prefix| upper.starts_with(prefix))
}

fn check_sql(db: &Connection, sql: &Sql, read: bool) -> Result<()> {
    let stmt = db.prepare(&sql.text)?;
    sql.validate(&stmt, read)?;
    if (read && stmt.column_count() == 0) || (!read && stmt.column_count() != 0) {
        return Err("expected SELECT for a binding, or a write without RETURNING".into());
    }
    Ok(())
}

fn matches_page(key: &str, actual: &str) -> Option<Fields> {
    let mut seen = Fields::new();
    let mut parts = actual.split('/');
    for expected in key.split('/') {
        let given = parts.next()?;
        if let Some(name) = expected.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            let decoded = percent_encoding::percent_decode_str(given)
                .decode_utf8()
                .ok()?;
            if decoded.is_empty()
                || decoded.len() > 256
                || decoded == "."
                || decoded == ".."
                || decoded.contains('/')
                || decoded.contains(char::from(92))
                || decoded.chars().any(char::is_control)
            {
                return None;
            }
            if seen.insert(name.to_owned(), decoded.into_owned()).is_some() {
                return None;
            }
        } else if expected != given {
            return None;
        }
    }
    parts.next().is_none().then_some(seen)
}

fn duration(text: &str) -> Result<Duration> {
    let (n, unit) = if let Some(n) = text.strip_suffix("ms") {
        (n, 1)
    } else {
        let suffix = text.chars().next_back().ok_or("empty job period")?;
        let n = text.strip_suffix(suffix).ok_or("invalid job period")?;
        (
            n,
            match suffix {
                's' => 1000,
                'm' => 60000,
                'h' => 3600000,
                'd' => 86400000,
                _ => return Err("job period needs ms,s,m,h or d".into()),
            },
        )
    };
    let ms = n
        .parse::<u64>()?
        .checked_mul(unit)
        .filter(|n| (100..=365 * 86400000).contains(n))
        .ok_or("job interval must be 100ms to 365 days")?;
    Ok(Duration::from_millis(ms))
}

fn parse_job(
    backend: compat::Backend<'_>,
    root: &Path,
    name: &str,
    when: &str,
    value: &str,
    notify: Option<&str>,
    fetch: Option<&str>,
    request: Option<&str>,
    on_missing: Option<&str>,
    http_policy: &http_source::Policy,
    native: &NativeRegistry,
) -> Result<Job> {
    let trigger = if when == "every" {
        Trigger::Every(duration(value)?)
    } else if let Some(path) = value.strip_prefix("POST ") {
        Trigger::Post(path.into())
    } else {
        let (op, table) = value
            .split_once(':')
            .ok_or("expected an every interval, POST hook, or table write hook")?;
        if !matches!(op, "insert" | "update" | "delete" | "*") || !identifier(table) {
            return Err("invalid table write hook".into());
        }
        Trigger::Table(op.into(), table.into())
    };
    let fetch = if let Some(url) = fetch {
        if backend.pg.is_some()
            || !matches!(trigger, Trigger::Every(period) if period >= Duration::from_secs(2))
        {
            return Err(
                "fetch requires a scheduled SQLite job with an interval of at least 2s".into(),
            );
        }
        Some(http_policy.source(url)?)
    } else {
        None
    };
    let request = if let Some(path) = request {
        if fetch.is_none() || !path.starts_with("./queries/") || !path.ends_with(".sql") {
            return Err("request requires fetch and a ./queries/*.sql file".into());
        }
        let query = Sql::new(&text_file(&local(root, path)?)?);
        if query.param_count() != 0 {
            return Err("job request query cannot have parameters".into());
        }
        check_sql(backend.sqlite, &query, true)?;
        Some(query)
    } else {
        None
    };
    let on_missing = if let Some(path) = on_missing {
        if fetch.is_none() || !path.starts_with("./jobs/") || !path.ends_with(".sql") {
            return Err("on-missing requires fetch and a ./jobs/*.sql file".into());
        }
        let source = text_file(&local(root, path)?)?;
        let mut batch = rusqlite::Batch::new(backend.sqlite, &source);
        let mut list = Vec::new();
        while let Some(stmt) = batch.next()? {
            let raw = stmt.expanded_sql().ok_or("cannot read on-missing SQL")?;
            if stmt.parameter_count() != 0
                || stmt.readonly()
                || stmt.column_count() != 0
                || !writable(&raw)
            {
                return Err(
                    "on-missing requires INSERT, UPDATE or DELETE without parameters".into(),
                );
            }
            list.push(Sql::new(&raw));
        }
        if list.is_empty() {
            return Err("on-missing requires a SQL write".into());
        }
        list
    } else {
        Vec::new()
    };
    if fetch.is_some() && (native.db_job(name).is_some() || native.job(name).is_some()) {
        return Err("fetch jobs use SQL, not native hooks".into());
    }
    let notify = if let Some(query) = notify {
        if when != "every" || backend.pg.is_some() {
            return Err("notify requires a scheduled SQLite job".into());
        }
        let stmt = backend.sqlite.prepare(query)?;
        if !stmt.readonly() || stmt.parameter_count() != 0 || stmt.column_count() != 1 {
            return Err(
                "notify requires a read-only single-column SQL query without parameters".into(),
            );
        }
        Some(query.to_owned())
    } else {
        None
    };
    if let Some(run) = native.db_job(name) {
        return Ok(Job {
            name: name.into(),
            program: JobProgram::DbNative(run),
            trigger,
            notify,
            fetch,
            request,
            on_missing,
        });
    }
    if let Some(run) = native.job(name) {
        if backend.pg.is_some() {
            return Err("SQLite-native Rust jobs are unavailable in PostgreSQL mode".into());
        }
        return Ok(Job {
            name: name.into(),
            program: JobProgram::Native(run),
            trigger,
            notify,
            fetch,
            request,
            on_missing,
        });
    }
    let source = text_file(&local(root, &format!("jobs/{name}.sql"))?)?;
    if backend.pg.is_some() {
        return Ok(Job {
            name: name.to_owned(),
            program: JobProgram::Postgres(source),
            trigger,
            notify,
            fetch,
            request,
            on_missing,
        });
    }
    let mut statements = rusqlite::Batch::new(backend.sqlite, &source);
    let mut list = Vec::new();
    while let Some(stmt) = statements.next()? {
        if stmt.parameter_count() != 0 || stmt.readonly() || stmt.column_count() != 0 {
            return Err("jobs require SQL writes without parameters".into());
        }
        let raw = stmt.expanded_sql().ok_or("cannot read job SQL")?;
        if !writable(&raw) {
            return Err("jobs support INSERT, UPDATE, or DELETE only".into());
        }
        list.push(Sql::new(&raw));
    }
    if list.is_empty() {
        return Err("job must contain at least one write".into());
    }
    Ok(Job {
        name: name.into(),
        program: JobProgram::Sql(list),
        trigger,
        notify,
        fetch,
        request,
        on_missing,
    })
}

fn auth_settings(
    value: &Value,
    db: &Connection,
    pg: Option<postgres_db::Pg>,
) -> Result<(Option<auth::Auth>, bool, bool)> {
    if value.is_null() || value == &Value::Bool(false) {
        return Ok((None, false, false));
    }
    let cfg = value.as_object().ok_or("auth must be an object")?;
    if cfg.keys().any(|k| {
        !matches!(
            k.as_str(),
            "table"
                | "identity"
                | "secret"
                | "signup"
                | "mode"
                | "roles"
                | "magicLink"
                | "provider"
                | "providerSignup"
                | "bootstrap"
                | "maxAge"
        )
    }) {
        return Err("unsupported HTML auth option".into());
    }
    if !value["secret"].is_null() && value["secret"].as_str() != Some("ENV.SESSION_SECRET") {
        return Err("configure auth.secret as ENV.SESSION_SECRET".into());
    }
    let secret = env::var("SESSION_SECRET")
        .map_err(|_| "HTML auth requires SESSION_SECRET (32 bytes or more)")?;
    let table = value["table"].as_str().unwrap_or("users").to_owned();
    let identity = value["identity"].as_str().unwrap_or("email").to_owned();
    let signup = match value["signup"] {
        Value::Null => false,
        Value::Bool(v) => v,
        _ => return Err("auth signup must be a boolean".into()),
    };
    let auth = auth::Auth::new(
        auth::AuthConfig {
            table,
            identity,
            secret,
            max_age: match &value["maxAge"] {
                Value::Null => 12 * 3600,
                v => v
                    .as_u64()
                    .filter(|n| (60..=90 * 86400).contains(n))
                    .ok_or("auth.maxAge must be seconds (60 to 7776000)")?,
            },
            roles: value["roles"].as_bool().unwrap_or(true),
        },
        db,
        pg,
    )?;
    let private = match value["mode"].as_str() {
        None | Some("private") => true,
        Some("guarded") => false,
        _ => return Err("auth.mode must be private or guarded".into()),
    };
    Ok((Some(auth), signup, private))
}

async fn session(app: &Shared, headers: &HeaderMap) -> Option<auth::User> {
    let auth = app.auth.as_ref()?;
    let user = auth.read_session(headers.get(header::COOKIE).and_then(|v| v.to_str().ok()))?;
    let app = Arc::clone(app);
    tokio::task::spawn_blocking(move || {
        let db = app.db.lock().ok()?;
        app.auth.as_ref()?.refresh_privileges(&db, user)
    })
    .await
    .ok()
    .flatten()
}

fn guard_read(db: &Connection, enabled: bool) -> impl Drop + '_ {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    struct Guard<'a>(Option<&'a Connection>);
    impl Drop for Guard<'_> {
        fn drop(&mut self) {
            if let Some(db) = self.0 {
                db.authorizer(None::<fn(AuthContext<'_>) -> Authorization>);
            }
        }
    }
    if enabled {
        db.authorizer(Some(|context: AuthContext<'_>| match context.action {
            AuthAction::Read { column_name, .. }
                if matches!(
                    column_name.to_ascii_lowercase().as_str(),
                    "password" | "password_hash"
                ) =>
            {
                Authorization::Deny
            }
            _ => Authorization::Allow,
        }));
    }
    Guard(enabled.then_some(db))
}

fn login_form(auth: &auth::Auth, error: Option<&str>, status: StatusCode, magic: bool) -> Response {
    let identity = auth.identity(); // validated identifier
    let error = error.map_or_else(String::new, |msg| format!("<p role=\"alert\">{msg}</p>")); // static server messages
    let magic_form = if magic {
        r#"<form method="post" action="/api/auth/magic/start"><label>Email <input name="email" type="email" autocomplete="email" required></label><button>Send a sign-in link</button></form>"#
    } else {
        ""
    };
    (status, Html(format!(r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Sign in</title><link rel="stylesheet" href="/style.css"></head>
<body><main><h1>Sign in</h1>{error}<form method="post" action="/api/login">
<label>Account <input name="{identity}" autocomplete="username" required></label>
<label>Password <input name="password" type="password" autocomplete="current-password" required></label>
<button type="submit">Sign in</button></form>{magic_form}</main></body></html>"#))).into_response()
}

fn signup_form(auth: &auth::Auth) -> Response {
    let identity = auth.identity();
    Html(format!(r#"<!doctype html><html><head><meta charset="utf-8"><title>Create account</title></head><body><main><h1>Create account</h1><form method="post" action="/api/signup"><label>Account <input name="{identity}" required autocomplete="username"></label><label>Password <input type="password" name="password" required minlength="8" autocomplete="new-password"></label><button>Create account</button></form><a href="/login">Sign in</a></main></body></html>"#)).into_response()
}
// On rejected credentials, keep the app's own HTML layout and expose only
// the safe form values and a static error. Preserve the HTTP error status;
// passwords and arbitrary submitted fields never flow back into the page.
fn authentication_error(
    app: &App,
    auth: &auth::Auth,
    body: &Data,
    signup: bool,
    message: &'static str,
    status: StatusCode,
) -> Result<Response> {
    let path = if signup { "/signup" } else { "/login" };
    if !app.pages.contains_key(path) {
        return Ok(login_form(auth, Some(message), status, app.magic.is_some()));
    }
    let values = Data::from_iter([auth.identity(), "name"].into_iter().filter_map(|key| {
        body.get(key)
            .and_then(Value::as_str)
            .map(|v| (key.to_owned(), json!(v)))
    }));
    let form = Data::from_iter([
        ("errors".into(), json!({"auth":message})),
        ("values".into(), json!(values)),
    ]);
    let mut response = read_page(
        app,
        ViewRequest {
            path,
            query: Fields::new(),
            raw_query: "",
            headers: Fields::new(),
            user: None,
            baseline: None,
            cookie: None,
            form: Some(form),
            data_only: false,
        },
    )?;
    *response.status_mut() = status;
    Ok(response)
}

fn authenticate(app: &App, auth: &auth::Auth, body: &Data, signup: bool) -> Result<Response> {
    let auth_result = if signup {
        auth.signup(&app.db, body)
    } else {
        auth.login(&app.db, body)
    };
    let user = match auth_result {
        Ok(user) => user,
        Err(auth::AuthError::InvalidInput | auth::AuthError::InvalidCredentials) => {
            return authentication_error(
                app,
                auth,
                body,
                signup,
                if signup {
                    "Check your name and email. Use a password of at least 8 characters."
                } else {
                    "Incorrect account or password. Check your details and try again."
                },
                StatusCode::UNAUTHORIZED,
            );
        }
        Err(auth::AuthError::Duplicate) => {
            return authentication_error(
                app,
                auth,
                body,
                signup,
                "Could not create this account. Try signing in or use another email.",
                StatusCode::CONFLICT,
            );
        }
        Err(auth::AuthError::RateLimited) => {
            return authentication_error(
                app,
                auth,
                body,
                signup,
                "Too many tries. Wait a minute and try again.",
                StatusCode::TOO_MANY_REQUESTS,
            );
        }
        Err(auth::AuthError::Internal(err)) => return Err(err),
    };
    let dest = clean_redirect(body.get("_redirect").and_then(Value::as_str)).unwrap_or("/");
    let mut response = Redirect::to(dest).into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&auth.session_cookie(&user, app.external_origin.is_some())?)?,
    );
    Ok(response)
}

fn parse_request_headers(config: &Value) -> Result<BTreeSet<String>> {
    if config.is_null() {
        return Ok(BTreeSet::new());
    }
    let values = config
        .as_array()
        .ok_or("requestHeaders must be an array of header names")?;
    if values.len() > 32 {
        return Err("too many allowed SQL headers".into());
    }
    values
        .iter()
        .map(|value| {
            let name = header::HeaderName::from_bytes(
                value
                    .as_str()
                    .ok_or("header names must be strings")?
                    .as_bytes(),
            )?;
            let selection = name.as_str();
            if matches!(
                selection,
                "cookie" | "set-cookie" | "authorization" | "proxy-authorization" | "x-spark-live"
            ) {
                return Err(
                    "credentials and internal protocol headers are not SQL bindings".into(),
                );
            }
            Ok(selection.into())
        })
        .collect()
}
fn site_origin(config: &Value) -> Result<Option<String>> {
    if config.is_null() {
        return Ok(None);
    }
    let address = url::Url::parse(
        config
            .as_str()
            .ok_or("siteUrl must be an absolute origin")?,
    )?;
    if !matches!(address.scheme(), "http" | "https")
        || address.host().is_none()
        || !address.username().is_empty()
        || address.password().is_some()
        || address.path() != "/"
        || address.query().is_some()
        || address.fragment().is_some()
    {
        return Err(
            "siteUrl must be a public HTTP(S) origin with no path, credentials, query or fragment"
                .into(),
        );
    }
    Ok(Some(address.origin().ascii_serialization()))
}

fn image_origins(config: &Value) -> Result<BTreeSet<String>> {
    if config.is_null() {
        return Ok(BTreeSet::new());
    }
    let sites = config
        .as_array()
        .ok_or("imageOrigins must be an array of HTTPS origins")?;
    sites
        .iter()
        .map(|value| {
            site_origin(value)?
                .filter(|origin| origin.starts_with("https://"))
                .ok_or_else(|| "imageOrigins requires exact HTTPS origins".into())
        })
        .collect()
}

fn parse_response_headers(config: &Value) -> Result<HeaderMap> {
    if config.is_null() {
        return Ok(HeaderMap::new());
    }
    let headers = config
        .as_object()
        .ok_or("headers must be a response-header mapping")?;
    let mut out = HeaderMap::new();
    for (name, value) in headers {
        let name = header::HeaderName::from_bytes(name.as_bytes())?;
        if matches!(
            name.as_str(),
            "content-length"
                | "transfer-encoding"
                | "connection"
                | "set-cookie"
                | "location"
                | "content-type"
                | "x-content-type-options"
                | "x-frame-options"
                | "referrer-policy"
                | "cache-control"
        ) {
            return Err(format!("protected response header {name} is not configurable").into());
        }
        let value = HeaderValue::from_str(
            value
                .as_str()
                .ok_or("response header values must be strings")?,
        )?;
        out.append(name, value);
    }
    Ok(out)
}

fn request_bindings(app: &App, headers: &HeaderMap) -> Fields {
    app.request_headers
        .iter()
        .filter_map(|name| {
            headers
                .get(name.as_str())
                .and_then(|v| v.to_str().ok())
                .filter(|v| v.len() <= 2048)
                .map(|value| (name.clone(), value.into()))
        })
        .collect()
}

fn build(
    root: &Path,
    mut db: Connection,
    config: &Value,
    native: &NativeRegistry,
    pg: Option<postgres_db::Pg>,
) -> Result<Shared> {
    compact_price::register(&db)?;
    for schema in schema_files(root)? {
        let sql = text_file(&schema).map_err(|e| format!("{}: {e}", schema.display()))?;
        if let Some(pg) = &pg {
            pg.apply_schema(&sql)
                .map_err(|e| format!("{}: {e}", schema.display()))?;
        } else {
            db.execute_batch(&sql)
                .map_err(|e| format!("{}: {e}", schema.display()))?;
        }
    }
    let identity_pg = if pg.is_some() && config["auth"].is_object() && config["stateDb"].is_null() {
        Some(postgres_db::Pg::new(
            &resolve_db(&config["db"])?.ok_or("missing PostgreSQL identity URL")?,
            2,
        )?)
    } else {
        None
    };
    let (auth, signup, private) = auth_settings(&config["auth"], &db, identity_pg)?;
    let http_policy = http_source::Policy::from_config(&config["httpSources"])?;
    db.execute_batch("CREATE TEMP TABLE IF NOT EXISTS spark_job_response(body TEXT NOT NULL, request TEXT NOT NULL)")?;
    let mut browser_streams = if config["__static"] == Value::Bool(true) {
        browser_stream::Streams::default()
    } else {
        browser_stream::Streams::parse(&config["browserStreams"])?
    };
    let browser_order_flow = match &config["browserOrderFlow"] {
        Value::Null | Value::Bool(false) => false,
        Value::Bool(true) => config["__static"] != Value::Bool(true),
        _ => return Err("browserOrderFlow must be a boolean".into()),
    };
    if browser_order_flow {
        browser_streams.origins.extend(
            [
                "https://api.exchange.coinbase.com",
                "https://www.binance.com",
                "https://data-api.binance.vision",
                "wss://ws-feed.exchange.coinbase.com",
                "wss://data-stream.binance.vision",
                "wss://api-pub.bitfinex.com",
                "https://api.hyperliquid.xyz",
                "wss://api.hyperliquid.xyz",
            ]
            .into_iter()
            .map(str::to_owned),
        );
    }
    let browser_notifications = match &config["browserNotifications"] {
        Value::Null | Value::Bool(false) => false,
        Value::Bool(true) | Value::Object(_) => config["__static"] != Value::Bool(true),
        _ => return Err("browserNotifications must be a boolean or configuration object".into()),
    };
    let push = if browser_notifications && config["browserNotifications"].is_object() {
        let spec = &config["browserNotifications"];
        if auth.is_some() || pg.is_some() {
            return Err(
                "public browser push currently requires an unauthenticated SQLite app".into(),
            );
        }
        let source = spec["events"]
            .as_str()
            .filter(|path| path.starts_with("./queries/") && path.ends_with(".sql"))
            .ok_or("browserNotifications requires an events SQL file in queries/")?;
        let query = Sql::new(text_file(&local(root, source)?)?.trim());
        if query.param_count() != 0 {
            return Err("notification events cannot take request parameters".into());
        }
        query.validate(&db.prepare(&query.text)?, true)?;
        Some(notifications::Push::open(root, spec, query)?)
    } else {
        None
    };
    let mailer = mail::Mailer::configure(&config["mail"], &db, pg.as_ref())?;
    let magic = magic::Magic::configure(
        &config["auth"]["magicLink"],
        mailer.is_some(),
        &db,
        pg.as_ref(),
    )?;
    if magic.is_some() && auth.as_ref().is_none_or(|a| a.identity() != "email") {
        return Err("magic links require email auth".into());
    }
    let auth_provider = match &config["auth"]["provider"] {
        Value::Null => None,
        Value::String(name) => Some(
            native
                .auth_provider(
                    name.strip_prefix("rust:")
                        .ok_or("auth.provider needs rust:name")?,
                )
                .ok_or("Rust identity provider was not registered")?,
        ),
        _ => return Err("auth.provider needs a registered rust:name".into()),
    };
    let middleware = match &config["middleware"] {
        Value::Null | Value::Bool(false) => None,
        Value::String(name) => Some(
            native
                .middleware(
                    name.strip_prefix("rust:")
                        .ok_or("middleware expects rust:name")?,
                )
                .ok_or("Rust middleware has not been registered")?,
        ),
        _ => return Err("middleware expects rust:name".into()),
    };
    let uploads =
        uploads::Policy::configure(&config["uploads"], &config["maxBodyMb"], &db, pg.as_ref())?;
    if uploads.is_some_and(|policy| !policy.public) && auth.is_none() {
        return Err(
            "private uploads require auth; explicitly set uploads.public to true for a public demo"
                .into(),
        );
    }
    if !config["compressHtml"].is_null() && !config["compressHtml"].is_boolean() {
        return Err("compressHtml must be a boolean".into());
    }
    let live_panels = match config["livePanels"] {
        Value::Null | Value::Bool(false) => false,
        Value::Bool(true) => true,
        _ => return Err("livePanels must be a boolean".into()),
    };
    let api_mode = config["api"].as_bool().unwrap_or(false) && config["html"] != Value::Bool(true);
    let api_health = api_mode
        || config["api"] == "hybrid"
        || config["api"] == Value::Bool(true) && config["html"] == Value::Bool(true);
    let cors = match &config["cors"] {
        Value::Null | Value::Bool(false) => None,
        Value::Bool(true) => Some(BTreeSet::from(["*".into()])),
        Value::Array(origins) => Some(
            origins
                .iter()
                .map(|v| {
                    v.as_str()
                        .ok_or("cors origins must be text")
                        .and_then(|origin| {
                            if site_origin(&json!(origin)).is_ok() {
                                Ok(origin.to_owned())
                            } else {
                                Err("invalid CORS origin")
                            }
                        })
                })
                .collect::<std::result::Result<BTreeSet<_>, _>>()?,
        ),
        _ => return Err("cors must be false, true, or exact HTTP(S) origins".into()),
    };

    let openapi = config["openapi"].as_bool().unwrap_or(api_health);
    let mut includes = BTreeMap::new();
    let mut listed = Vec::new();
    files(&root.join("components"), &mut listed)?;
    for path in listed
        .drain(..)
        .filter(|p| p.extension().is_some_and(|e| e == "html"))
    {
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or("invalid component name")?;
        if includes
            .insert(name.to_owned(), text_file(&path)?)
            .is_some()
        {
            return Err(format!("duplicate component {name}").into());
        }
    }
    let comments = Regex::new(r"(?s)<!--.*?-->")?;
    let blocks = Regex::new(r"(?s)<spark-ssr>\s*(.*?)</spark-ssr>")?;
    let jobs_re = Regex::new(
        r#"<spark-ssr\s+job="([a-z0-9-]+)"\s+(every|on)="([^"]+)"(?:\s+notify="([^"]+)")?(?:\s+fetch="([^"]+)")?(?:\s+request="([^"]+)")?(?:\s+on-missing="([^"]+)")?\s*/>"#,
    )?;
    let assign = Regex::new(r"^([A-Za-z_]\w*)\s*=\s*(.+)$")?;
    let action = Regex::new(r"^POST (/api/[a-z0-9_/-]+)\s*(?:->|→)\s*(.+)$")?;
    let inline_get =
        Regex::new(r"^GET (/api/[a-z0-9_/-]+)\s*(?:->|→)\s*([A-Za-z_]\w*)\s*=\s*(.+)$")?;
    let mut writes = BTreeMap::new();
    let mut pages = BTreeMap::new();
    let mut jobs = Vec::new();
    let mut job_names = BTreeSet::new();
    let pages_dir = page_files(root, &mut listed)?;
    let mut catalog = crud::Catalog::default();
    let mut table_pages = BTreeMap::new();
    let mut declared = BTreeMap::new();
    let mut sources = Vec::new();
    let mut inline_rates = BTreeMap::new();
    for path in &listed {
        if path.extension().is_none_or(|ext| ext != "html")
            || path
                .file_stem()
                .is_some_and(|s| s.to_string_lossy().starts_with('_'))
        {
            continue;
        }
        let src = text_file(path)?;
        let source = comments.replace_all(&src, "").into_owned();
        let (markup, declarations) =
            table_declarations::read(&source).map_err(|e| format!("{}: {e}", path.display()))?;
        catalog.register_forms(&source)?;
        for (table, path) in &declarations.tables {
            catalog.register(table, &source)?;
            if auth
                .as_ref()
                .is_some_and(|a| !table.eq_ignore_ascii_case(a.table()))
                && (declarations.guard.is_some()
                    || source.contains(":session.id")
                    || source.contains("{session"))
            {
                catalog.infer_owner_scope(table);
            }
            table_declarations::merge(&mut declared, table, path.clone())?;
        }
        let (_, inherited, _) = compat::layout_sources(&pages_dir, path, &source)?;
        let relations = catalog.register_relations(
            &format!("{inherited}\n{source}"),
            &mut declared,
            auth.as_ref().map(|a| a.table()),
        )?;
        sources.push((path.clone(), markup, declarations, relations));
    }
    let mut seeds = match &config["seed"] {
        Value::Null => Map::new(),
        Value::Object(seed) => seed.clone(),
        _ => return Err("spark.json seed must map table names to JSON files".into()),
    };
    if pg.is_some() {
        for (name, file) in &seeds {
            let path = file
                .as_str()
                .ok_or("seed path must be a relative filename")?;
            table_declarations::merge(&mut declared, name, Some(path.into()))?;
        }
    }
    for (name, path) in &mut declared {
        if let Some(configured) = seeds.get(name).and_then(Value::as_str) {
            if path.as_deref().is_some_and(|p| p != configured) {
                return Err(format!("conflicting seed paths for {name}").into());
            }
            *path = Some(configured.to_owned());
        }
        if let Some(path) = path {
            seeds.insert(name.clone(), json!(path));
        }
    }
    if let Some(pg) = &pg {
        catalog.setup_postgres(pg, root, &declared, auth.as_ref().map(|a| a.table()))?;
        let auth_seed: Data = seeds
            .into_iter()
            .filter(|(table, _)| {
                auth.as_ref()
                    .is_some_and(|a| table.eq_ignore_ascii_case(a.table()))
            })
            .collect();
        if let Some(auth) = auth.as_ref().filter(|a| a.native_pg()) {
            for (_, path) in auth_seed {
                auth.seed_pg(root, path.as_str().ok_or("invalid identity seed path")?)?;
            }
        } else {
            seed(root, &Value::Object(auth_seed), &mut db, auth.as_ref())?;
        }
    } else {
        table_declarations::infer(root, &mut db, &declared)?;
        catalog.ensure_schema(&mut db)?;
        seed(root, &Value::Object(seeds), &mut db, auth.as_ref())?;
    }
    if let Some(auth) = &auth {
        auth.bootstrap(&mut db, &config["auth"]["bootstrap"])?;
    }
    let backend = compat::Backend {
        sqlite: &db,
        auth: auth.is_some(),
        pg: pg.as_ref(),
    };
    let mut endpoints = compat::filesystem_endpoints(root, backend, native)?;
    listed.clear();
    for (path, source, declarations, relations) in sources {
        let rel = path.strip_prefix(&pages_dir)?.with_extension("");
        let rel = rel.to_str().ok_or("non-UTF-8 page path")?;
        let rel = rel.strip_suffix("/index").unwrap_or(rel);
        let route = if rel == "index" {
            "/".to_owned()
        } else {
            format!("/{rel}")
        };
        if let Some(rate) = &declarations.rate {
            let policy = rate::Limiter::inline(rate)?;
            inline_rates.insert(route.clone(), policy.clone());
            for table in declarations.tables.keys() {
                inline_rates.insert(format!("/api/{table}"), policy.clone());
            }
        }
        for spec in jobs_re.captures_iter(&source) {
            if !job_names.insert(spec[1].to_owned()) {
                return Err("duplicate job declaration".into());
            }
            jobs.push(parse_job(
                backend,
                root,
                &spec[1],
                &spec[2],
                &spec[3],
                spec.get(4).map(|m| m.as_str()),
                spec.get(5).map(|m| m.as_str()),
                spec.get(6).map(|m| m.as_str()),
                spec.get(7).map(|m| m.as_str()),
                &http_policy,
                native,
            )?);
        }
        let (_, inherited, _) = compat::layout_sources(&pages_dir, &path, &source)?;
        let data_blocks = format!("{inherited}\n{source}");
        let mut bindings = BTreeMap::new();
        let mut inline_reads = BTreeSet::new();
        for table in declarations.tables.keys() {
            table_pages
                .entry(table.clone())
                .or_insert_with(|| route.clone());
            bindings.insert(table.clone(), Binding::Table(table.clone()));
        }
        for block in blocks.captures_iter(&data_blocks) {
            let mut lines: Vec<String> = Vec::new();
            for line in block[1].lines().map(str::trim).filter(|s| !s.is_empty()) {
                if assign.is_match(line)
                    || action.is_match(line)
                    || inline_get.is_match(line)
                    || lines.is_empty()
                {
                    lines.push(line.into());
                } else {
                    lines.last_mut().unwrap().push(' ');
                    lines.last_mut().unwrap().push_str(line);
                }
            }
            for line in lines.iter().map(String::as_str) {
                if let Some(m) = assign.captures(line) {
                    if matches!(
                        &m[1],
                        "session" | "flash" | "path" | "errors" | "values" | "params" | "query"
                    ) {
                        return Err("data binding cannot shadow a reserved ambient".into());
                    }
                    let binding = if let Some(name) = m[2].strip_prefix("rust:") {
                        if let Some(run) = native.db_source(name) {
                            Binding::DbNative(run)
                        } else {
                            Binding::Native(native.source(name).ok_or_else(|| {
                                format!("Rust source {name} is not compiled into this binary")
                            })?)
                        }
                    } else if m[2].starts_with("https://") || m[2].starts_with("http://") {
                        Binding::Http(http_policy.source(&m[2])?)
                    } else if m[2].starts_with("./queries/") && m[2].ends_with(".sql") {
                        let query_path = local(root, &m[2])?;
                        let source = text_file(&query_path)
                            .map_err(|e| format!("{}: {e}", query_path.display()))?;
                        let query = Sql::new(source.trim());
                        backend.validate(&query, true).map_err(|e| {
                            format!("{}: binding {}: {e}", query_path.display(), &m[1])
                        })?;
                        Binding::Query(query)
                    } else if m[2].starts_with("./") && m[2].contains(['*', '?']) {
                        Binding::Content(content::Content::new(root, &m[2])?)
                    } else {
                        let query = Sql::new(&m[2]);
                        backend.validate(&query, true)?;
                        Binding::Query(query)
                    };
                    if bindings
                        .insert(m[1].to_owned(), binding)
                        .is_some_and(|prior| !matches!(prior, Binding::Table(_)))
                    {
                        return Err("duplicate page binding".into());
                    }
                } else if let Some(m) = inline_get.captures(line) {
                    if matches!(
                        &m[2],
                        "session" | "flash" | "path" | "errors" | "values" | "params" | "query"
                    ) {
                        return Err("data binding cannot shadow a reserved ambient".into());
                    }
                    let external = external_sql(root, &m[3])?;
                    let source = external.as_ref().map_or(&m[3], |(_, sql)| sql.trim());
                    compat::register_endpoint(
                        &mut endpoints,
                        backend,
                        "GET",
                        &m[1],
                        source,
                        native,
                    )
                    .map_err(|e| binding_error(&path, external.as_ref(), &m[2], e))?;
                    if declarations.guard.is_some() {
                        let ep = endpoints
                            .get_mut(&("GET".to_owned(), m[1].to_owned()))
                            .expect("registered inline endpoint");
                        ep.guard = declarations.guard.clone();
                        ep.guard_page = Some(route.clone());
                    }
                    let ep = endpoints.get(&("GET".to_owned(), m[1].to_owned())).unwrap();
                    let binding = match &ep.program {
                        compat::EndpointProgram::Sql(sql) => Binding::Query(sql.clone()),
                        compat::EndpointProgram::NativeRead(run) => Binding::Native(*run),
                        compat::EndpointProgram::DbRead(run) => Binding::DbNative(*run),
                        _ => return Err("GET endpoint requires a read source".into()),
                    };
                    if matches!(&binding, Binding::Query(_)) {
                        inline_reads.insert(m[2].to_owned());
                    }
                    bindings.insert(m[2].to_owned(), binding);
                } else if let Some(m) = action.captures(line) {
                    let program = if let Some(name) = m[2].strip_prefix("rust:") {
                        if let Some(run) = native.db_action(name) {
                            WriteProgram::DbNative(run)
                        } else {
                            if pg.is_some() {
                                return Err(
                                    "SQLite-native Rust writes are unavailable in PostgreSQL mode"
                                        .into(),
                                );
                            }
                            WriteProgram::Native(native.action(name).ok_or_else(|| {
                                format!("Rust action {name} is not compiled into this binary")
                            })?)
                        }
                    } else {
                        let external = external_sql(root, &m[2])?;
                        let source = external.as_ref().map_or(&m[2], |(_, sql)| sql.trim());
                        if !writable(source) {
                            return Err(format!(
                                "{}: POST {} requires INSERT, UPDATE, or DELETE",
                                path.display(),
                                &m[1]
                            )
                            .into());
                        }
                        let sql = Sql::new(source);
                        backend
                            .validate(&sql, false)
                            .map_err(|e| binding_error(&path, external.as_ref(), &m[1], e))?;
                        WriteProgram::Sql(sql)
                    };
                    if matches!(&m[1], "/api/login" | "/api/logout" | "/api/signup") {
                        return Err("this form route is reserved for authentication".into());
                    }
                    if writes
                        .insert(
                            m[1].to_owned(),
                            Write {
                                program,
                                source: route.clone(),
                            },
                        )
                        .is_some()
                    {
                        return Err("duplicate POST action".into());
                    }
                } else {
                    return Err(format!("{rel}: unsupported declaration: {line}").into());
                }
            }
        }
        if let Some(guard) = &declarations.guard {
            for root in guard.roots() {
                if !bindings.contains_key(&root) {
                    return Err(format!(
                        "guard {root} needs a declared server binding, not a query value"
                    )
                    .into());
                }
            }
        }
        let markup = jobs_re.replace_all(&source, "");
        let markup = blocks.replace_all(&markup, "");
        let (mut markup, _, mut navigation) = compat::layout_sources(&pages_dir, &path, &markup)?;
        if navigation.is_none() && config["__static"] != Value::Bool(true) {
            (markup, navigation) = compat::standalone_navigation(&pages_dir, &path, &markup)?;
        }
        let live = config["__static"] != Value::Bool(true)
            && (declarations.live || (live_panels && markup.contains("data-spark-live")));
        let navigation = if config["__static"] == Value::Bool(true) {
            None
        } else {
            navigation
        };
        let noindex = compat::noindex(&markup);
        let pager = markup.contains("<spark-pager");
        let controls = pager || markup.contains("<spark-search");
        let client_state = config["__static"] != Value::Bool(true)
            && (markup.contains("bind:")
                || markup.contains("data-spark-state")
                || markup.contains("data-spark-set")
                || markup.contains("data-spark-toggle")
                || markup.contains("state."));

        let template = template::Template::compile(&compat::native_forms(&markup), &includes)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let roots = template.roots();
        let unused_inline_reads = inline_reads
            .into_iter()
            .filter(|name| !roots.contains(name))
            .collect();
        if pages
            .insert(
                route,
                Page {
                    template,
                    bindings,
                    unused_inline_reads,
                    relations,
                    live,
                    guard: declarations.guard,
                    api: declarations.api,
                    navigation,
                    noindex,
                    pager,
                    controls,
                    client_state,
                    cache: declarations.cache,
                },
            )
            .is_some()
        {
            return Err("duplicate page route".into());
        }
    }
    if !pages.contains_key("/") && !api_mode {
        return Err("missing pages/index.html".into());
    }
    for job in &jobs {
        if let Trigger::Table(_, table) = &job.trigger
            && !catalog.has_table(table)
        {
            return Err("job hook references an undeclared table".into());
        }
        if let Trigger::Post(route) = &job.trigger
            && !writes.contains_key(route)
            && !endpoints.contains_key(&("POST".into(), route.clone()))
            && !route
                .strip_prefix("/api/")
                .is_some_and(|table| catalog.has_table(table))
        {
            return Err("job hook references an unknown POST action".into());
        }
    }
    let public = root.join("public");
    files(&public, &mut listed)?;
    let mut assets = BTreeMap::new();
    let mut bytes = 0;
    for path in listed {
        let mime = match path.extension().and_then(|s| s.to_str()) {
            Some("css") => "text/css; charset=utf-8",
            Some("txt") => "text/plain; charset=utf-8",
            Some("xml") => "application/xml; charset=utf-8",
            Some("webmanifest") => "application/manifest+json; charset=utf-8",
            Some("png") => "image/png",
            Some("jpg" | "jpeg") => "image/jpeg",
            Some("webp") => "image/webp",
            Some("woff2") => "font/woff2",
            Some("woff") => "font/woff",
            Some("ttf") => "font/ttf",
            Some("otf") => "font/otf",
            Some("gif") => "image/gif",
            Some("svg") => "image/svg+xml",
            Some("ico") => "image/x-icon",
            Some("avif") => "image/avif",
            _ => continue,
        };
        bytes += path.metadata()?.len();
        if bytes > 16 * 1024 * 1024 {
            return Err("public assets exceed 16 MiB".into());
        }
        let key = format!("/{}", path.strip_prefix(&public)?.display());
        assets.insert(key, (mime, fs::read(path)?.into()));
    }
    let components = components::Components::load(root)?;
    let component_css = components.style_css();
    if !component_css.is_empty() {
        assets.insert(
            "/__spark/components.css".into(),
            ("text/css; charset=utf-8", component_css.into_bytes().into()),
        );
    }
    let mut paged_assets = Vec::new();
    page_files(root, &mut paged_assets)?;
    for path in paged_assets {
        let mime = match path.extension().and_then(|s| s.to_str()) {
            Some("css") => "text/css; charset=utf-8",
            Some("png") => "image/png",
            Some("jpg" | "jpeg") => "image/jpeg",
            Some("gif") => "image/gif",
            Some("webp") => "image/webp",
            Some("svg") => "image/svg+xml",
            Some("woff2") => "font/woff2",
            _ => continue,
        };
        bytes += path.metadata()?.len();
        if bytes > 16 * 1024 * 1024 {
            return Err("static assets exceed 16 MiB".into());
        }
        let name = format!("/{}", path.strip_prefix(&pages_dir)?.display());
        assets.entry(name).or_insert((mime, fs::read(path)?.into()));
    }
    let mut error_templates = BTreeMap::new();
    if pages_dir != root {
        for code in [400, 401, 403, 404, 410, 422, 429, 500, 503] {
            let error = root.join(format!("{code}.html"));
            if error.is_file() && !pages.contains_key(&format!("/{code}")) {
                let raw = text_file(&error)?;
                error_templates.insert(code, template::Template::compile(&raw, &includes)?);
            }
        }
    }
    let media = media::Media::build(config, &mut assets)?;
    let api_models = if openapi {
        api_doc::Models::collect(&db, pg.as_ref(), table_pages.keys().cloned(), auth.as_ref())?
    } else {
        api_doc::Models::default()
    };
    Ok(Arc::new(App {
        pages,
        error_templates,
        writes,
        assets,
        media,
        browser_streams,
        browser_order_flow,
        browser_actions: config["browserActions"] == Value::Bool(true),
        compress_html: config["compressHtml"] == Value::Bool(true),
        browser_notifications,
        push,
        db: Mutex::new(db),
        events: broadcast::channel(32).0,
        data_cache: Mutex::default(),
        dev_epoch: if env::var("SPARK_DEV_MODE").as_deref() == Ok("1")
            && config["__static"] != Value::Bool(true)
        {
            Some(format!(
                "{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_nanos()
            ))
        } else {
            None
        },
        jobs,
        auth,
        signup,
        panel_history: Mutex::new(panel_delta::History::new()),
        catalog,
        table_pages,
        endpoints,
        private,
        api_mode,
        api_health,
        cors,
        openapi,
        api_models,
        flash: flash::Flash::new(None)?,
        components,
        component_templates: Mutex::default(),
        fragments: includes,
        uploads,
        middleware,
        mailer,
        magic,
        auth_provider,
        provider_signup: signup && config["auth"]["providerSignup"] == Value::Bool(true),
        request_headers: parse_request_headers(&config["requestHeaders"])?,
        response_headers: parse_response_headers(&config["headers"])?,
        data_endpoints: config["dataEndpoints"]
            .as_bool()
            .unwrap_or(api_health && !api_mode),
        limiter: rate::Limiter::new(&config["rateLimit"], inline_rates)?,
        site_origin: site_origin(&config["siteUrl"])?.or(site_origin(&config["externalOrigin"])?),
        external_origin: match site_origin(&config["externalOrigin"])? {
            Some(origin) if origin.starts_with("https://") => Some(origin),
            Some(_) => {
                return Err(
                    "externalOrigin requires HTTPS behind a trusted local reverse proxy".into(),
                );
            }
            None => None,
        },
        lan_host: lan_host(config)?,
        image_origins: image_origins(&config["imageOrigins"])?,
        image_sources: image_source::Sources::configure(&config["imageSources"])?,
        pg,
    }))
}

struct ViewRequest<'a> {
    path: &'a str,
    query: Fields,
    raw_query: &'a str,
    headers: Fields,
    user: Option<&'a auth::User>,
    baseline: Option<&'a str>,
    cookie: Option<&'a str>,
    form: Option<Data>,
    data_only: bool,
}

fn table_access<'a>(app: &'a App, user: Option<&auth::User>) -> crud::Access<'a> {
    crud::Access {
        auth_table: app.auth.as_ref().map(|a| a.table()),
        owner: user.and_then(|u| u.profile["id"].as_i64()),
        admin: user.is_some_and(auth::User::is_admin),
    }
}

fn find_endpoint<'a>(
    app: &'a App,
    method: &str,
    path: &str,
) -> Option<(&'a compat::Endpoint, Fields)> {
    app.endpoints
        .get(&(method.to_owned(), path.to_owned()))
        .map(|endpoint| (endpoint, Fields::new()))
        .or_else(|| {
            app.endpoints
                .iter()
                .filter(|((kind, _), _)| kind == method)
                .filter_map(|((_, key), endpoint)| {
                    matches_page(key, path).map(|params| (endpoint, params))
                })
                .min_by_key(|(_, params)| params.len())
        })
}

fn query_rows(db: &Connection, sql: &Sql, input: &Input) -> Result<Vec<Value>> {
    read_statement(&mut db.prepare(&sql.text)?, sql, input)
}
fn query_rows_cached(db: &Connection, sql: &Sql, input: &Input) -> Result<Vec<Value>> {
    let mut stmt = db.prepare_cached(&sql.text)?;
    read_statement(&mut stmt, sql, input)
}
fn read_statement(
    stmt: &mut rusqlite::Statement<'_>,
    sql: &Sql,
    input: &Input,
) -> Result<Vec<Value>> {
    let names = stmt
        .column_names()
        .iter()
        .map(|s| s.to_string())
        .collect::<Vec<_>>();
    let mut rows = stmt.query(params_from_iter(sql.values(input)?))?;
    let mut output = Vec::new();
    let mut bytes = 0;
    while let Some(row) = rows.next()? {
        if output.len() == 1000 {
            return Err("query returned more than 1000 rows".into());
        }
        let mut values = Data::new();
        for (i, key) in names.iter().enumerate() {
            let (name, typed_json) = key
                .strip_suffix(":json")
                .map_or((key.as_str(), false), |name| (name, true));
            values.insert(
                name.to_owned(),
                match row.get_ref(i)? {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(n) => Value::Number(n.into()),
                    ValueRef::Real(n) => serde_json::Number::from_f64(n)
                        .map(Value::Number)
                        .unwrap_or(Value::Null),
                    ValueRef::Text(v) => {
                        bytes += v.len();
                        if bytes > 1024 * 1024 {
                            return Err("query output exceeds 1 MiB".into());
                        }
                        let value = std::str::from_utf8(v)?;
                        if typed_json {
                            serde_json::from_str(value)?
                        } else {
                            Value::String(value.to_owned())
                        }
                    }
                    ValueRef::Blob(_) => {
                        return Err(
                            "queries exposed through HTML or JSON require scalar values".into()
                        );
                    }
                },
            );
        }
        output.push(Value::Object(values));
    }
    Ok(output)
}

/// Encode SQLite result rows directly for public JSON endpoints. Avoid a
/// temporary object tree and its allocations while preserving the existing
/// row limits, typed JSON aliases, duplicate-name semantics and null values.
fn query_json_bytes(db: &Connection, sql: &Sql, input: &Input, one: bool) -> Result<Vec<u8>> {
    let mut stmt = db.prepare_cached(&sql.text)?;
    let mut columns = Vec::with_capacity(stmt.column_count());
    let mut names = BTreeSet::new();
    for key in stmt.column_names() {
        let (name, typed) = key
            .strip_suffix(":json")
            .map_or((key, false), |v| (v, true));
        if !names.insert(name.to_owned()) {
            // The map-based path preserves last-column-wins behavior.
            let rows = read_statement(&mut stmt, sql, input)?;
            let data = if one {
                rows.into_iter().next().unwrap_or(Value::Null)
            } else {
                Value::Array(rows)
            };
            return Ok(serde_json::to_vec(&data)?);
        }
        let mut encoded = serde_json::to_vec(name)?;
        encoded.push(b':');
        columns.push((encoded, typed));
    }
    let mut rows = stmt.query(params_from_iter(sql.values(input)?))?;
    let mut output = Vec::with_capacity(4096);
    if !one {
        output.push(b'[');
    }
    let mut count = 0;
    let mut bytes = 0;
    while let Some(row) = rows.next()? {
        if count == 1000 {
            return Err("query returned more than 1000 rows".into());
        }
        // A LIMIT 1 endpoint produces a single object or null.
        if count > 0 && one {
            return Err("single-row endpoint returned multiple rows".into());
        }
        if count > 0 {
            output.push(b',');
        }
        output.push(b'{');
        for (index, (key, typed)) in columns.iter().enumerate() {
            if index > 0 {
                output.push(b',');
            }
            output.extend_from_slice(key);
            match row.get_ref(index)? {
                ValueRef::Null => output.extend_from_slice(b"null"),
                ValueRef::Integer(n) => serde_json::to_writer(&mut output, &n)?,
                ValueRef::Real(n) => serde_json::to_writer(&mut output, &n)?,
                ValueRef::Text(v) => {
                    bytes += v.len();
                    if bytes > 1024 * 1024 {
                        return Err("query output exceeds 1 MiB".into());
                    }
                    let value = std::str::from_utf8(v)?;
                    if *typed {
                        serde_json::to_writer(&mut output, &serde_json::from_str::<Value>(value)?)?;
                    } else {
                        serde_json::to_writer(&mut output, value)?;
                    }
                }
                ValueRef::Blob(_) => {
                    return Err("queries exposed through HTML or JSON require scalar values".into());
                }
            }
        }
        output.push(b'}');
        count += 1;
    }
    if one && count == 0 {
        output.extend_from_slice(b"null");
    }
    if !one {
        output.push(b']');
    }
    Ok(output)
}
fn describe_api(app: &App) -> Value {
    use std::collections::BTreeSet;
    let mut routes: BTreeSet<(String, String)> = app
        .endpoints
        .keys()
        .map(|(m, p)| (p.clone(), m.clone()))
        .collect();
    routes.extend(app.writes.keys().map(|p| (p.clone(), "POST".into())));
    for table in app.table_pages.keys().filter(|table| {
        !app.auth
            .as_ref()
            .is_some_and(|auth| table.eq_ignore_ascii_case(auth.table()))
    }) {
        let base = format!("/api/{table}");
        for method in ["GET", "POST"] {
            routes.insert((base.clone(), method.into()));
        }
        for method in ["GET", "PUT", "PATCH", "DELETE"] {
            routes.insert((format!("{base}/[id]"), method.into()));
        }
    }
    if let Some(auth) = &app.auth {
        let base = format!("/api/{}", auth.table());
        routes.insert((base.clone(), "GET".into()));
        for method in ["GET", "PATCH", "PUT", "DELETE"] {
            routes.insert((format!("{base}/[id]"), method.into()));
        }
    }
    let mut paths = BTreeMap::<String, Data>::new();
    for (route, method) in routes {
        let parts = route
            .strip_prefix("/api/")
            .and_then(|s| s.split('/').next());
        let generated = !app.endpoints.contains_key(&(method.clone(), route.clone()))
            && !app.writes.contains_key(&route);
        let shape = if generated {
            parts.and_then(|t| app.api_models.tables.get(t))
        } else {
            None
        };
        let single = route.ends_with("/[id]");
        let mut params = Vec::new();
        let route = route
            .split('/')
            .map(|part| {
                if let Some(name) = part.strip_prefix('[').and_then(|p| p.strip_suffix(']')) {
                    params.push(
                        json!({"name":name,"in":"path","required":true,"schema":{"type":"string"}}),
                    );
                    format!("{{{name}}}")
                } else {
                    part.into()
                }
            })
            .collect::<Vec<_>>()
            .join("/");
        let mut data = json!({
            "parameters":params,
            "responses":{
                "200":{"description":"Successful response"},
                "201":{"description":"Record created"},
                "303":{"description":"Browser form redirect"},
                "401":{"description":"Authentication required"},
                "404":{"description":"Not found"},
                "422":{"description":"Invalid input"}
            }
        });
        if method != "GET" && method != "DELETE" {
            data["requestBody"] = json!({"required":true,"content":{
                "application/json":{"schema":{"type":"object"}},
                "application/x-www-form-urlencoded":{"schema":{"type":"object"}}
            }});
        }
        if let Some(shape) = shape {
            let reference = json!({"$ref":format!("#/components/schemas/{}",shape.row)});
            let response = if method == "GET" && !single {
                json!({"type":"array","items":reference})
            } else if method == "DELETE" {
                json!({"type":"object"})
            } else {
                reference
            };
            let status = if method == "POST" { "201" } else { "200" };
            data["responses"][status]["content"] = json!({"application/json":{"schema":response}});
            if method != "GET" && method != "DELETE" {
                let input = json!({"$ref":format!("#/components/schemas/{}",shape.input)});
                data["requestBody"]["content"] = json!({"application/json":{"schema":input},"application/x-www-form-urlencoded":{"schema":input}});
            }
        }
        if app.private || shape.is_some_and(|s| s.scoped) {
            data["security"] = json!([{"session":[]}]);
        }
        paths
            .entry(route)
            .or_default()
            .insert(method.to_ascii_lowercase(), data);
    }
    json!({"openapi":"3.1.0","info":{"title":"Spark SSR HTML API","version":env!("CARGO_PKG_VERSION")},
          "paths":paths,"components":{"schemas":app.api_models.schemas,"securitySchemes":{"session":{"type":"apiKey","in":"cookie","name":"spark_html_session"}}}})
}

fn authorize_guard(
    app: &App,
    guard: &table_declarations::Guard,
    page: Option<&Page>,
    db: &Connection,
    input: &Input,
    user: Option<&auth::User>,
) -> Result<bool> {
    if !guard.requires_data() {
        return Ok(guard.allows(user));
    }
    let Some(page) = page else { return Ok(false) };
    let mut data = Data::new();
    for name in guard.roots() {
        let Some(binding) = page.bindings.get(&name) else {
            return Ok(false);
        };
        let value = match binding {
            Binding::Query(sql) => {
                let rows = if let Some(pg) = &app.pg {
                    pg.read(sql, input)?
                } else {
                    let _g = guard_read(db, app.auth.is_some());
                    query_rows(db, sql, input)?
                };
                if ONE_ROW.is_match(&sql.text) {
                    rows.into_iter().next().unwrap_or(Value::Null)
                } else {
                    Value::Array(rows)
                }
            }
            Binding::Table(table) => {
                if let Some(pg) = &app.pg {
                    json!(
                        app.catalog
                            .read_postgres(pg, table, &input.query, table_access(app, user))?
                            .unwrap_or_default()
                    )
                } else {
                    json!(
                        app.catalog
                            .read_scoped(db, table, &input.query, table_access(app, user))?
                            .unwrap_or_default()
                    )
                }
            }
            Binding::Native(run) => run(input)?,
            Binding::DbNative(run) => run(
                &native::ReadContext {
                    sqlite: db,
                    pg: app.pg.as_ref(),
                    protect: app.auth.is_some(),
                },
                input,
            )?,
            Binding::Content(source) => source.read()?,
            Binding::Http(source) => source.get(input)?,
        };
        data.insert(name, value);
    }
    Ok(guard.allows_resolved(user, &data))
}
fn read_api(
    app: &App,
    path: &str,
    query: &Fields,
    headers: &Fields,
    user: Option<&auth::User>,
) -> Result<Response> {
    if app.private && user.is_none() {
        return Ok(StatusCode::UNAUTHORIZED.into_response());
    }
    if path == "/api/openapi.json" && app.openapi {
        return Ok(Json(describe_api(app)).into_response());
    }
    if path == "/api/health" && app.api_health {
        return Ok(Json(json!({"ok":true})).into_response());
    }
    let db = app.db.lock().map_err(|_| "database lock poisoned")?;
    if let Some(auth) = &app.auth {
        let base = format!("/api/{}", auth.table());
        if path == base || path.strip_prefix(&base).is_some_and(|s| s.starts_with('/')) {
            let Some(user) = user else {
                return Ok(StatusCode::UNAUTHORIZED.into_response());
            };
            let single = path != base;
            let requested = if single {
                let Some(id) = path
                    .strip_prefix(&base)
                    .and_then(|s| s.strip_prefix('/'))
                    .and_then(|s| s.parse::<i64>().ok())
                    .filter(|n| *n > 0)
                else {
                    return Ok(StatusCode::NOT_FOUND.into_response());
                };
                Some(id)
            } else {
                None
            };
            let rows = auth.account_rows(&db, user, requested)?;
            return Ok(if single {
                rows.into_iter()
                    .next()
                    .map(|r| Json(r).into_response())
                    .unwrap_or_else(|| StatusCode::NOT_FOUND.into_response())
            } else {
                Json(rows).into_response()
            });
        }
    }
    if let Some((endpoint, params)) = find_endpoint(app, "GET", path) {
        let input = Input {
            path: path.into(),
            method: "GET".into(),
            params,
            query: query.clone(),
            headers: headers.clone(),
            session_id: table_access(app, user).owner,
            ..Default::default()
        };
        if let Some(guard) = &endpoint.guard
            && !authorize_guard(
                app,
                guard,
                endpoint.guard_page.as_ref().and_then(|p| app.pages.get(p)),
                &db,
                &input,
                user,
            )?
        {
            return Ok(
                StatusCode::from_u16(guard.status.unwrap_or(if user.is_some() {
                    403
                } else {
                    401
                }))?
                .into_response(),
            );
        }
        if app.auth.is_none()
            && app.pg.is_none()
            && let compat::EndpointProgram::Sql(sql) = &endpoint.program
        {
            let bytes = query_json_bytes(&db, sql, &input, endpoint.one)?;
            drop(db);
            return Ok(([(header::CONTENT_TYPE, "application/json")], bytes).into_response());
        }
        let value = match &endpoint.program {
            compat::EndpointProgram::Sql(sql) => {
                let rows = if let Some(pg) = &app.pg {
                    pg.read(sql, &input)?
                } else {
                    let _guard = guard_read(&db, app.auth.is_some());
                    if app.auth.is_none() {
                        query_rows_cached(&db, sql, &input)?
                    } else {
                        query_rows(&db, sql, &input)?
                    }
                };
                if endpoint.one {
                    rows.into_iter().next().unwrap_or(Value::Null)
                } else {
                    Value::Array(rows)
                }
            }
            compat::EndpointProgram::NativeRead(run) => run(&input)?,
            compat::EndpointProgram::DbRead(run) => run(
                &native::ReadContext {
                    sqlite: &db,
                    pg: app.pg.as_ref(),
                    protect: app.auth.is_some(),
                },
                &input,
            )?,
            _ => return Ok(StatusCode::METHOD_NOT_ALLOWED.into_response()),
        };
        drop(db);
        return Ok(Json(value).into_response());
    }
    let found = if let Some(pg) = &app.pg {
        drop(db);
        let mut client = pg.connect()?;
        let mut tx = client.build_transaction().read_only(true).start()?;
        let found = app.catalog.handle_postgres(
            &mut tx,
            "GET",
            path,
            query,
            &Data::new(),
            table_access(app, user),
        )?;
        tx.commit()?;
        found
    } else {
        app.catalog.handle_scoped(
            &db,
            "GET",
            path,
            query,
            &Data::new(),
            table_access(app, user),
        )?
    };
    match found {
        Some(out) => Ok((StatusCode::from_u16(out.status)?, Json(out.body)).into_response()),
        None => Ok(StatusCode::NOT_FOUND.into_response()),
    }
}

fn read_page(app: &App, view: ViewRequest<'_>) -> Result<Response> {
    let ViewRequest {
        path,
        query,
        raw_query,
        headers,
        user,
        baseline,
        cookie,
        form,
        data_only,
    } = view;
    if path.starts_with("/api/") {
        return read_api(app, path, &query, &headers, user);
    }
    if let Some(id) = path.strip_prefix("/uploads/")
        && let Some(policy) = app.uploads
    {
        if app.private && user.is_none() {
            return Ok(StatusCode::NOT_FOUND.into_response());
        }
        if let Some(pg) = &app.pg {
            return policy.download_pg(pg, id, table_access(app, user).owner);
        }
        let db = app.db.lock().map_err(|_| "database lock poisoned")?;
        return policy.download(&db, id, table_access(app, user).owner);
    }
    if let Some((mime, bytes)) = app.assets.get(path) {
        return Ok(([(header::CONTENT_TYPE, *mime)], bytes.clone()).into_response());
    }
    if let Some(auth) = &app.auth {
        if path == "/login/magic" && app.magic.is_some() {
            let token = query.get("token").map(String::as_str).unwrap_or_default();
            return Ok(magic_confirm(token));
        }
        if path == "/login" {
            if user.is_some() {
                return Ok(Redirect::to("/").into_response());
            }
            if !app.pages.contains_key(path) {
                return Ok(login_form(auth, None, StatusCode::OK, app.magic.is_some()));
            }
        } else if path == "/signup" {
            if !app.signup {
                return Ok(StatusCode::NOT_FOUND.into_response());
            }
            if user.is_some() {
                return Ok(Redirect::to("/").into_response());
            }
            if !app.pages.contains_key(path) {
                return Ok(signup_form(auth));
            }
        } else if path == "/logout" {
            if user.is_none() {
                return Ok(Redirect::to("/login").into_response());
            }
            if !app.pages.contains_key(path) {
                return Ok(Html(r#"<!doctype html><title>Sign out</title><h1>Sign out?</h1><form method="post" action="/api/logout"><button>Sign out</button></form>"#).into_response());
            }
        }
        if app.private && user.is_none() && !matches!(path, "/login" | "/signup") {
            return Ok(Redirect::to("/login").into_response());
        }
    }
    if let Some(code) = path
        .strip_prefix('/')
        .and_then(|s| s.parse::<u16>().ok())
        .filter(|code| (400..600).contains(code))
    {
        if app.pages.contains_key(path) || app.error_templates.contains_key(&code) {
            return Ok(styled_error(app, StatusCode::from_u16(code)?));
        }
    }
    if path == "/" && app.api_mode && !app.pages.contains_key("/") {
        return Ok(Json(json!({"api":describe_api(app)["paths"].as_object().map(|m|m.keys().collect::<Vec<_>>()).unwrap_or_default()})).into_response());
    }
    let page = app
        .pages
        .get(path)
        .map(|page| (page, Fields::new()))
        .or_else(|| {
            app.pages
                .iter()
                .filter_map(|(key, page)| matches_page(key, path).map(|params| (page, params)))
                .min_by_key(|(_, params)| params.len())
        });
    let Some((page, params)) = page else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    if let Some(guard) = &page.guard
        && !guard.requires_data()
        && !guard.allows(user)
    {
        return Ok(if let Some(status) = guard.status {
            StatusCode::from_u16(status)?.into_response()
        } else if user.is_none() || guard.explicit_redirect {
            Redirect::to(&guard.redirect).into_response()
        } else {
            StatusCode::FORBIDDEN.into_response()
        });
    }
    let mut query = query;
    if page.pager {
        query.entry("page".into()).or_insert("1".into());
    }
    let input = Input {
        path: path.into(),
        method: "GET".into(),
        query,
        params,
        headers,
        session_id: user.and_then(|u| u.profile["id"].as_i64()),
        ..Default::default()
    };
    // Only unauthenticated apps use this bounded page-binding cache. Never
    // cache a session's data, form errors, verified profile or flash message.
    let json_view = data_only || page.api.unwrap_or(app.api_mode);
    let skip_unused =
        !json_view && page.guard.is_none() && input.params.is_empty() && form.is_none();
    let markup_only = skip_unused && cookie.is_none();
    let cache_key = if app.auth.is_none() && page.cache.is_some() && form.is_none() {
        Some(json!([path, input.params, input.query, input.headers, json_view]).to_string())
    } else {
        None
    };
    let profile_start = std::time::Instant::now();
    let (cached, epoch) = if let Some(key) = &cache_key {
        let mut cache = app.data_cache.lock().map_err(|_| "cache lock poisoned")?;
        (cache.get(key, markup_only), cache.epoch)
    } else {
        (None, 0)
    };
    // A composed page must never outlive a reused query's expiration.
    let mut cache_expiry = profile_start + Duration::from_secs(page.cache.unwrap_or(0));
    let mut cached_markup = None;
    let (mut data, page_details) = if let Some((expires, cached, markup)) = cached {
        cache_expiry = expires;
        cached_markup = markup;
        cached
    } else {
        let mut external_values = BTreeMap::new();
        for (name, binding) in &page.bindings {
            if skip_unused && page.unused_inline_reads.contains(name) {
                continue;
            }
            match (binding, &app.pg) {
                (Binding::Http(source), _) => {
                    external_values.insert(name, source.get(&input)?);
                }
                (Binding::Table(table), Some(pg))
                    if !app.auth.as_ref().is_some_and(|a| a.table() == table) =>
                {
                    external_values.insert(
                        name,
                        json!(
                            app.catalog
                                .read_postgres(pg, table, &input.query, table_access(app, user))?
                                .unwrap_or_default()
                        ),
                    );
                }
                (Binding::Query(sql), Some(pg)) => {
                    let rows = pg.read(sql, &input)?;
                    let value = if ONE_ROW.is_match(&sql.text) {
                        rows.into_iter().next().unwrap_or(Value::Null)
                    } else {
                        Value::Array(rows)
                    };
                    external_values.insert(name, value);
                }
                _ => {}
            }
        }
        let db = app.db.lock().map_err(|_| "database lock poisoned")?;
        let db_wait = profile_start.elapsed();
        let mut data = Data::new();
        if let Some(user) = user {
            data.insert("session".into(), json!(user.profile));
        }
        for (name, binding) in &page.bindings {
            if skip_unused && page.unused_inline_reads.contains(name) {
                continue;
            }
            let binding_start = std::time::Instant::now();
            if let Some(value) = external_values.remove(name) {
                data.insert(name.clone(), value);
                continue;
            }
            let value = match binding {
                Binding::Native(get) => get(&input)?,
                Binding::DbNative(get) => get(
                    &native::ReadContext {
                        sqlite: &db,
                        pg: app.pg.as_ref(),
                        protect: app.auth.is_some(),
                    },
                    &input,
                )?,
                Binding::Content(source) => source.read()?,
                Binding::Http(_) => Value::Null,
                Binding::Table(table) if app.auth.as_ref().is_some_and(|a| a.table() == table) => {
                    json!(if let Some(user) = user {
                        app.auth.as_ref().unwrap().account_rows(&db, user, None)?
                    } else {
                        Vec::new()
                    })
                }
                Binding::Table(table) => json!(
                    app.catalog
                        .read_scoped(&db, table, &input.query, table_access(app, user))?
                        .unwrap_or_default()
                ),
                Binding::Query(sql) => {
                    let rows = if let Some(pg) = &app.pg {
                        pg.read(sql, &input)?
                    } else {
                        let _guard = guard_read(&db, app.auth.is_some());
                        if cache_key.is_some() {
                            // Only explicitly cache-enabled public pages participate.
                            // SQL text and its actual typed parameters, not unrelated
                            // URL filters, determine whether results can be reused.
                            let key =
                                json!([sql.text, format!("{:?}", sql.values(&input)?)]).to_string();
                            let cached = {
                                app.data_cache
                                    .lock()
                                    .map_err(|_| "cache lock poisoned")?
                                    .query(&key)
                            };
                            if let Some((expires, rows)) = cached {
                                cache_expiry = cache_expiry.min(expires);
                                rows.as_array().cloned().unwrap_or_default()
                            } else {
                                let rows = query_rows_cached(&db, sql, &input)?;
                                app.data_cache
                                    .lock()
                                    .map_err(|_| "cache lock poisoned")?
                                    .insert_query(
                                        key,
                                        cache_expiry,
                                        epoch,
                                        Value::Array(rows.clone()),
                                    );
                                rows
                            }
                        } else if app.auth.is_none() {
                            query_rows_cached(&db, sql, &input)?
                        } else {
                            query_rows(&db, sql, &input)?
                        }
                    };
                    if ONE_ROW.is_match(&sql.text) {
                        rows.into_iter().next().unwrap_or(Value::Null)
                    } else {
                        Value::Array(rows)
                    }
                }
            };
            if env::var_os("SPARK_PROFILE").is_some() {
                eprintln!(
                    "spark-profile {name} {:.2}ms",
                    binding_start.elapsed().as_secs_f64() * 1000.0
                );
            }
            data.insert(name.clone(), value);
        }
        if env::var_os("SPARK_PROFILE").is_some() {
            eprintln!(
                "spark-profile db wait {:.2}ms",
                db_wait.as_secs_f64() * 1000.0
            );
        }
        data.entry("path").or_insert(json!(path));
        for (name, value) in input.params.iter().chain(input.query.iter()) {
            if identifier(name)
                && !matches!(
                    name.as_str(),
                    "session" | "flash" | "path" | "errors" | "values"
                )
            {
                data.entry(name.clone()).or_insert(json!(value));
            }
        }
        app.catalog.attach_relations(
            &db,
            app.pg.as_ref(),
            &page.relations,
            &mut data,
            table_access(app, user),
        )?;
        let mut page_details = BTreeMap::new();
        if page.controls {
            for binding in page.bindings.values() {
                if let Binding::Table(table) = binding
                    && let Some(details) = app.catalog.page_details(
                        &db,
                        app.pg.as_ref(),
                        table,
                        &input.query,
                        table_access(app, user),
                    )?
                {
                    page_details.insert(table.clone(), details);
                }
            }
        }
        drop(db);
        if let Some(key) = &cache_key {
            app.data_cache
                .lock()
                .map_err(|_| "cache lock poisoned")?
                .insert(
                    key.clone(),
                    cache_expiry,
                    epoch,
                    (data.clone(), page_details.clone()),
                );
        }
        (data, page_details)
    };
    if let Some(guard) = &page.guard
        && guard.requires_data()
        && !guard.allows_resolved(user, &data)
    {
        return Ok(if let Some(status) = guard.status {
            StatusCode::from_u16(status)?.into_response()
        } else if guard.explicit_redirect {
            Redirect::to(&guard.redirect).into_response()
        } else {
            StatusCode::FORBIDDEN.into_response()
        });
    }
    let missing_route = !input.params.is_empty() && page.bindings.iter().any(|(name,binding)|
        matches!(binding,Binding::Query(sql) if ONE_ROW.is_match(&sql.text) && sql.has_path_parameter(&input.params))
        && data.get(name).is_some_and(Value::is_null));
    let form_errors = form.is_some();
    if let Some(fields) = form {
        data.extend(fields);
    }
    if (data_only || page.api.unwrap_or(app.api_mode)) && !form_errors {
        return Ok((
            if missing_route {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::OK
            },
            Json(data),
        )
            .into_response());
    }
    let flash = if baseline.is_none() && !form_errors {
        app.flash.take(cookie, app.external_origin.is_some())
    } else {
        None
    };
    if let Some((message, _)) = &flash {
        data.insert("flash".into(), json!(message));
    }
    let render_start = std::time::Instant::now();
    let (html, status) =
        if let Some(cached) = cached_markup.filter(|_| flash.is_none() && !form_errors) {
            cached
        } else {
            let (html, status) = page.template.render(&data)?;
            let html = if components::has_import(&html) {
                app.components.expand(&html, |component, props| {
                    // Component source and projected-slot shape are immutable during this
                    // app generation. Reuse the parsed template, never its rendered data.
                    let compiled = {
                        let mut cache = app
                            .component_templates
                            .lock()
                            .map_err(|_| "component template cache lock poisoned")?;
                        if let Some(template) = cache.get(component) {
                            Arc::clone(template)
                        } else {
                            let compiled =
                                Arc::new(template::Template::compile(component, &app.fragments)?);
                            if cache.len() < 512 {
                                cache.insert(component.to_owned(), Arc::clone(&compiled));
                            }
                            compiled
                        }
                    };
                    compiled.render(props).map(|(html, _)| html)
                })?
            } else {
                html
            };
            let html = if page.controls {
                compat::list_controls(&html, &input.query, &page_details)
            } else {
                html
            };
            let html = if app.assets.contains_key("/__spark/components.css") {
                html.replacen(
                    "</head>",
                    r#"<link rel="stylesheet" href="/__spark/components.css"></head>"#,
                    1,
                )
            } else {
                html
            };
            let html = app.media.render(&compat::derive_social_head(&html));
            if flash.is_none()
                && !form_errors
                && let Some(key) = &cache_key
            {
                app.data_cache
                    .lock()
                    .map_err(|_| "cache lock poisoned")?
                    .insert_markup(key, cache_expiry, epoch, (html.clone(), status));
            }
            (html, status)
        };
    if missing_route && status.is_none() && !form_errors {
        return Ok(styled_error(app, StatusCode::NOT_FOUND));
    }
    let html = compat::render_flash(&html, flash.as_ref().map(|(message, _)| message.as_str()));
    let status = status
        .or_else(|| form_errors.then_some(422))
        .or_else(|| missing_route.then_some(404))
        .map(StatusCode::from_u16)
        .transpose()?
        .unwrap_or(StatusCode::OK);
    let stream_page = app.browser_streams.enabled();
    let suggest_page = html.contains("data-spark-suggest=");
    let countdown_page = html.contains("data-spark-countdown=")
        || html.contains("data-spark-countdown-local=")
        || html.contains("data-spark-local-time=")
        || html.contains("data-spark-local-title=");
    let notice_page = app.browser_notifications && html.contains("data-spark-notices=");
    let html = if page.live
        || page.navigation.is_some()
        || page.client_state
        || app.dev_epoch.is_some()
        || stream_page
        || app.browser_order_flow
        || app.browser_actions
        || notice_page
        || suggest_page
        || countdown_page
    {
        let mut module = String::new();
        if countdown_page {
            module.push_str(r#"<script type="module" src="/__spark/countdown.js"></script>"#);
        }
        if suggest_page {
            module.push_str(r#"<script type="module" src="/__spark/suggestions.js"></script>"#);
        }
        if notice_page {
            if app.push.is_some() {
                module.push_str(r#"<meta name="spark-browser-push" content="1">"#);
            }
            module.push_str(r#"<script type="module" src="/__spark/notifications.js"></script>"#);
        }
        if app.browser_actions {
            module.push_str(r#"<script type="module" src="/__spark/actions.js"></script>"#);
        }
        if app.browser_order_flow {
            module.push_str(r#"<script type="module" src="/__spark/orderflow.js"></script>"#);
        }
        if stream_page {
            module.push_str(r#"<script type="module" src="/__spark/streams.js"></script>"#);
        }
        if page.live || page.navigation.is_some() {
            module.push_str(r#"<script type="module" src="/__spark/panels.js"></script>"#);
        }
        if app.dev_epoch.is_some() {
            module.push_str(r#"<script type="module" src="/__spark/dev.js"></script>"#);
        }
        // Root-scoped state controls first paint (e.g. persisted color theme).
        // Load the same runtime before any stylesheet, preserving strict CSP.
        let early_state =
            page.client_state && ROOT_STATE.is_match(&html) && html.contains("<head>");
        let html = if early_state {
            html.replacen(
                "<head>",
                r#"<head><script src="/__spark/state.js"></script>"#,
                1,
            )
        } else {
            html
        };
        if (page.client_state || page.navigation.is_some()) && !early_state {
            module.push_str(r#"<script type="module" src="/__spark/state.js"></script>"#);
        }

        if let Some(layout) = &page.navigation {
            module.push_str(&format!(r#"<meta name="spark-layout" content="{layout}"><script type="module" src="/__spark/navigation.js"></script>"#));
        }
        if page.live && status == StatusCode::OK {
            module.push_str(r#"<meta name="spark-live-page" content="1">"#);
            // An opaque revision never authorizes access. Authentication ran
            // above; filter and complete verified profile partition our cache.
            let scope =
                json!([path, raw_query, input.headers, user.map(|u| &u.profile)]).to_string();
            let update = app
                .panel_history
                .lock()
                .map_err(|_| "panel history lock poisoned")?
                .update(scope, baseline, &html);
            if let Some(update) = update {
                if let Some(patch) = update.patch {
                    return Ok((
                        [(header::CONTENT_TYPE, "application/vnd.spark.delta+json")],
                        patch,
                    )
                        .into_response());
                }
                module.push_str(&format!(
                    r#"<meta name="spark-live-revision" content="{}">"#,
                    update.revision
                ));
            }
        }
        if html.contains("</head>") {
            html.replacen("</head>", &format!("{module}</head>"), 1)
        } else {
            format!("{module}{html}")
        }
    } else {
        html
    };
    if env::var_os("SPARK_PROFILE").is_some() {
        eprintln!(
            "spark-profile {path} render {:.2}ms total {:.2}ms",
            render_start.elapsed().as_secs_f64() * 1000.0,
            profile_start.elapsed().as_secs_f64() * 1000.0
        );
    }
    let mut response = (status, Html(html)).into_response();
    if page.live
        || page.navigation.is_some()
        || page.client_state
        || app.dev_epoch.is_some()
        || stream_page
        || app.browser_order_flow
        || app.browser_actions
        || notice_page
        || suggest_page
        || countdown_page
    {
        response.extensions_mut().insert(LiveHtml);
    }
    if let Some((_, clear)) = flash {
        response
            .headers_mut()
            .append(header::SET_COOKIE, HeaderValue::from_str(&clear)?);
    }
    Ok(response)
}

fn run_job_pg(tx: &mut postgres::Transaction<'_>, job: &Job, input: JobInput<'_>) -> Result<()> {
    match &job.program {
        JobProgram::Postgres(sql) => tx.batch_execute(sql)?,
        JobProgram::DbNative(run) => run(&mut native::WriteContext::postgres(tx), &input)?,
        _ => return Err("SQLite-only job cannot run against PostgreSQL".into()),
    }
    Ok(())
}
fn run_job(tx: &rusqlite::Transaction<'_>, job: &Job, input: JobInput<'_>) -> Result<()> {
    match &job.program {
        JobProgram::Sql(batch) => {
            for sql in batch {
                tx.prepare_cached(&sql.text)?.execute([])?;
            }
        }
        JobProgram::Native(run) => run(tx, &input)?,
        JobProgram::DbNative(run) => run(&mut native::WriteContext::sqlite(tx), &input)?,
        JobProgram::Postgres(_) => return Err("PostgreSQL job invoked on SQLite".into()),
    }
    Ok(())
}

struct WriteRequest<'a> {
    method: &'a str,
    path: &'a str,
    query: Fields,
    headers: Fields,
    body: Data,
    user: Option<&'a auth::User>,
    json: bool,
    referer: Option<String>,
    upload: Option<uploads::Pending>,
}

fn clean_redirect(path: Option<&str>) -> Option<&str> {
    path.filter(|p| local_redirect(p))
}

fn redirect_and_flash(app: &App, dest: &str, message: Option<&str>) -> Result<Response> {
    let mut response = Redirect::to(dest).into_response();
    if let Some(message) = message.filter(|v| !v.is_empty() && v.len() <= 512) {
        response.headers_mut().append(
            header::SET_COOKIE,
            HeaderValue::from_str(&app.flash.issue(message, app.external_origin.is_some())?)?,
        );
    }
    Ok(response)
}

fn render_catalog_response(
    app: &App,
    path: &str,
    body: Data,
    user: Option<&auth::User>,
    wants_json: bool,
    referer: Option<&str>,
    out: crud::Outcome,
) -> Result<Response> {
    let table = path
        .strip_prefix("/api/")
        .and_then(|p| p.split('/').next())
        .unwrap_or("");
    let status = StatusCode::from_u16(out.status)?;
    if let Some(change) = &out.change {
        emit_change(app, change.table.clone());
    }
    if wants_json {
        return Ok((status, Json(out.body)).into_response());
    }
    let dest = clean_redirect(out.redirect.as_deref())
        .or(referer)
        .or_else(|| app.table_pages.get(table).map(String::as_str))
        .unwrap_or("/");
    if status.is_success() {
        return redirect_and_flash(app, dest, out.flash.as_deref());
    }
    if status == StatusCode::UNPROCESSABLE_ENTITY {
        let (path, raw_query) = dest.split_once('?').unwrap_or((dest, ""));
        if app.pages.contains_key(path) {
            let query = form_urlencoded::parse(raw_query.as_bytes())
                .into_owned()
                .collect();
            return read_page(
                app,
                ViewRequest {
                    path,
                    query,
                    raw_query,
                    user,
                    baseline: None,
                    cookie: None,
                    form: Some(compat::errors(&out.body, body)),
                    headers: Fields::new(),
                    data_only: false,
                },
            );
        }
    }
    Ok((status, Json(out.body)).into_response())
}

fn magic_confirm(token: &str) -> Response {
    if !magic::Magic::valid_token(token) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let mut response=Html(format!(r#"<!doctype html><html><head><meta charset="utf-8"><title>Confirm sign in</title></head>
    <body><h1>Confirm sign in</h1><form method="post" action="/api/auth/magic/consume">
    <input type="hidden" name="token" value="{token}"><button>Sign in</button></form></body></html>"#)).into_response();
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}
fn auth_cookie(auth: &auth::Auth, user: &auth::User, secure: bool) -> Result<Response> {
    let mut response = Redirect::to("/").into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&auth.session_cookie(user, secure)?)?,
    );
    Ok(response)
}

fn alternative_auth(
    app: &App,
    auth: &auth::Auth,
    path: &str,
    body: &Data,
) -> Result<Option<Response>> {
    let pending = match path {
        "/api/auth/magic/start" if app.magic.is_some() => {
            let email = body
                .get("email")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if let Ok(Some(user)) = auth.verified_profile(&app.db, email, true)
                && let Some(id) = user.profile["id"].as_i64()
                && let Err(err) =
                    app.magic
                        .as_ref()
                        .unwrap()
                        .issue(&app.db, app.pg.as_ref(), id, email)
            {
                eprintln!("Magic link could not be queued: {err}");
            }
            Some((StatusCode::ACCEPTED,Html("<!doctype html><title>Check your email</title><p>If the account exists, a sign-in link will arrive shortly.</p>")).into_response())
        }
        "/api/auth/magic/consume" if app.magic.is_some() => {
            let token = body.get("token").and_then(Value::as_str).unwrap_or("");
            let claim = app
                .magic
                .as_ref()
                .unwrap()
                .consume(&app.db, app.pg.as_ref(), token)?;
            let user = claim.and_then(|(id, identity)| {
                auth.verified_profile(&app.db, &identity, false)
                    .ok()
                    .flatten()
                    .filter(|user| user.profile["id"].as_i64() == Some(id))
            });
            Some(if let Some(user) = user {
                auth_cookie(auth, &user, app.external_origin.is_some())?
            } else {
                (
                    StatusCode::UNAUTHORIZED,
                    "Sign-in link is invalid or expired",
                )
                    .into_response()
            })
        }
        "/api/auth/provider" if app.auth_provider.is_some() => {
            if auth.provider_attempt().is_err() {
                return Ok(Some(StatusCode::TOO_MANY_REQUESTS.into_response()));
            }
            let assertion = body
                .get("assertion")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= 8192);
            let verified = match assertion {
                Some(s) => app.auth_provider.unwrap()(s)?,
                None => None,
            };
            let user = verified.and_then(|identity| {
                auth.verified_profile(&app.db, &identity, false)
                    .ok()
                    .flatten()
                    .or_else(|| {
                        if app.provider_signup {
                            auth.provision_verified(&app.db, &identity).ok()
                        } else {
                            None
                        }
                    })
            });
            Some(if let Some(user) = user {
                auth_cookie(auth, &user, app.external_origin.is_some())?
            } else {
                (StatusCode::UNAUTHORIZED, "Identity could not be verified").into_response()
            })
        }
        _ => None,
    };
    Ok(pending)
}

fn write(app: &App, request: WriteRequest<'_>) -> Result<Response> {
    let WriteRequest {
        method,
        path,
        query,
        mut body,
        headers,
        user,
        json: wants_json,
        referer,
        upload,
    } = request;
    if let Some(auth) = &app.auth {
        let credential = format!("/api/{}", auth.table());
        if method == "POST" {
            if let Some(response) = alternative_auth(app, auth, path, &body)? {
                return Ok(response);
            }
            match path {
                "/api/login" => return authenticate(app, auth, &body, false),
                "/api/signup" => {
                    return if app.signup {
                        authenticate(app, auth, &body, true)
                    } else {
                        Ok(StatusCode::NOT_FOUND.into_response())
                    };
                }
                "/api/logout" => {
                    let mut response = Redirect::to(
                        clean_redirect(body.get("_redirect").and_then(Value::as_str))
                            .unwrap_or("/login"),
                    )
                    .into_response();
                    response.headers_mut().insert(
                        header::SET_COOKIE,
                        HeaderValue::from_str(&auth::Auth::clear_cookie(
                            app.external_origin.is_some(),
                        ))?,
                    );
                    return Ok(response);
                }
                _ if path == credential => {
                    if query.contains_key("auth") || app.signup {
                        return authenticate(app, auth, &body, !query.contains_key("auth"));
                    }
                    return Ok(StatusCode::FORBIDDEN.into_response());
                }
                _ => {}
            }
        }
        if path
            .strip_prefix(&credential)
            .is_some_and(|s| s.starts_with('/'))
            && matches!(method, "PATCH" | "PUT" | "DELETE")
        {
            let Some(user) = user else {
                return Ok(StatusCode::UNAUTHORIZED.into_response());
            };
            let target = path
                .strip_prefix(&credential)
                .and_then(|s| s.strip_prefix('/'))
                .and_then(|s| s.parse::<i64>().ok());
            if target.is_none() || target != user.profile["id"].as_i64() {
                return Ok(StatusCode::UNAUTHORIZED.into_response());
            }
            if upload.is_some() {
                return Ok(StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response());
            }
            let change = if method == "DELETE" {
                auth.delete_account(&app.db, user).map(|_| None)
            } else {
                auth.change_account(&app.db, user, &body).map(Some)
            };
            return Ok(match change {
                Ok(next) => {
                    let mut response = if wants_json {
                        Json(
                            next.as_ref()
                                .map(|u| json!(u.profile))
                                .unwrap_or_else(|| json!({"ok":true})),
                        )
                        .into_response()
                    } else {
                        Redirect::to(if next.is_some() { "/" } else { "/login" }).into_response()
                    };
                    let cookie = if let Some(next) = next {
                        auth.session_cookie(&next, app.external_origin.is_some())?
                    } else {
                        auth::Auth::clear_cookie(app.external_origin.is_some())
                    };
                    response
                        .headers_mut()
                        .insert(header::SET_COOKIE, HeaderValue::from_str(&cookie)?);
                    response
                }
                Err(auth::AuthError::InvalidInput) => {
                    StatusCode::UNPROCESSABLE_ENTITY.into_response()
                }
                Err(auth::AuthError::Duplicate) => StatusCode::CONFLICT.into_response(),
                Err(auth::AuthError::RateLimited) => StatusCode::TOO_MANY_REQUESTS.into_response(),
                Err(auth::AuthError::InvalidCredentials) => {
                    StatusCode::UNAUTHORIZED.into_response()
                }
                Err(auth::AuthError::Internal(err)) => return Err(err),
            });
        }
        if app.private && user.is_none() {
            return Ok(StatusCode::UNAUTHORIZED.into_response());
        }
    }
    let custom = app.writes.get(path).filter(|_| method == "POST");
    let endpoint = find_endpoint(app, method, path);
    let source_page = custom
        .and_then(|route| app.pages.get(&route.source))
        .or_else(|| {
            endpoint
                .as_ref()
                .and_then(|(ep, _)| ep.guard_page.as_ref())
                .and_then(|p| app.pages.get(p))
        });
    let guard = source_page
        .and_then(|p| p.guard.as_ref())
        .or_else(|| endpoint.as_ref().and_then(|(ep, _)| ep.guard.as_ref()));
    if let Some(guard) = guard {
        let input = Input {
            path: path.into(),
            method: method.into(),
            params: endpoint
                .as_ref()
                .map(|(_, p)| p.clone())
                .unwrap_or_default(),
            query: query.clone(),
            headers: headers.clone(),
            body: body.clone(),
            session_id: user.and_then(|u| u.profile["id"].as_i64()),
            ..Default::default()
        };
        let db = app.db.lock().map_err(|_| "database lock poisoned")?;
        if !authorize_guard(app, guard, source_page, &db, &input, user)? {
            return Ok(
                StatusCode::from_u16(guard.status.unwrap_or(if user.is_some() {
                    403
                } else {
                    401
                }))?
                .into_response(),
            );
        }
    }
    let generated_table =
        if custom.is_none() && endpoint.is_none() && matches!(method, "POST" | "PUT" | "PATCH") {
            path.strip_prefix("/api/")
                .and_then(|p| p.split('/').next())
                .filter(|t| app.catalog.has_table(t))
        } else {
            None
        };
    if let Some(pending) = upload.as_ref() {
        let uses_file = custom.is_some_and(|route| match &route.program {
            WriteProgram::Native(_) | WriteProgram::DbNative(_) => true,
            WriteProgram::Sql(query) => query.accepts_files(pending),
        }) || endpoint
            .as_ref()
            .is_some_and(|(e, _)| e.accepts_files(pending))
            || generated_table.is_some();
        if !uses_file {
            return Ok(StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response());
        }
    }
    let required = custom
        .is_some_and(|route| matches!(&route.program, WriteProgram::Sql(sql) if sql.uses_upload()))
        || endpoint
            .as_ref()
            .is_some_and(|(route, _)| route.requires_file());
    if required && upload.is_none() {
        return Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            "Choose a file before submitting.",
        )
            .into_response());
    }
    let owner = table_access(app, user).owner;
    if upload.is_some() && app.uploads.is_some_and(|p| !p.public) && owner.is_none() {
        return Ok(StatusCode::UNAUTHORIZED.into_response());
    }
    if let Some(pg) = &app.pg {
        if custom.is_none() && endpoint.is_none() {
            let mut client = pg.connect()?;
            let mut tx = client.transaction()?;
            if let (Some(pending), Some(policy), Some(table)) =
                (upload.as_ref(), app.uploads, generated_table)
            {
                if !app.catalog.accepts_uploads_pg(&mut tx, table, pending)? {
                    return Ok(StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response());
                }
                let file = uploads::PgUpload {
                    policy,
                    upload: pending,
                    owner,
                }
                .store(&mut tx)?;
                pending.inject(&file, &mut body);
            }
            let out = match app.catalog.handle_postgres(
                &mut tx,
                method,
                path,
                &query,
                &body,
                table_access(app, user),
            ) {
                Ok(Some(out)) => out,
                Ok(None) => return Ok(StatusCode::NOT_FOUND.into_response()),
                Err(err)
                    if err
                        .downcast_ref::<postgres::Error>()
                        .and_then(|e| e.code())
                        .is_some_and(|c| c.code().starts_with("23")) =>
                {
                    return Ok((
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(json!({"error":"write did not meet the database constraints"})),
                    )
                        .into_response());
                }
                Err(err) => return Err(err),
            };
            if let Some(change) = &out.change {
                for job in &app.jobs {
                    let applies = matches!(&job.trigger,Trigger::Post(route) if route==path && method=="POST")
                        || matches!(&job.trigger,Trigger::Table(op,table) if table==&change.table && (op=="*"||op==change.event));
                    if applies {
                        run_job_pg(
                            &mut tx,
                            job,
                            JobInput {
                                event: change.event,
                                table: Some(&change.table),
                                path: Some(path),
                                row: Some(&change.row),
                            },
                        )?;
                    }
                }
            }
            if upload.is_some() && out.change.is_none() {
                tx.rollback()?;
            } else {
                tx.commit()?;
            }
            drop(client);
            return render_catalog_response(
                app,
                path,
                body,
                user,
                wants_json,
                referer.as_deref(),
                out,
            );
        }
        let params = endpoint
            .as_ref()
            .map(|(_, params)| params.clone())
            .unwrap_or_default();
        let dest = clean_redirect(body.get("_redirect").and_then(Value::as_str))
            .or(referer.as_deref())
            .or(custom.map(|route| route.source.as_str()))
            .unwrap_or("/")
            .to_owned();
        let message = body
            .get("_flash")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let mut input = Input {
            path: path.into(),
            method: method.into(),
            params,
            query,
            headers,
            body,
            session_id: owner,
            ..Default::default()
        };
        let mut client = pg.connect()?;
        let mut tx = client.transaction()?;
        if let (Some(pending), Some(policy)) = (upload.as_ref(), app.uploads) {
            input.file = uploads::PgUpload {
                policy,
                upload: pending,
                owner,
            }
            .store(&mut tx)?;
            pending.inject(&input.file, &mut input.body);
        }
        let changed_result: Result<usize> = if let Some(route) = custom {
            match &route.program {
                WriteProgram::Sql(sql) => {
                    crate::postgres_db::execute_values(&mut tx, &sql.pg_text, &sql.values(&input)?)
                        .map(|n| n as usize)
                }
                WriteProgram::DbNative(run) => {
                    run(&mut native::WriteContext::postgres(&mut tx), &input)
                }
                _ => Err("SQLite native action cannot run with PostgreSQL".into()),
            }
        } else if let Some((endpoint, _)) = endpoint {
            match &endpoint.program {
                compat::EndpointProgram::Sql(sql) => {
                    crate::postgres_db::execute_values(&mut tx, &sql.pg_text, &sql.values(&input)?)
                        .map(|n| n as usize)
                }
                compat::EndpointProgram::DbWrite(run) => {
                    run(&mut native::WriteContext::postgres(&mut tx), &input)
                }
                _ => Err("unsupported PostgreSQL API write callback".into()),
            }
        } else {
            return Ok(StatusCode::NOT_FOUND.into_response());
        };
        let changed = match changed_result {
            Ok(n) => n,
            Err(err)
                if err
                    .downcast_ref::<postgres::Error>()
                    .and_then(|e| e.code())
                    .is_some_and(|e| e.code().starts_with("23")) =>
            {
                return Ok(StatusCode::UNPROCESSABLE_ENTITY.into_response());
            }
            Err(err) => return Err(err),
        };
        if changed > 0 {
            for job in &app.jobs {
                if matches!(&job.trigger,Trigger::Post(route) if route==path && method=="POST") {
                    run_job_pg(
                        &mut tx,
                        job,
                        JobInput {
                            event: "post",
                            table: None,
                            path: Some(path),
                            row: None,
                        },
                    )?;
                }
            }
        }
        if changed == 0 && upload.is_some() {
            tx.rollback()?;
        } else {
            tx.commit()?;
        }
        if changed == 0 && upload.is_some() {
            return Ok((
                StatusCode::UNPROCESSABLE_ENTITY,
                "The file was not attached to a record.",
            )
                .into_response());
        }
        if changed > 0 {
            emit_change(app, path.to_owned());
        }
        return if wants_json {
            Ok(Json(json!({"changes":changed})).into_response())
        } else {
            redirect_and_flash(app, &dest, message.as_deref())
        };
    }
    let mut db = app.db.lock().map_err(|_| "database lock poisoned")?;
    let tx = db.transaction()?;
    if custom.is_none() && endpoint.is_none() {
        if let (Some(pending), Some(policy), Some(table)) =
            (upload.as_ref(), app.uploads, generated_table)
        {
            if !app.catalog.accepts_uploads(&tx, table, pending)? {
                return Ok(StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response());
            }
            let file = policy.store(&tx, pending, owner)?;
            pending.inject(&file, &mut body);
        }
        let Some(out) =
            app.catalog
                .handle_scoped(&tx, method, path, &query, &body, table_access(app, user))?
        else {
            return Ok(StatusCode::NOT_FOUND.into_response());
        };
        if let Some(change) = &out.change {
            for job in &app.jobs {
                if matches!(&job.trigger, Trigger::Post(route) if route == path && method == "POST")
                    || matches!(&job.trigger, Trigger::Table(op, name) if name == &change.table && (op == "*" || op == change.event))
                {
                    run_job(
                        &tx,
                        job,
                        JobInput {
                            event: change.event,
                            table: Some(&change.table),
                            path: Some(path),
                            row: Some(&change.row),
                        },
                    )?;
                }
            }
        }
        if upload.is_some() && out.change.is_none() {
            tx.rollback()?;
        } else {
            tx.commit()?;
        }
        drop(db);
        return render_catalog_response(app, path, body, user, wants_json, referer.as_deref(), out);
    }

    let redirect = body
        .remove("_redirect")
        .and_then(|v| v.as_str().filter(|p| local_redirect(p)).map(str::to_owned));
    let flash = body
        .remove("_flash")
        .and_then(|v| v.as_str().map(str::to_owned));
    let params = endpoint
        .as_ref()
        .map(|(_, params)| params.clone())
        .unwrap_or_default();
    let file = match (&upload, app.uploads) {
        (Some(upload), Some(policy)) => policy.store(&tx, upload, owner)?,
        _ => Data::new(),
    };
    if let Some(pending) = upload.as_ref() {
        pending.inject(&file, &mut body);
    }
    let input = Input {
        path: path.into(),
        method: method.into(),
        body,
        file,
        query,
        headers,
        params,
        session_id: table_access(app, user).owner,
    };
    let sql = if let Some(route) = custom {
        match &route.program {
            WriteProgram::Native(run) => Ok(run(&tx, &input)?),
            WriteProgram::DbNative(run) => Ok(run(&mut native::WriteContext::sqlite(&tx), &input)?),
            WriteProgram::Sql(sql) => tx.execute(&sql.text, params_from_iter(sql.values(&input)?)),
        }
    } else {
        let (route, _) = endpoint.expect("checked endpoint");
        match &route.program {
            compat::EndpointProgram::Sql(sql) => {
                tx.execute(&sql.text, params_from_iter(sql.values(&input)?))
            }
            compat::EndpointProgram::NativeWrite(run) => Ok(run(&tx, &input)?),
            compat::EndpointProgram::DbWrite(run) => {
                Ok(run(&mut native::WriteContext::sqlite(&tx), &input)?)
            }
            _ => return Ok(StatusCode::METHOD_NOT_ALLOWED.into_response()),
        }
    };
    let changed = match sql {
        Ok(n) => n,
        Err(rusqlite::Error::SqliteFailure(err, _))
            if err.code == rusqlite::ErrorCode::ConstraintViolation =>
        {
            return Ok((
                StatusCode::UNPROCESSABLE_ENTITY,
                "Check the form values and try again.",
            )
                .into_response());
        }
        Err(err) => return Err(err.into()),
    };
    if changed == 0 && upload.is_some() {
        return Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            "The file was not attached to a record.",
        )
            .into_response());
    }
    if changed > 0 {
        for job in &app.jobs {
            if matches!(&job.trigger, Trigger::Post(route) if route == path && method == "POST") {
                run_job(
                    &tx,
                    job,
                    JobInput {
                        event: "post",
                        table: None,
                        path: Some(path),
                        row: None,
                    },
                )?;
            }
        }
    }
    tx.commit()?;
    if changed > 0 {
        emit_change(app, path.to_owned());
    }
    if wants_json {
        return Ok(Json(json!({"changes":changed})).into_response());
    }
    let dest = redirect
        .as_deref()
        .or(referer.as_deref())
        .or(custom.map(|route| route.source.as_str()))
        .unwrap_or("/");
    redirect_and_flash(app, dest, flash.as_deref())
}

#[derive(Clone)]
struct LiveHtml;

fn safe_headers(
    response: &mut Response,
    google_fonts: bool,
    stream_origins: &BTreeSet<String>,
    image_origins: &BTreeSet<String>,
    browser_actions: bool,
) {
    let live = response.extensions().get::<LiveHtml>().is_some();
    let headers = response.headers_mut();
    headers
        .entry(header::REFERRER_POLICY)
        .or_insert(HeaderValue::from_static("strict-origin-when-cross-origin"));
    headers.insert(
        header::X_FRAME_OPTIONS,
        HeaderValue::from_static("SAMEORIGIN"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    let mut csp = format!(
        "default-src 'self'; script-src {}; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'self'",
        if live { "'self'" } else { "'none'" }
    );
    if live && !stream_origins.is_empty() {
        csp.push_str("; connect-src 'self'");
        for origin in stream_origins {
            csp.push(' ');
            csp.push_str(origin);
        }
    }
    if !image_origins.is_empty() || browser_actions {
        csp.push_str("; img-src 'self'");
        if browser_actions {
            csp.push_str(" blob:");
        }
        for origin in image_origins {
            csp.push(' ');
            csp.push_str(origin);
        }
    }
    if google_fonts {
        csp.push_str("; style-src 'self' https://fonts.googleapis.com; font-src 'self' https://fonts.gstatic.com");
    }
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_str(&csp).expect("constant CSP"),
    );
}

fn lan_host(config: &Value) -> Result<Option<Ipv4Addr>> {
    if config["lanHost"].is_null() {
        return Ok(None);
    }
    if !config["externalOrigin"].is_null() {
        return Err("lanHost cannot be combined with externalOrigin".into());
    }
    let host: Ipv4Addr = config["lanHost"]
        .as_str()
        .ok_or("lanHost must be a private IPv4 address")?
        .parse()?;
    if !host.is_private() {
        return Err("lanHost must be a private IPv4 address".into());
    }
    Ok(Some(host))
}

fn correct_host(app: &App, headers: &HeaderMap) -> bool {
    if let Some(origin) = &app.external_origin {
        return headers.get(header::HOST).and_then(|v| v.to_str().ok())
            == origin.strip_prefix("https://");
    }

    headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .is_some_and(|s| {
            s.split(':').next().is_some_and(|host| {
                matches!(host, "localhost" | "127.0.0.1")
                    || app.lan_host.is_some_and(|ip| host == ip.to_string())
            })
        })
}

fn styled_error(app: &App, status: StatusCode) -> Response {
    let code = status.as_u16();
    let label = status.canonical_reason().unwrap_or("Request failed");
    if let Some(template) = app.error_templates.get(&code) {
        let data = Data::from_iter([
            ("status".into(), json!(code)),
            ("message".into(), json!(label)),
        ]);
        if let Ok((html, _)) = template.render(&data) {
            return (status, Html(html)).into_response();
        }
    }

    if let Some(page) = app.pages.get(&format!("/{code}"))
        && page.guard.is_none()
        && page.bindings.is_empty()
    {
        let data = Data::from_iter([
            ("status".into(), json!(code)),
            ("message".into(), json!(label)),
        ]);
        if let Ok((html, _)) = page.template.render(&data) {
            return (status, Html(html)).into_response();
        }
    }
    (status,Html(format!(r#"<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><meta name="robots" content="noindex"><title>{code} {label}</title></head><body><main><h1>{code}</h1><p>{label}</p><a href="/">Return home</a></main></body></html>"#))).into_response()
}

fn cors_origin(app: &App, path: &str, headers: &HeaderMap) -> Option<String> {
    if !path.starts_with("/api/") || headers.contains_key(header::COOKIE) {
        return None;
    }
    let origin = headers.get(header::ORIGIN)?.to_str().ok()?;
    if site_origin(&json!(origin)).is_err() {
        return None;
    }
    let allowed = app.cors.as_ref()?;
    if allowed.contains("*") {
        Some("*".into())
    } else {
        allowed.contains(origin).then(|| origin.to_owned())
    }
}
mod compression;

async fn security(
    State(app): State<Shared>,
    request: Request,
    next: axum::middleware::Next,
) -> Response {
    if !correct_host(&app, request.headers()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    // Only explicitly enabled public, anonymous GET responses are eligible.
    // Never mix session secrets or private application HTML with compression.
    let compress = app.compress_html
        && app.auth.is_none()
        && !app.private
        && app.middleware.is_none()
        && request.method() == axum::http::Method::GET
        && !request.headers().contains_key(header::COOKIE)
        && !request.headers().contains_key(header::AUTHORIZATION)
        && !request.headers().contains_key(header::RANGE);
    let gzip = compress && compression::accepts_gzip(request.headers());
    let cross = cors_origin(&app, request.uri().path(), request.headers());
    let preflight = request.method() == axum::http::Method::OPTIONS;
    let html_request = request.method() == axum::http::Method::GET
        && !request.uri().path().starts_with("/api/")
        && !request.uri().path().starts_with("/__spark/")
        && !request.uri().path().starts_with("/uploads/")
        && !request
            .uri()
            .path()
            .rsplit('/')
            .next()
            .unwrap_or("")
            .contains('.');
    let over_limit = if let Some(limiter) = &app.limiter {
        let user = session(&app, request.headers()).await;
        match limiter.check(
            request.method().as_str(),
            request.uri().path(),
            user.as_ref(),
        ) {
            Ok(result) => result,
            Err(_) => Some(60),
        }
    } else {
        None
    };
    let mut response = if let Some(retry) = over_limit {
        let mut reply = (StatusCode::TOO_MANY_REQUESTS, "Too many requests").into_response();
        if let Ok(value) = HeaderValue::from_str(&retry.to_string()) {
            reply.headers_mut().insert(header::RETRY_AFTER, value);
        }
        reply
    } else if preflight && cross.is_some() {
        StatusCode::NO_CONTENT.into_response()
    } else {
        next.run(request).await
    };
    if let Some(origin) = cross
        && let Ok(value) = HeaderValue::from_str(&origin)
    {
        response
            .headers_mut()
            .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, value);
        response
            .headers_mut()
            .append(header::VARY, HeaderValue::from_static("Origin"));
        if preflight {
            response.headers_mut().insert(
                header::ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("GET, POST, PUT, PATCH, DELETE, OPTIONS"),
            );
            response.headers_mut().insert(
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static("Content-Type, Accept"),
            );
        }
    }
    if html_request
        && matches!(response.status().as_u16(), 404 | 410 | 500)
        && !response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| s.starts_with("text/html"))
    {
        response = styled_error(&app, response.status());
    }
    safe_headers(
        &mut response,
        app.media.google_fonts,
        &app.browser_streams.origins,
        &app.image_origins,
        app.browser_actions,
    );
    if app.external_origin.is_some() {
        response.headers_mut().insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000"),
        );
    }
    for (key, value) in &app.response_headers {
        // A second CSP is intersected by browsers; it never relaxes the
        // engine's mandatory CSP. Other configured headers are additive.
        response.headers_mut().append(key.clone(), value.clone());
    }
    if compress {
        response = compression::html(response, gzip).await;
    }
    response
}

async fn native_middleware(
    State(app): State<Shared>,
    request: Request,
    next: axum::middleware::Next,
) -> Response {
    if let Some(run) = app.middleware {
        let method = request.method().to_string();
        let path = request.uri().path().to_owned();
        let user = session(&app, request.headers()).await;
        let session_id = user.as_ref().and_then(|user| user.profile["id"].as_i64());
        let query: Fields =
            form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes())
                .into_owned()
                .collect();
        let headers = request_bindings(&app, request.headers());
        match tokio::task::spawn_blocking(move || {
            run(&MiddlewareInput {
                method: &method,
                path: &path,
                session_id,
                query: &query,
                headers: &headers,
                profile: user.as_ref().map(|u| &u.profile),
            })
        })
        .await
        {
            Ok(Ok(MiddlewareAction::Continue)) => {}
            Ok(Ok(MiddlewareAction::Headers(values))) => {
                let mut response = next.run(request).await;
                for (name, value) in values {
                    if let (Ok(name), Ok(value)) = (
                        header::HeaderName::from_bytes(name.as_bytes()),
                        HeaderValue::from_str(&value),
                    ) {
                        if !matches!(
                            name.as_str(),
                            "set-cookie"
                                | "content-length"
                                | "transfer-encoding"
                                | "connection"
                                | "content-security-policy"
                        ) {
                            response.headers_mut().insert(name, value);
                        }
                    }
                }
                return response;
            }
            Ok(Ok(MiddlewareAction::Respond {
                status,
                body,
                content_type,
            })) if (200..600).contains(&status) => {
                let mut response = (
                    StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                    body,
                )
                    .into_response();
                if let Some(ct) = content_type.and_then(|v| HeaderValue::from_str(&v).ok()) {
                    response.headers_mut().insert(header::CONTENT_TYPE, ct);
                }
                return response;
            }
            Ok(Ok(MiddlewareAction::Redirect { to })) if local_redirect(&to) => {
                return Redirect::to(&to).into_response();
            }
            Ok(Ok(MiddlewareAction::Reject { status, body })) if (400..600).contains(&status) => {
                return (
                    StatusCode::from_u16(status).unwrap_or(StatusCode::FORBIDDEN),
                    body,
                )
                    .into_response();
            }
            _ => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    }
    next.run(request).await
}

async fn http(State(app): State<Shared>, request: Request) -> Response {
    let (parts, raw) = request.into_parts();
    let path = parts.uri.path().to_owned();
    let user = session(&app, &parts.headers).await;
    let headers = request_bindings(&app, &parts.headers);
    let result = match parts.method.as_str() {
        "GET" => {
            let raw_query = parts.uri.query().unwrap_or_default().to_owned();
            let query = form_urlencoded::parse(raw_query.as_bytes())
                .into_owned()
                .collect();
            let revision = parts
                .headers
                .get("x-spark-live")
                .and_then(|value| value.to_str().ok())
                .filter(|value| value.len() <= 96)
                .map(str::to_owned);
            let cookie = parts
                .headers
                .get(header::COOKIE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            if path.starts_with("/__spark/data/") && !app.data_endpoints {
                return StatusCode::NOT_FOUND.into_response();
            }
            let mirror = path
                .strip_prefix("/__spark/data/")
                .and_then(|suffix| suffix.strip_suffix(".json"));
            let mirror_path = mirror.map(|key| {
                let key = key.strip_suffix("/index").unwrap_or(key);
                if key == "index" {
                    return "/".to_owned();
                }
                format!("/{key}")
            });
            let hybrid_json = app.api_health
                && !app.api_mode
                && !path.starts_with("/api/")
                && !path.starts_with("/__spark/")
                && parts
                    .headers
                    .get(header::ACCEPT)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| v.contains("application/json"));
            let data_only = mirror_path.is_some() || hybrid_json;
            if mirror_path.as_deref().is_some_and(|p| {
                p.starts_with("/api/") || p.starts_with("/__spark/") || p.starts_with("/uploads/")
            }) {
                return StatusCode::NOT_FOUND.into_response();
            }
            let current_path = mirror_path.unwrap_or(path);
            tokio::task::spawn_blocking(move || {
                read_page(
                    &app,
                    ViewRequest {
                        path: &current_path,
                        query,
                        raw_query: &raw_query,
                        headers,
                        user: user.as_ref(),
                        baseline: revision.as_deref(),
                        cookie: cookie.as_deref(),
                        form: None,
                        data_only,
                    },
                )
            })
            .await
        }
        "POST" | "PUT" | "PATCH" | "DELETE" => {
            let origin = parts
                .headers
                .get(header::ORIGIN)
                .and_then(|h| h.to_str().ok());
            let host = parts
                .headers
                .get(header::HOST)
                .and_then(|h| h.to_str().ok())
                .unwrap_or_default();
            let content = parts
                .headers
                .get(header::CONTENT_TYPE)
                .and_then(|h| h.to_str().ok())
                .and_then(|s| s.split(';').next())
                .unwrap_or("");
            let multipart = content == "multipart/form-data";
            let is_form = multipart || content == "application/x-www-form-urlencoded";
            let wants_json = content == "application/json"
                || parts
                    .headers
                    .get(header::ACCEPT)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| v.contains("application/json"));
            let origin_required = is_form
                || parts.headers.contains_key(header::COOKIE)
                || parts.headers.contains_key("sec-fetch-site");
            let cross_allowed = content == "application/json"
                && cors_origin(&app, &path, &parts.headers).is_some()
                && !parts.headers.contains_key(header::COOKIE);
            let local_origin = format!("http://{host}");
            let expected_origin = app.external_origin.as_deref().unwrap_or(&local_origin);
            if (origin_required || origin.is_some())
                && origin != Some(expected_origin)
                && !cross_allowed
            {
                return StatusCode::FORBIDDEN.into_response();
            }
            let referer = parts
                .headers
                .get(header::REFERER)
                .and_then(|h| h.to_str().ok())
                .and_then(|r| r.parse::<axum::http::Uri>().ok())
                .filter(|uri| {
                    uri.scheme_str()
                        == Some(if app.external_origin.is_some() {
                            "https"
                        } else {
                            "http"
                        })
                        && uri.authority().is_some_and(|a| a.as_str() == host)
                })
                .and_then(|uri| uri.path_and_query().map(|p| p.as_str().to_owned()))
                .filter(|p| local_redirect(p));
            let upload_method = parts.method.to_string();
            let query_string = parts.uri.query().unwrap_or_default().to_owned();
            let body_result = if multipart {
                let Some(policy) = app.uploads else {
                    return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
                };
                if !policy.public && user.is_none() {
                    return StatusCode::UNAUTHORIZED.into_response();
                }
                match tokio::time::timeout(
                    Duration::from_secs(20),
                    policy.decode(Request::from_parts(parts, raw)),
                )
                .await
                {
                    Ok(Ok(data)) => data,
                    Ok(Err(status)) => return status.into_response(),
                    Err(_) => return StatusCode::REQUEST_TIMEOUT.into_response(),
                }
            } else {
                let raw = match to_bytes(raw, 16 * 1024).await {
                    Ok(raw) => raw,
                    Err(_) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
                };
                let body = match content {
                    "application/x-www-form-urlencoded" => form_urlencoded::parse(&raw)
                        .into_owned()
                        .map(|(k, v)| (k, Value::String(v)))
                        .collect(),
                    "application/json" if raw.is_empty() => Data::new(),
                    "application/json" => match serde_json::from_slice(&raw) {
                        Ok(value) => value,
                        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
                    },
                    "" if raw.is_empty() => Data::new(),
                    _ => return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response(),
                };
                (body, None)
            };
            let (mut body, upload) = body_result;
            if body
                .values()
                .any(|value| value.is_object() || value.is_array())
            {
                return StatusCode::BAD_REQUEST.into_response();
            }
            let method = if is_form && upload_method == "POST" {
                match body.remove("_method").as_ref().and_then(Value::as_str) {
                    Some("PATCH") => "PATCH",
                    Some("PUT") => "PUT",
                    Some("DELETE") => "DELETE",
                    _ => "POST",
                }
                .to_owned()
            } else {
                upload_method
            };
            let query = form_urlencoded::parse(query_string.as_bytes())
                .into_owned()
                .collect();
            tokio::task::spawn_blocking(move || {
                write(
                    &app,
                    WriteRequest {
                        method: &method,
                        path: &path,
                        query,
                        headers,
                        body,
                        user: user.as_ref(),
                        json: wants_json,
                        referer,
                        upload,
                    },
                )
            })
            .await
        }
        _ => return StatusCode::METHOD_NOT_ALLOWED.into_response(),
    };
    match result {
        Ok(Ok(response)) => response,
        Ok(Err(err)) => {
            eprintln!("Spark HTML mode: {err}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
        Err(err) => {
            eprintln!("Spark HTML worker: {err}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace(char::from(39), "&apos;")
}
fn sitemap_dynamic(app: &App, route: &str, page: &Page) -> Result<Vec<String>> {
    if app.auth.is_some() {
        return Ok(Vec::new());
    }
    let params = route
        .split('/')
        .filter_map(|piece| piece.strip_prefix('[').and_then(|s| s.strip_suffix(']')))
        .collect::<Vec<_>>();
    if params.len() != 1 {
        return Ok(Vec::new());
    }
    let param = params[0];
    let Some((table, col)) = page.bindings.values().find_map(|b| match b {
        Binding::Query(sql) => sql.sitemap_source(param),
        _ => None,
    }) else {
        return Ok(Vec::new());
    };
    let db = app.db.lock().map_err(|_| "database lock poisoned")?;
    let cols: Vec<String> = if let Some(pg) = &app.pg {
        let mut c = pg.connect()?;
        c.query("SELECT column_name FROM information_schema.columns WHERE table_schema=current_schema() AND table_name=$1",&[&table])?.iter().map(|r|r.get(0)).collect()
    } else {
        let mut stmt = db.prepare("SELECT name FROM pragma_table_info(?1)")?;
        stmt.query_map([&table], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?
    };
    if cols.iter().any(|c| {
        matches!(
            c.to_ascii_lowercase().as_str(),
            "user_id"
                | "password"
                | "password_hash"
                | "secret"
                | "token"
                | "access_token"
                | "api_key"
        )
    }) {
        return Ok(Vec::new());
    }
    let stmt = Sql::new(&format!(
        r#"SELECT DISTINCT "{col}" AS path_value FROM "{table}" WHERE "{col}" IS NOT NULL LIMIT 1000"#
    ));
    let input = Input::default();
    let rows = if let Some(pg) = &app.pg {
        pg.read(&stmt, &input)?
    } else {
        query_rows(&db, &stmt, &input)?
    };
    Ok(rows
        .iter()
        .filter_map(|r| match &r["path_value"] {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .filter(|s| {
            !s.is_empty()
                && s.len() < 256
                && !s.contains('/')
                && !s.contains(char::from(92))
                && !s.chars().any(char::is_control)
        })
        .map(|s| {
            let encoded =
                percent_encoding::utf8_percent_encode(&s, percent_encoding::NON_ALPHANUMERIC)
                    .to_string();
            route.replace(&format!("[{param}]"), &encoded)
        })
        .collect())
}
fn seo(app: &App, path: &str, headers: &HeaderMap) -> Response {
    if let Some((mime, bytes)) = app.assets.get(path) {
        return ([(header::CONTENT_TYPE, *mime)], bytes.clone()).into_response();
    }
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("127.0.0.1");
    let fallback = format!("http://{host}");
    let origin = app.site_origin.as_deref().unwrap_or(&fallback);
    if path == "/robots.txt" {
        let body = if app.private {
            "User-agent: *\nDisallow: /\n".to_owned()
        } else {
            format!(
                "User-agent: *\nDisallow: /api/\nDisallow: /__spark/\nSitemap: {origin}/sitemap.xml\n"
            )
        };
        return ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], body).into_response();
    }
    let mut body = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">"#,
    );
    if !app.private {
        for (route, page) in &app.pages {
            if !page.noindex
                && page.guard.is_none()
                && !page.api.unwrap_or(app.api_mode)
                && !route
                    .strip_prefix('/')
                    .and_then(|v| v.parse::<u16>().ok())
                    .is_some_and(|n| (400..600).contains(&n))
            {
                let routes = if route.contains(['[', ']']) {
                    sitemap_dynamic(app, route, page).unwrap_or_default()
                } else {
                    vec![route.clone()]
                };
                for route in routes {
                    body.push_str(&format!(
                        "<url><loc>{}</loc></url>",
                        xml(&format!("{origin}{route}"))
                    ));
                }
            }
        }
    }
    body.push_str("</urlset>");
    (
        [(header::CONTENT_TYPE, "application/xml; charset=utf-8")],
        body,
    )
        .into_response()
}
async fn robots(State(app): State<Shared>, headers: HeaderMap) -> Response {
    seo(&app, "/robots.txt", &headers)
}
async fn sitemap(State(app): State<Shared>, headers: HeaderMap) -> Response {
    tokio::task::spawn_blocking(move || seo(&app, "/sitemap.xml", &headers))
        .await
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn openapi(State(app): State<Shared>, headers: HeaderMap) -> Response {
    if !app.openapi {
        return StatusCode::NOT_FOUND.into_response();
    }
    if app.private && session(&app, &headers).await.is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    Json(describe_api(&app)).into_response()
}

async fn api_client(State(app): State<Shared>, headers: HeaderMap) -> Response {
    if !app.openapi {
        return StatusCode::NOT_FOUND.into_response();
    }
    if app.private && session(&app, &headers).await.is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    (
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        api_doc::client(&describe_api(&app)),
    )
        .into_response()
}
async fn dev_script(State(app): State<Shared>) -> Response {
    if app.dev_epoch.is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../runtime/dev.js"),
    )
        .into_response()
}
async fn dev_live(State(app): State<Shared>) -> Response {
    let Some(epoch) = app.dev_epoch.clone() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let events = tokio_stream::once(Ok::<_, Infallible>(
        Event::default().event("ready").data(epoch),
    ))
    .chain(tokio_stream::pending::<
        std::result::Result<Event, Infallible>,
    >());
    Sse::new(events)
        .keep_alive(KeepAlive::default())
        .into_response()
}
async fn dev_plan(State(app): State<Shared>, headers: HeaderMap) -> Response {
    if app.dev_epoch.is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    if app.auth.is_some() && !session(&app, &headers).await.is_some_and(|u| u.is_admin()) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let pages: BTreeMap<_, _> = app
        .pages
        .iter()
        .map(|(path, page)| {
            let bindings: BTreeMap<_, _> = page
                .bindings
                .iter()
                .map(|(name, b)| {
                    (
                        name,
                        match b {
                            Binding::Query(_) => "sql",
                            Binding::Table(_) => "table",
                            Binding::Content(_) => "markdown",
                            Binding::Native(_) | Binding::DbNative(_) => "native",
                            Binding::Http(_) => "http",
                        },
                    )
                })
                .collect();
            (
                path,
                json!({"bindings":bindings,"live":page.live,"guarded":page.guard.is_some()}),
            )
        })
        .collect();
    Json(json!({"pages":pages,"tables":app.table_pages.keys().collect::<Vec<_>>(),"endpoints":app.endpoints.keys().map(|(m,p)|format!("{m} {p}")).chain(app.writes.keys().map(|p|format!("POST {p}"))).collect::<Vec<_>>()})).into_response()
}
async fn suggestion_script() -> Response {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../runtime/suggestions.js"),
    )
        .into_response()
}
async fn notification_script(State(app): State<Shared>) -> Response {
    if !app.browser_notifications {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../runtime/notifications.js"),
    )
        .into_response()
}
async fn notification_worker(State(app): State<Shared>) -> Response {
    if !app.browser_notifications {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        [
            ("content-type", "text/javascript; charset=utf-8"),
            ("service-worker-allowed", "/"),
        ],
        include_str!("../runtime/notification-worker.js"),
    )
        .into_response()
}
async fn notification_push(State(app): State<Shared>, request: Request) -> Response {
    if app.push.is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let h = request.headers();
    let host = h
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let expected = app.external_origin.clone().or_else(|| {
        matches!(host.split(':').next(), Some("localhost" | "127.0.0.1"))
            .then(|| format!("http://{host}"))
    });
    let origin = h.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    if expected.as_deref() != origin
        || expected.is_none()
        || h.get("x-spark-push").and_then(|v| v.to_str().ok()) != Some("1")
        || !h
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.starts_with("application/json"))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(body) = to_bytes(request.into_body(), 100_000).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let Ok(data) = serde_json::from_slice::<Value>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match tokio::task::spawn_blocking(move || app.push.as_ref().unwrap().api(&data)).await {
        Ok(Ok(Some(value))) => Json(value).into_response(),
        Ok(Ok(None)) => StatusCode::BAD_REQUEST.into_response(),
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}
async fn source_image(
    State(app): State<Shared>,
    axum::extract::Path((source, key)): axum::extract::Path<(String, String)>,
) -> Response {
    match &app.image_sources {
        Some(sources) => sources.serve(source, key).await,
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn action_script(State(app): State<Shared>) -> Response {
    if !app.browser_actions {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../runtime/actions.js"),
    )
        .into_response()
}
async fn gif_export_script(State(app): State<Shared>) -> Response {
    if !app.browser_actions {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../runtime/gif-export.js"),
    )
        .into_response()
}
async fn gif_encoder_script(State(app): State<Shared>) -> Response {
    if !app.browser_actions {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../runtime/vendor/gifenc.mjs"),
    )
        .into_response()
}
async fn verify_chain_script(State(app): State<Shared>) -> Response {
    if !app.browser_actions {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../runtime/verify-chain.js"),
    )
        .into_response()
}
async fn ed25519_script(State(app): State<Shared>) -> Response {
    if !app.browser_actions {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../runtime/vendor/ed25519.mjs"),
    )
        .into_response()
}
async fn qr_script(State(app): State<Shared>) -> Response {
    if !app.browser_actions {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../runtime/qrcode.mjs"),
    )
        .into_response()
}
async fn orderflow_script(State(app): State<Shared>) -> Response {
    if !app.browser_order_flow {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../runtime/orderflow.js"),
    )
        .into_response()
}
// Serve a fixed, cached public catalog for Bitfinex, which lacks browser CORS.
async fn orderflow_bitfinex(State(app): State<Shared>) -> Response {
    if !app.browser_order_flow {
        return StatusCode::NOT_FOUND.into_response();
    }
    static DIRECTORY: LazyLock<Mutex<Option<(std::time::Instant, Option<Value>)>>> =
        LazyLock::new(|| Mutex::new(None));
    let result = tokio::task::spawn_blocking(|| -> Result<Option<Value>> {
        let mut cache = DIRECTORY.lock().map_err(|_| "directory lock")?;
        if let Some((at, value)) = &*cache {
            let ttl = if value.is_some() { 3600 } else { 60 };
            if at.elapsed() < Duration::from_secs(ttl) {
                return Ok(value.clone());
            }
        }
        let load = || -> Result<Value> {
            let policy = http_source::Policy::from_config(
                &json!(["https://api-pub.bitfinex.com"]),
            )?;
            let source = policy.source(concat!(
                "https://api-pub.bitfinex.com/v2/conf/",
                "pub%3Amap%3Acurrency%3Alabel,pub%3Alist%3Apair%3Aexchange"
            ))?;
            let value = source.get(&sql::Input::default())?;
            if value.as_array().is_none_or(|items| items.len() != 2) {
                return Err("invalid Bitfinex directory".into());
            }
            Ok(value)
        };
        let value = load().ok();
        *cache = Some((std::time::Instant::now(), value.clone()));
        Ok(value)
    }).await;
    match result {
        Ok(Ok(Some(value))) => Json(value).into_response(),
        _ => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}
async fn stream_script(State(app): State<Shared>) -> Response {
    if !app.browser_streams.enabled() {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../runtime/streams.js"),
    )
        .into_response()
}
async fn stream_config(State(app): State<Shared>) -> Response {
    if !app.browser_streams.enabled() {
        return StatusCode::NOT_FOUND.into_response();
    }
    Json(json!(app.browser_streams.config)).into_response()
}
async fn state_script(State(app): State<Shared>) -> Response {
    if !app
        .pages
        .values()
        .any(|p| p.client_state || p.navigation.is_some())
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../runtime/state.js"),
    )
        .into_response()
}
async fn countdown_script() -> Response {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../runtime/countdown.js"),
    )
        .into_response()
}

async fn panel_script(State(app): State<Shared>) -> Response {
    if !app.pages.values().any(|p| p.live || p.navigation.is_some()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../runtime/panels.js"),
    )
        .into_response()
}

async fn navigation_script(State(app): State<Shared>) -> Response {
    if !app.pages.values().any(|p| p.navigation.is_some()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../runtime/navigation.js"),
    )
        .into_response()
}

async fn live(State(app): State<Shared>, headers: HeaderMap) -> Response {
    if app.auth.is_some() && session(&app, &headers).await.is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let changes = BroadcastStream::new(app.events.subscribe()).map(|result| {
        Ok::<_, Infallible>(
            Event::default()
                .event("change")
                .data(result.unwrap_or_else(|_| "resync".into())),
        )
    });
    // A named pulse lets browsers detect half-open SSE connections after sleep.
    // It is transport health only: no live snapshot is requested for a pulse.
    let mut timer = tokio::time::interval(Duration::from_secs(15));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let pulses = tokio_stream::wrappers::IntervalStream::new(timer)
        .skip(1)
        .map(|_| Ok::<_, Infallible>(Event::default().event("pulse").data("connected")));
    Sse::new(
        tokio_stream::once(Ok(Event::default().event("ready").data("connected")))
            .chain(changes.merge(pulses)),
    )
    .keep_alive(KeepAlive::default())
    .into_response()
}

fn schedule(app: &Shared) {
    if app.mailer.is_some() {
        let app = Arc::clone(app);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(2));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let app = Arc::clone(&app);
                if !matches!(
                    tokio::task::spawn_blocking(move || {
                        let mailer = app.mailer.as_ref().unwrap();
                        if let Some(pg) = &app.pg {
                            mailer.process_postgres(pg)
                        } else {
                            mailer.process_one(&app.db)
                        }
                    })
                    .await,
                    Ok(Ok(()))
                ) {
                    eprintln!("SMTP outbox worker could not run");
                }
            }
        });
    }
    if app.push.is_some() {
        let app = Arc::clone(app);
        tokio::spawn(async move {
            let mut clock = tokio::time::interval(Duration::from_secs(5));
            clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                clock.tick().await;
                let app = Arc::clone(&app);
                let result = tokio::task::spawn_blocking(move || -> Result<()> {
                    let push = app.push.as_ref().unwrap();
                    if !push.has_work()? {
                        return Ok(());
                    }
                    let events = {
                        let db = app.db.lock().map_err(|_| "database lock poisoned")?;
                        query_rows(&db, &push.events, &Input::default())?
                    };
                    push.dispatch(&events)
                })
                .await;
                if !matches!(result, Ok(Ok(()))) {
                    eprintln!("notification delivery worker failed");
                }
            }
        });
    }
    for (i, job) in app.jobs.iter().enumerate() {
        let Trigger::Every(period) = job.trigger else {
            continue;
        };
        let app = Arc::clone(app);
        tokio::spawn(async move {
            let mut clock = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
            clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut failures = 0u32;
            loop {
                clock.tick().await;
                let job_name = app.jobs[i].name.clone();
                let http_job = app.jobs[i].fetch.is_some();
                let app = Arc::clone(&app);
                let result = tokio::task::spawn_blocking(move || -> Result<()> {
                    if let Some(pg) = &app.pg {
                        let mut c = pg.connect()?;
                        let mut tx = c.transaction()?;
                        run_job_pg(
                            &mut tx,
                            &app.jobs[i],
                            JobInput {
                                event: "schedule",
                                table: None,
                                path: None,
                                row: None,
                            },
                        )?;
                        tx.commit()?;
                        emit_change(&app, format!("job:{}", app.jobs[i].name));
                        return Ok(());
                    }
                    // Fetch outside the database lock. A failed request leaves the
                    // last committed snapshot intact; no partial HTTP writes.
                    let job = &app.jobs[i];
                    let fetched = if let Some(source) = &job.fetch {
                        let request = if let Some(query) = &job.request {
                            let db = app.db.lock().map_err(|_| "database lock poisoned")?;
                            let rows = query_rows(&db, query, &Input::default())?;
                            if rows.is_empty() {
                                return Ok(());
                            }
                            if rows.len() != 1 {
                                return Err("job request must return zero or one row".into());
                            }
                            rows.into_iter().next().unwrap()
                        } else {
                            serde_json::json!({})
                        };
                        let mut input = Input::default();
                        for (key, value) in
                            request.as_object().ok_or("job request must be an object")?
                        {
                            if !identifier(key) {
                                return Err("invalid job request field".into());
                            }
                            let text = match value {
                                Value::String(v) => v.clone(),
                                Value::Number(v) => v.to_string(),
                                _ => {
                                    return Err(
                                        "job request fields must be strings or numbers".into()
                                    );
                                }
                            };
                            input.params.insert(key.clone(), text);
                        }
                        match source.get_job(&input) {
                            Ok(body) => Some((body.to_string(), request.to_string())),
                            Err(error) => {
                                if let Some(missing) = error.downcast_ref::<http_source::Missing>()
                                    && !job.on_missing.is_empty()
                                {
                                    let mut db =
                                        app.db.lock().map_err(|_| "database lock poisoned")?;
                                    let tx = db.transaction()?;
                                    tx.execute(
                                        "INSERT INTO temp.spark_job_response VALUES (?1, ?2)",
                                        rusqlite::params![
                                            json!({"status":missing.0}).to_string(),
                                            request.to_string()
                                        ],
                                    )?;
                                    for sql in &job.on_missing {
                                        tx.prepare_cached(&sql.text)?.execute([])?;
                                    }
                                    tx.execute("DELETE FROM temp.spark_job_response", [])?;
                                    tx.commit()?;
                                    // This is request-specific bookkeeping, not a successful observation.
                                    return Ok(());
                                }
                                return Err(error);
                            }
                        }
                    } else {
                        None
                    };
                    let mut db = app.db.lock().map_err(|_| "database lock poisoned")?;
                    let tx = db.transaction()?;
                    if let Some((body, request)) = &fetched {
                        tx.execute(
                            "INSERT INTO temp.spark_job_response VALUES (?1,?2)",
                            rusqlite::params![body, request],
                        )?;
                    }
                    let before = tx.total_changes();
                    let job = &app.jobs[i];
                    let marker = || -> Result<Option<rusqlite::types::Value>> {
                        job.notify
                            .as_ref()
                            .map(|sql| {
                                let mut stmt = tx.prepare_cached(sql)?;
                                let mut rows = stmt.query([])?;
                                let value = rows
                                    .next()?
                                    .ok_or("notify query must return one row")?
                                    .get(0)?;
                                if rows.next()?.is_some() {
                                    return Err("notify query must return one row".into());
                                }
                                Ok(value)
                            })
                            .transpose()
                    };
                    let published = marker()?;
                    run_job(
                        &tx,
                        job,
                        JobInput {
                            event: "schedule",
                            table: None,
                            path: None,
                            row: None,
                        },
                    )?;
                    let changed = if job.notify.is_some() {
                        marker()? != published
                    } else {
                        tx.total_changes() != before
                    };
                    if fetched.is_some() {
                        tx.execute("DELETE FROM temp.spark_job_response", [])?;
                    }
                    tx.commit()?;
                    if changed {
                        emit_change(&app, format!("job:{}", job.name));
                    }
                    Ok(())
                })
                .await;
                if !matches!(result, Ok(Ok(()))) {
                    eprintln!("scheduled job {} failed: {result:?}", job_name);
                    if http_job {
                        failures = failures.saturating_add(1);
                        let backoff =
                            Duration::from_secs((15u64 * (1u64 << failures.min(5))).min(300));
                        tokio::time::sleep(backoff.max(period)).await;
                    }
                } else {
                    failures = 0;
                }
            }
        });
    }
}

fn resolve_db(config: &Value) -> Result<Option<String>> {
    let url = match config {
        Value::Null => return Ok(None),
        Value::String(url) => url,
        _ => return Err("spark.json db must be a URL or ENV.NAME".into()),
    };
    if let Some(name) = url.strip_prefix("ENV.") {
        if !identifier(name) {
            return Err("invalid database environment name".into());
        }
        return Ok(Some(
            env::var(name).map_err(|_| format!("{name} is unavailable"))?,
        ));
    }
    Ok(Some(url.clone()))
}

fn load_config(root: &Path) -> Result<Value> {
    let config_path = root.join("spark.json");
    let config: Value = if config_path.exists() {
        serde_json::from_str(&text_file(&config_path)?)?
    } else {
        json!({"db":"sqlite://./dev.db"})
    };
    let cfg = config.as_object().ok_or("spark.json must be an object")?;
    for key in cfg.keys() {
        if !matches!(
            key.as_str(),
            "db" | "seed"
                | "port"
                | "auth"
                | "livePanels"
                | "compressHtml"
                | "api"
                | "html"
                | "uploads"
                | "maxBodyMb"
                | "middleware"
                | "httpSources"
                | "browserStreams"
                | "browserOrderFlow"
                | "browserActions"
                | "browserNotifications"
                | "mail"
                | "openapi"
                | "stateDb"
                | "pgPoolSize"
                | "requestHeaders"
                | "dataEndpoints"
                | "headers"
                | "siteUrl"
                | "rateLimit"
                | "cors"
                | "fonts"
                | "images"
                | "externalOrigin"
                | "lanHost"
                | "imageOrigins"
                | "imageSources"
                | "modules"
        ) {
            return Err(format!("unsupported HTML mode config key: {key}").into());
        }
    }
    Ok(config)
}

/// Start the loopback HTML runtime. The standard launcher supplies an empty
/// registry; Rust-authored launchers can register compile-time integrations.
pub async fn serve(root: PathBuf, native: NativeRegistry) -> Result<()> {
    serve_with_mode(root, native, false, false).await
}
pub async fn serve_with_mode(
    root: PathBuf,
    native: NativeRegistry,
    api: bool,
    html: bool,
) -> Result<()> {
    let root = root.canonicalize()?;
    let mut config = load_config(&root)?;
    if api {
        config["api"] = Value::Bool(true);
    }
    if html {
        config["html"] = Value::Bool(true);
    }
    let lan_host = lan_host(&config)?;
    let database = resolve_db(&config["db"])?;
    let pool_size = match &config["pgPoolSize"] {
        Value::Null => 8,
        value => value
            .as_u64()
            .and_then(|size| usize::try_from(size).ok())
            .filter(|size| (1..=32).contains(size))
            .ok_or("pgPoolSize must be between 1 and 32")?,
    };
    let pg = database
        .as_deref()
        .filter(|url| url.starts_with("postgres://") || url.starts_with("postgresql://"))
        .map(|raw| postgres_db::Pg::new(raw, pool_size))
        .transpose()?;
    let db = if pg.is_some() {
        match config["stateDb"].as_str() {
            Some(path) => Connection::open(local(
                &root,
                path.strip_prefix("sqlite://")
                    .ok_or("stateDb must be a local SQLite URL")?,
            )?)?,
            None if config["stateDb"].is_null() => Connection::open_in_memory()?,
            _ => return Err("invalid stateDb for PostgreSQL auxiliary data".into()),
        }
    } else if database
        .as_deref()
        .is_none_or(|url| url == "sqlite::memory:")
    {
        Connection::open_in_memory()?
    } else if let Some(path) = database
        .as_deref()
        .and_then(|url| url.strip_prefix("sqlite://"))
    {
        Connection::open(local(&root, path)?)?
    } else {
        return Err("invalid SQLite or PostgreSQL database URL".into());
    };
    let port = env::var("PORT")
        .ok()
        .map(|v| v.parse())
        .transpose()?
        .unwrap_or(
            config["port"]
                .as_u64()
                .map(u16::try_from)
                .transpose()?
                .unwrap_or(3421),
        );
    db.busy_timeout(Duration::from_secs(2))?;
    db.set_prepared_statement_cache_capacity(128);
    let app = tokio::task::spawn_blocking(move || build(&root, db, &config, &native, pg)).await??;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    println!("Spark SSR HTML: http://{}", listener.local_addr()?);
    let lan_listener = if let Some(host) = lan_host {
        let listener = tokio::net::TcpListener::bind((host, port)).await?;
        println!("Spark SSR HTML LAN: http://{}", listener.local_addr()?);
        Some(listener)
    } else {
        None
    };
    schedule(&app);
    let router = Router::new()
        .route("/__spark/live", get(live))
        .route("/__spark/openapi.json", get(openapi))
        .route("/__spark/client.ts", get(api_client))
        .route("/sitemap.xml", get(sitemap))
        .route("/robots.txt", get(robots))
        .route("/__spark/panels.js", get(panel_script))
        .route("/__spark/countdown.js", get(countdown_script))
        .route("/__spark/state.js", get(state_script))
        .route("/__spark/streams.js", get(stream_script))
        .route("/__spark/orderflow.js", get(orderflow_script))
        .route("/__spark/orderflow/bitfinex", get(orderflow_bitfinex))
        .route("/__spark/actions.js", get(action_script))
        .route("/__spark/gif-export.js", get(gif_export_script))
        .route("/__spark/gifenc.mjs", get(gif_encoder_script))
        .route("/__spark/image/{source}/{key}", get(source_image))
        .route("/__spark/verify-chain.js", get(verify_chain_script))
        .route("/__spark/ed25519.mjs", get(ed25519_script))
        .route("/__spark/qrcode.mjs", get(qr_script))
        .route("/__spark/notifications.js", get(notification_script))
        .route("/__spark/notification-worker.js", get(notification_worker))
        .route(
            "/__spark/notifications/push",
            axum::routing::post(notification_push),
        )
        .route("/__spark/suggestions.js", get(suggestion_script))
        .route("/__spark/streams.json", get(stream_config))
        .route("/__spark/dev.js", get(dev_script))
        .route("/__spark/dev-live", get(dev_live))
        .route("/__spark/plan", get(dev_plan))
        .route("/__spark/navigation.js", get(navigation_script))
        .fallback(http)
        .layer(axum::middleware::from_fn_with_state(
            app.clone(),
            native_middleware,
        ))
        .layer(axum::middleware::from_fn_with_state(app.clone(), security))
        .with_state(app);
    if let Some(lan_listener) = lan_listener {
        tokio::try_join!(
            axum::serve(listener, router.clone()),
            axum::serve(lan_listener, router),
        )?;
    } else {
        axum::serve(listener, router).await?;
    }
    Ok(())
}
