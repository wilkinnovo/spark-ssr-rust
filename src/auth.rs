use crate::identifier as is_identifier;
use argon2::{
    Algorithm, Argon2, Params, PasswordHasher, PasswordVerifier, Version,
    password_hash::{PasswordHash, SaltString},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Map, Value};
use sha2::Sha256;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const COOKIE: &str = "spark_html_session";
const AUTH_WINDOW: Duration = Duration::from_secs(60);
const PASSWORD_LIMIT: usize = 1024;
type Signature = Hmac<Sha256>;
type Fields = Map<String, Value>;
pub(crate) struct AuthConfig {
    pub table: String,
    pub identity: String,
    pub secret: String,
    pub max_age: u64,
    pub roles: bool,
}

pub(crate) struct User {
    // Public profile is allowlisted, never a full user row or unfiltered cookie payload.
    pub profile: Fields,
}
impl User {
    pub(crate) fn is_admin(&self) -> bool {
        self.profile.get("is_admin").and_then(Value::as_bool) == Some(true)
            || self.profile.get("role").and_then(Value::as_str) == Some("admin")
    }
}

#[derive(Debug)]
pub(crate) enum AuthError {
    InvalidInput,
    InvalidCredentials,
    Duplicate,
    RateLimited,
    Internal(Box<dyn std::error::Error + Send + Sync>),
}

type AuthResult<T> = std::result::Result<T, AuthError>;

impl From<rusqlite::Error> for AuthError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Internal(e.into())
    }
}

struct Rate {
    global: VecDeque<Instant>,
    identity: BTreeMap<String, VecDeque<Instant>>,
}

pub(crate) struct Auth {
    config: AuthConfig,
    table_sql: String,
    identity_sql: String,
    has_name: bool,
    dummy_hash: String,
    rate: Mutex<Rate>,
    pg: Option<crate::postgres_db::Pg>,
}

impl Auth {
    pub(crate) fn new(
        config: AuthConfig,
        db: &Connection,
        pg: Option<crate::postgres_db::Pg>,
    ) -> crate::Result<Self> {
        let table_sql = quoted(&config.table)?;
        let identity_sql = quoted(&config.identity)?;
        if config.secret.len() < 32
            || config.max_age == 0
            || config.table.to_ascii_lowercase().starts_with("sqlite_")
            || config.table.eq_ignore_ascii_case("logout")
            || matches!(
                config.identity.to_ascii_lowercase().as_str(),
                "id" | "iat" | "password" | "role" | "is_admin" | "user_id" | "created_at"
            )
        {
            return Err("invalid password auth configuration".into());
        }
        if let Some(pg) = pg {
            return Self::new_pg(config, table_sql, identity_sql, pg);
        }
        let name_field = if config.identity.eq_ignore_ascii_case("name") {
            ""
        } else {
            ", name TEXT"
        };
        db.execute(
            &format!(
                "CREATE TABLE IF NOT EXISTS {table_sql} (
                id INTEGER PRIMARY KEY, {identity_sql} TEXT NOT NULL UNIQUE,
                password TEXT NOT NULL, created_at TEXT DEFAULT CURRENT_TIMESTAMP{name_field}
            )"
            ),
            [],
        )?;
        let kind: String = db.query_row(
            "SELECT type FROM sqlite_schema WHERE name = ?1 COLLATE NOCASE",
            [&config.table],
            |r| r.get(0),
        )?;
        if kind != "table" {
            return Err("the auth identity store must be a table".into());
        }
        let mut pragma = db.prepare(&format!("PRAGMA table_info({table_sql})"))?;
        let columns = pragma
            .query_map([], |r| r.get::<_, String>(1))?
            .collect::<Result<BTreeSet<_>, _>>()?;
        let columns: BTreeSet<_> = columns
            .into_iter()
            .map(|s| s.to_ascii_lowercase())
            .collect();
        if !columns.contains("id")
            || !columns.contains("password")
            || !columns.contains(&config.identity.to_ascii_lowercase())
        {
            return Err("auth table needs id, password and configured identity columns".into());
        }
        if columns.contains("user_id") {
            return Err("scoped auth tables are not supported".into());
        }
        let mut existing = db.prepare(&format!("SELECT password FROM {table_sql}"))?;
        let mut rows = existing.query([])?;
        while let Some(row) = rows.next()? {
            let value: String = row
                .get(0)
                .map_err(|_| "auth passwords must be Argon2id PHC strings")?;
            if supported_phc(&value).is_none() {
                return Err("auth table contains unsupported password hashes; provision Argon2id PHC hashes before starting".into());
            }
        }
        if config.roles && !columns.contains("role") {
            db.execute(&format!("ALTER TABLE {table_sql} ADD COLUMN role TEXT"), [])?;
        }
        if config.roles && !columns.contains("is_admin") {
            db.execute(
                &format!("ALTER TABLE {table_sql} ADD COLUMN is_admin INTEGER NOT NULL DEFAULT 0"),
                [],
            )?;
        }
        let has_name = !config.identity.eq_ignore_ascii_case("name") && columns.contains("name");
        let mut dummy = [0u8; 32];
        getrandom::getrandom(&mut dummy)?;
        let dummy_hash = hash_password(&dummy)?;
        Ok(Self {
            config,
            table_sql,
            identity_sql,
            has_name,
            dummy_hash,
            pg: None,
            rate: Mutex::new(Rate {
                global: VecDeque::new(),
                identity: BTreeMap::new(),
            }),
        })
    }

    pub(crate) fn prepare_seed(&self, row: &mut Fields) -> crate::Result<()> {
        let identity = row
            .get(self.identity())
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty() && s.len() <= 254 && !s.chars().any(char::is_control));
        if identity.is_none() {
            return Err("auth seed is missing a usable identity".into());
        }
        let password = row
            .get("password")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && s.len() <= PASSWORD_LIMIT)
            .ok_or("auth seed needs a nonempty password or Argon2id PHC hash")?;
        if password.starts_with('$') {
            if supported_phc(password).is_none() {
                return Err("auth seed contains an unsupported password hash".into());
            }
        } else {
            let hashed = hash_password(password.as_bytes())?;
            row.insert("password".into(), hashed.into());
        }
        Ok(())
    }

    /// Privileges are read from the database, never from request fields or
    /// stale session cookies. A deleted account cannot keep a usable cookie.
    pub(crate) fn refresh_privileges(&self, db: &Connection, mut user: User) -> Option<User> {
        if self.pg.is_some() {
            return self.refresh_pg(user);
        }
        let id = user.profile.get("id")?.as_i64()?;
        let identity = user.profile.get(self.identity())?.as_str()?;
        let column = if self.config.roles { "role" } else { "NULL" };
        let admin = if self.config.roles {
            "CASE WHEN is_admin THEN 1 ELSE 0 END"
        } else {
            "0"
        };
        let (role, is_admin): (Option<String>, i64) = db
            .query_row(
                &format!(
                    "SELECT {column}, {admin} FROM {} WHERE id=?1 AND {}=?2",
                    self.table_sql, self.identity_sql
                ),
                [&id as &dyn rusqlite::ToSql, &identity],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok()?;
        user.profile.remove("role");
        if self.config.roles {
            user.profile
                .insert("is_admin".into(), Value::Bool(is_admin != 0));
        }
        if let Some(role) = role.filter(|r| is_identifier(r)) {
            user.profile.insert("role".into(), role.into());
        }
        Some(user)
    }

    /// The identity store's read API exposes only verified profile fields.
    pub(crate) fn account_rows(
        &self,
        db: &Connection,
        user: &User,
        requested: Option<i64>,
    ) -> crate::Result<Vec<Value>> {
        if self.pg.is_some() {
            return self.rows_pg(user, requested);
        }
        let id = user.profile["id"]
            .as_i64()
            .ok_or("invalid verified subject")?;
        if !user.is_admin() && requested.is_some_and(|target| target != id) {
            return Ok(Vec::new());
        }
        let name = if self.has_name { "name" } else { "NULL" };
        let role = if self.config.roles { "role" } else { "NULL" };
        let admin = if self.config.roles {
            "CASE WHEN is_admin THEN 1 ELSE 0 END"
        } else {
            "0"
        };
        let target = if user.is_admin() { requested } else { Some(id) };
        let mut stmt = db.prepare(&format!("SELECT id,{}, {name},{role},{admin} FROM {} WHERE (?1 IS NULL OR id=?1) ORDER BY id LIMIT 1000", self.identity_sql, self.table_sql))?;
        let rows = stmt
            .query_map([target], |r| {
                let identity: String = r.get(1)?;
                let mut u = self.profile(r.get(0)?, &identity, r.get(2)?);
                if self.config.roles {
                    let value: Option<String> = r.get(3)?;
                    if let Some(role) = value.filter(|r| is_identifier(r)) {
                        u.profile.insert("role".into(), role.into());
                    }
                    u.profile
                        .insert("is_admin".into(), Value::Bool(r.get::<_, i64>(4)? != 0));
                }
                Ok(Value::Object(u.profile))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Self-service account fields. No unverified caller can set a role.
    pub(crate) fn change_account(
        &self,
        db: &Mutex<Connection>,
        user: &User,
        body: &Fields,
    ) -> AuthResult<User> {
        if self.pg.is_some() {
            return self.change_pg(user, body);
        }
        let id = user.profile["id"]
            .as_i64()
            .ok_or(AuthError::InvalidCredentials)?;
        let mut next_identity = user.profile[self.identity()]
            .as_str()
            .ok_or(AuthError::InvalidCredentials)?
            .to_string();
        let mut assignments = Vec::new();
        let mut args = Vec::<rusqlite::types::Value>::new();
        let mut new_name = user
            .profile
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if let Some(identity) = body.get(self.identity()) {
            let value = identity
                .as_str()
                .filter(|s| {
                    !s.trim().is_empty() && s.len() <= 254 && !s.chars().any(char::is_control)
                })
                .ok_or(AuthError::InvalidInput)?;
            next_identity = value.to_owned();
            assignments.push(format!("{}=?", self.identity_sql));
            args.push(next_identity.clone().into());
        }
        if self.has_name
            && let Some(name) = body.get("name")
        {
            new_name = match name {
                Value::Null => None,
                Value::String(s) if s.len() <= 200 && !s.chars().any(char::is_control) => {
                    Some(s.clone())
                }
                _ => return Err(AuthError::InvalidInput),
            };
            assignments.push("name=?".into());
            args.push(
                new_name
                    .clone()
                    .map(rusqlite::types::Value::Text)
                    .unwrap_or(rusqlite::types::Value::Null),
            );
        }
        if let Some(password) = body.get("password") {
            let password = password
                .as_str()
                .filter(|p| p.chars().count() >= 8 && p.len() <= PASSWORD_LIMIT)
                .ok_or(AuthError::InvalidInput)?;
            self.rate_limit(&next_identity)?;
            assignments.push("password=?".into());
            args.push(
                hash_password(password.as_bytes())
                    .map_err(AuthError::Internal)?
                    .into(),
            );
        }
        if self.config.roles && user.is_admin() {
            if let Some(role) = body.get("role") {
                let v = match role {
                    Value::Null => rusqlite::types::Value::Null,
                    Value::String(s) if is_identifier(s) => s.clone().into(),
                    _ => return Err(AuthError::InvalidInput),
                };
                assignments.push("role=?".into());
                args.push(v);
            }
            if let Some(admin) = body.get("is_admin") {
                let value = admin
                    .as_bool()
                    .or_else(|| {
                        admin
                            .as_i64()
                            .filter(|n| matches!(n, 0 | 1))
                            .map(|n| n == 1)
                    })
                    .ok_or(AuthError::InvalidInput)?;
                assignments.push("is_admin=?".into());
                args.push(i64::from(value).into());
            }
        }
        if assignments.is_empty() {
            return Err(AuthError::InvalidInput);
        }
        let mut db = db
            .lock()
            .map_err(|_| AuthError::Internal("identity store lock poisoned".into()))?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let exists: bool = tx.query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM {} WHERE {}=?1 AND id<>?2)",
                self.table_sql, self.identity_sql
            ),
            params![&next_identity, id],
            |r| r.get(0),
        )?;
        if exists {
            return Err(AuthError::Duplicate);
        }
        args.push(id.into());
        let count = tx.execute(
            &format!(
                "UPDATE {} SET {} WHERE id=?",
                self.table_sql,
                assignments.join(",")
            ),
            rusqlite::params_from_iter(args),
        )?;
        if count != 1 {
            return Err(AuthError::InvalidCredentials);
        }
        tx.commit()?;
        self.refresh_privileges(&db, self.profile(id, &next_identity, new_name))
            .ok_or(AuthError::InvalidCredentials)
    }
    pub(crate) fn delete_account(&self, db: &Mutex<Connection>, user: &User) -> AuthResult<()> {
        if self.pg.is_some() {
            return self.delete_pg(user);
        }
        let id = user.profile["id"]
            .as_i64()
            .ok_or(AuthError::InvalidCredentials)?;
        let db = db
            .lock()
            .map_err(|_| AuthError::Internal("identity store lock poisoned".into()))?;
        if db.execute(&format!("DELETE FROM {} WHERE id=?1", self.table_sql), [id])? != 1 {
            return Err(AuthError::InvalidCredentials);
        }
        Ok(())
    }

    /// One-time environment-driven initial author, for deployable starters.
    /// No password or identity seed is embedded in the executable.
    pub(crate) fn bootstrap(&self, db: &mut Connection, config: &Value) -> crate::Result<()> {
        if config.is_null() {
            return Ok(());
        }
        let object = config
            .as_object()
            .ok_or("auth.bootstrap must be an object")?;
        if object
            .keys()
            .any(|k| !matches!(k.as_str(), "identity" | "password" | "name"))
        {
            return Err("unsupported auth.bootstrap option".into());
        }
        let reference = |key: &str| -> crate::Result<&str> {
            config[key]
                .as_str()
                .and_then(|s| s.strip_prefix("ENV."))
                .filter(|s| is_identifier(s))
                .ok_or_else(|| format!("auth.bootstrap.{key} must reference ENV.NAME").into())
        };
        let identity_var = reference("identity")?;
        let password_var = reference("password")?;
        let name = config["name"].as_str().unwrap_or("Spark Author");
        if name.len() > 200 || name.chars().any(char::is_control) {
            return Err("invalid bootstrap author name".into());
        }
        let fields = || -> crate::Result<(String, String)> {
            let identity = std::env::var(identity_var)
                .map_err(|_| format!("Set {identity_var} for the initial author"))?;
            let password = std::env::var(password_var)
                .map_err(|_| format!("Set {password_var} for the initial author"))?;
            if identity.trim().is_empty()
                || identity.len() > 254
                || identity.chars().any(char::is_control)
                || password.len() < 16
                || password.len() > PASSWORD_LIMIT
            {
                return Err(
                    "bootstrap requires a valid identity and a password of at least 16 bytes"
                        .into(),
                );
            }
            Ok((identity, hash_password(password.as_bytes())?))
        };
        let mut names = vec![self.identity_sql.clone(), "password".into()];
        if self.has_name {
            names.push("name".into());
        }
        if self.config.roles {
            names.extend(["role".into(), "is_admin".into()]);
        }
        if let Some(pg) = &self.pg {
            let mut c = pg.connect()?;
            let mut tx = c.transaction()?;
            tx.batch_execute(
                "CREATE TABLE IF NOT EXISTS __spark_bootstrap(name TEXT PRIMARY KEY)",
            )?;
            tx.batch_execute(&format!(
                "LOCK TABLE {} IN SHARE ROW EXCLUSIVE MODE",
                self.table_sql
            ))?;
            let claimed = tx.execute(
                "INSERT INTO __spark_bootstrap(name) VALUES ($1) ON CONFLICT DO NOTHING",
                &[&self.config.table],
            )?;
            if claimed == 1
                && !tx
                    .query_one(
                        &format!("SELECT EXISTS(SELECT 1 FROM {} LIMIT 1)", self.table_sql),
                        &[],
                    )?
                    .get::<_, bool>(0)
            {
                let (identity, hash) = fields()?;
                let mut values: Vec<rusqlite::types::Value> = vec![identity.into(), hash.into()];
                if self.has_name {
                    values.push(name.to_owned().into());
                }
                if self.config.roles {
                    values.extend(["admin".to_owned().into(), 1_i64.into()]);
                }
                let placeholders = (1..=names.len())
                    .map(|i| format!("${i}"))
                    .collect::<Vec<_>>()
                    .join(",");
                crate::postgres_db::execute_values(
                    &mut tx,
                    &format!(
                        "INSERT INTO {} ({}) VALUES ({placeholders})",
                        self.table_sql,
                        names.join(",")
                    ),
                    &values,
                )?;
            }
            tx.commit()?;
        } else {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS __spark_bootstrap(name TEXT PRIMARY KEY)",
            )?;
            let claimed = tx.execute(
                "INSERT OR IGNORE INTO __spark_bootstrap(name) VALUES (?1)",
                [&self.config.table],
            )?;
            if claimed == 1
                && !tx.query_row(
                    &format!("SELECT EXISTS(SELECT 1 FROM {} LIMIT 1)", self.table_sql),
                    [],
                    |r| r.get::<_, bool>(0),
                )?
            {
                let (identity, hash) = fields()?;
                let mut values: Vec<rusqlite::types::Value> = vec![identity.into(), hash.into()];
                if self.has_name {
                    values.push(name.to_owned().into());
                }
                if self.config.roles {
                    values.extend(["admin".to_owned().into(), 1_i64.into()]);
                }
                tx.execute(
                    &format!(
                        "INSERT INTO {} ({}) VALUES ({})",
                        self.table_sql,
                        names.join(","),
                        vec!["?"; names.len()].join(",")
                    ),
                    rusqlite::params_from_iter(values),
                )?;
            }
            tx.commit()?;
        }
        Ok(())
    }

    pub(crate) fn native_pg(&self) -> bool {
        self.pg.is_some()
    }
    pub(crate) fn table(&self) -> &str {
        &self.config.table
    }

    pub(crate) fn identity(&self) -> &str {
        &self.config.identity
    }

    fn rate_limit(&self, identity: &str) -> AuthResult<()> {
        let now = Instant::now();
        let mut state = self
            .rate
            .lock()
            .map_err(|_| AuthError::Internal("auth limiter poisoned".into()))?;
        state
            .global
            .retain(|at| now.duration_since(*at) < AUTH_WINDOW);
        state.identity.retain(|_, queue| {
            queue.retain(|at| now.duration_since(*at) < AUTH_WINDOW);
            !queue.is_empty()
        });
        // The whole listener is loopback-only; caller-provided proxy headers
        // cannot bypass the process-wide cap or the per-account attempt limit.
        if state.global.len() >= 40 {
            return Err(AuthError::RateLimited);
        }
        let per_identity = state.identity.entry(identity.to_lowercase()).or_default();
        if per_identity.len() >= 10 {
            return Err(AuthError::RateLimited);
        }
        per_identity.push_back(now);
        state.global.push_back(now);
        Ok(())
    }

    pub(crate) fn provider_attempt(&self) -> AuthResult<()> {
        self.rate_limit("native-provider")
    }
    pub(crate) fn provision_verified(
        &self,
        db: &Mutex<Connection>,
        identity: &str,
    ) -> AuthResult<User> {
        let mut random = [0u8; 32];
        getrandom::getrandom(&mut random).map_err(|e| AuthError::Internal(e.into()))?;
        let mut body = Fields::new();
        body.insert(self.identity().into(), identity.into());
        body.insert("password".into(), URL_SAFE_NO_PAD.encode(random).into());
        match self.signup(db, &body) {
            Ok(user) => Ok(user),
            Err(AuthError::Duplicate) => self
                .verified_profile(db, identity, false)?
                .ok_or(AuthError::InvalidCredentials),
            Err(err) => Err(err),
        }
    }

    pub(crate) fn verified_profile(
        &self,
        db: &Mutex<Connection>,
        identity: &str,
        rate_limit: bool,
    ) -> AuthResult<Option<User>> {
        if self.pg.is_some() {
            return self.verified_pg(identity, rate_limit);
        }
        if identity.is_empty() || identity.len() > 254 || identity.chars().any(char::is_control) {
            return Ok(None);
        }
        if rate_limit {
            self.rate_limit(identity)?;
        }
        let db = db
            .lock()
            .map_err(|_| AuthError::Internal("identity store lock poisoned".into()))?;
        let name = if self.has_name { "name" } else { "NULL" };
        let mut stmt = db.prepare(&format!(
            "SELECT id,{name} FROM {} WHERE {}=?1 LIMIT 2",
            self.table_sql, self.identity_sql
        ))?;
        let mut rows = stmt.query([identity])?;
        let user = rows
            .next()?
            .map(|row| Ok::<_, rusqlite::Error>(self.profile(row.get(0)?, identity, row.get(1)?)))
            .transpose()?;
        if rows.next()?.is_some() {
            return Ok(None);
        }
        Ok(user)
    }

    fn credentials<'a>(&self, fields: &'a Fields) -> AuthResult<(&'a str, &'a str)> {
        let identity = fields
            .get(self.identity())
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty() && s.len() <= 254 && !s.chars().any(char::is_control))
            .ok_or(AuthError::InvalidInput)?;
        let password = fields
            .get("password")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && s.len() <= PASSWORD_LIMIT)
            .ok_or(AuthError::InvalidInput)?;
        Ok((identity, password))
    }

    fn profile(&self, id: i64, identity: &str, name: Option<String>) -> User {
        let mut profile = Map::new();
        profile.insert("id".into(), id.into());
        profile.insert(self.identity().into(), identity.into());
        if let Some(name) = name {
            profile.insert("name".into(), name.into());
        }
        User { profile }
    }

    pub(crate) fn login(&self, db: &Mutex<Connection>, fields: &Fields) -> AuthResult<User> {
        if self.pg.is_some() {
            return self.login_pg(fields);
        }
        let (identity, password) = self.credentials(fields)?;
        self.rate_limit(identity)?;
        let record = {
            let db = db
                .lock()
                .map_err(|_| AuthError::Internal("database lock poisoned".into()))?;
            let name = if self.has_name { "name" } else { "NULL" };
            let mut stmt = db.prepare(&format!(
                "SELECT id, {identity_sql}, password, {name} FROM {table}
                 WHERE {identity_sql}=?1 LIMIT 2",
                identity_sql = self.identity_sql,
                table = self.table_sql,
            ))?;
            let mut rows = stmt.query([identity])?;
            let record = rows
                .next()?
                .map(|r| {
                    Ok::<_, rusqlite::Error>((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<String>>(3)?,
                    ))
                })
                .transpose()?;
            if rows.next()?.is_some() { None } else { record }
        };
        let parsed = record.as_ref().and_then(|r| supported_phc(&r.2));
        let recognized = parsed.is_some();
        let hash = parsed
            .unwrap_or_else(|| supported_phc(&self.dummy_hash).expect("generated dummy hash"));
        let verified = Argon2::default()
            .verify_password(password.as_bytes(), &hash)
            .is_ok();
        if !recognized || !verified {
            return Err(AuthError::InvalidCredentials);
        }
        let (id, identity, _, name) = record.ok_or(AuthError::InvalidCredentials)?;
        Ok(self.profile(id, &identity, name))
    }

    pub(crate) fn signup(&self, db: &Mutex<Connection>, fields: &Fields) -> AuthResult<User> {
        if self.pg.is_some() {
            return self.signup_pg(fields);
        }
        let (identity, password) = self.credentials(fields)?;
        if password.chars().count() < 8 {
            return Err(AuthError::InvalidInput);
        }
        self.rate_limit(identity)?;
        let name = if self.has_name {
            match fields.get("name") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) if s.len() <= 200 && !s.chars().any(char::is_control) => {
                    Some(s.clone())
                }
                _ => return Err(AuthError::InvalidInput),
            }
        } else {
            None
        };
        let hash = hash_password(password.as_bytes()).map_err(AuthError::Internal)?;
        let mut db = db
            .lock()
            .map_err(|_| AuthError::Internal("database lock poisoned".into()))?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let already_exists: Option<i64> = tx
            .query_row(
                &format!(
                    "SELECT id FROM {} WHERE {}=?1 LIMIT 1",
                    self.table_sql, self.identity_sql
                ),
                [identity],
                |row| row.get(0),
            )
            .optional()?;
        if already_exists.is_some() {
            return Err(AuthError::Duplicate);
        }
        let id: i64 = if self.has_name && name.is_some() {
            tx.query_row(
                &format!(
                    "INSERT INTO {} ({}, password, name) VALUES (?1, ?2, ?3) RETURNING id",
                    self.table_sql, self.identity_sql
                ),
                params![identity, hash, name],
                |row| row.get(0),
            )?
        } else {
            tx.query_row(
                &format!(
                    "INSERT INTO {} ({}, password) VALUES (?1, ?2) RETURNING id",
                    self.table_sql, self.identity_sql
                ),
                params![identity, hash],
                |row| row.get(0),
            )?
        };
        tx.commit()?;
        Ok(self.profile(id, identity, name))
    }

    pub(crate) fn session_cookie(&self, user: &User, secure: bool) -> crate::Result<String> {
        let now = epoch()?;
        let mut payload = user.profile.clone();
        payload.insert("iat".into(), now.into());
        let data = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload)?);
        let tag = self.mac(&data)?.finalize().into_bytes();
        let value = format!("{data}.{}", URL_SAFE_NO_PAD.encode(tag));
        Ok(cookie(&value, secure, false))
    }

    pub(crate) fn clear_cookie(secure: bool) -> String {
        cookie("", secure, true)
    }

    pub(crate) fn read_session(&self, header: Option<&str>) -> Option<User> {
        self.read_at(header?, epoch().ok()?)
    }

    fn read_at(&self, header: &str, now: u64) -> Option<User> {
        let mut matching = header.split(';').filter_map(|part| {
            let (key, value) = part.trim().split_once('=')?;
            (key.trim() == COOKIE).then_some(value)
        });
        let raw = matching.next()?;
        if raw.len() > 4096 || matching.next().is_some() {
            return None;
        }
        let (data, raw_tag) = raw.split_once('.')?;
        let tag = URL_SAFE_NO_PAD.decode(raw_tag).ok()?;
        if tag.len() != 32 {
            return None;
        }
        self.mac(data).ok()?.verify_slice(&tag).ok()?;
        let decoded = URL_SAFE_NO_PAD.decode(data).ok()?;
        let payload: Fields = serde_json::from_slice(&decoded).ok()?;
        let iat = payload.get("iat")?.as_u64()?;
        if iat > now || now.saturating_sub(iat) > self.config.max_age {
            return None;
        }
        let id = payload.get("id")?.as_i64()?;
        let identity = payload.get(self.identity())?.as_str()?;
        let name = payload
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .filter(|_| self.has_name);
        Some(self.profile(id, identity, name))
    }

    fn mac(&self, data: &str) -> crate::Result<Signature> {
        let mut mac = Signature::new_from_slice(self.config.secret.as_bytes())
            .map_err(|_| "failed to initialize session signing")?;
        mac.update(data.as_bytes());
        Ok(mac)
    }
}

fn cookie(value: &str, secure: bool, clear: bool) -> String {
    let secure = if secure { "; Secure" } else { "" };
    let clear = if clear { "; Max-Age=0" } else { "" };
    format!("{COOKIE}={value}; Path=/; HttpOnly; SameSite=Lax{secure}{clear}")
}

fn epoch() -> crate::Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

fn quoted(name: &str) -> crate::Result<String> {
    if !is_identifier(name) {
        return Err("invalid auth SQL identifier".into());
    }
    Ok(format!("\"{name}\""))
}

fn hash_password(password: &[u8]) -> crate::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes)?;
    let salt = SaltString::encode_b64(&bytes)?;
    let params =
        Params::new(19 * 1024, 2, 1, None).map_err(|_| "could not initialize Argon2id settings")?;
    let algorithm = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    Ok(algorithm.hash_password(password, &salt)?.to_string())
}

fn supported_phc(raw: &str) -> Option<PasswordHash<'_>> {
    let hash = PasswordHash::new(raw).ok()?;
    let memory = hash.params.get_decimal("m")?;
    let time = hash.params.get_decimal("t")?;
    let lanes = hash.params.get_decimal("p")?;
    // Support normal Bun Argon2id PHC strings, but don't allow corrupted or
    // mistuned database rows to force unbounded work during request handling.
    if hash.algorithm.as_str() != "argon2id"
        || hash.version != Some(19)
        || !(8 * 1024..=128 * 1024).contains(&memory)
        || !(1..=8).contains(&time)
        || !(1..=4).contains(&lanes)
        || hash.salt.is_none()
        || hash.hash.is_none()
    {
        return None;
    }
    Some(hash)
}

#[path = "auth_pg.rs"]
mod postgres_auth;
