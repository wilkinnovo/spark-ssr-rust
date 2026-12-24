use crate::{Data, Result, identifier, local, text_file};
use regex::Regex;
use rusqlite::Connection;
use serde_json::Value;
use std::{collections::BTreeMap, path::Path, sync::LazyLock};

static TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<spark-ssr\s+((?:[^<>"']|"[^"]*"|'[^']*')*?)\s*/>"#).unwrap()
});
static ATTR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"([A-Za-z][A-Za-z-]*)(?:\s*=\s*"([^"]*)")?"#).unwrap());

#[derive(Default)]
pub(crate) struct Declarations {
    pub tables: BTreeMap<String, Option<String>>,
    pub guard: Option<Guard>,
    pub api: Option<bool>,
    pub live: bool,
    pub rate: Option<String>,
    pub cache: Option<u64>,
}

#[derive(Clone)]
pub(crate) struct Guard {
    pub redirect: String,
    pub explicit_redirect: bool,
    pub status: Option<u16>,
    rule: GuardRule,
}
#[derive(Clone)]
enum GuardRule {
    Session,
    Admin,
    Role(String),
    Expression(crate::expression::Expr),
}

impl Guard {
    pub fn roots(&self) -> std::collections::BTreeSet<String> {
        let mut roots = std::collections::BTreeSet::new();
        if let GuardRule::Expression(expr) = &self.rule {
            expr.roots(&mut roots);
            roots.remove("session");
        }
        roots
    }
    pub fn requires_data(&self) -> bool {
        matches!(&self.rule,GuardRule::Expression(expr) if !expr.session_only())
    }
    pub fn allows(&self, user: Option<&crate::auth::User>) -> bool {
        self.allows_resolved(user, &crate::Data::new())
    }
    pub fn allows_resolved(&self, user: Option<&crate::auth::User>, data: &crate::Data) -> bool {
        match &self.rule {
            GuardRule::Session => user.is_some(),
            GuardRule::Admin => user.is_some_and(crate::auth::User::is_admin),
            GuardRule::Role(role) => {
                user.is_some_and(|u| u.profile.get("role").and_then(Value::as_str) == Some(role))
            }
            GuardRule::Expression(expr) => {
                if self.roots().iter().any(|name| !data.contains_key(name)) {
                    return false;
                }
                crate::expression::truth(&expr.eval(&|path| {
                    let mut parts = path.split('.');
                    let root = parts.next()?;
                    let mut value = if root == "session" {
                        Value::Object(user?.profile.clone())
                    } else {
                        data.get(root)?.clone()
                    };
                    for part in parts {
                        value = value.get(part)?.clone()
                    }
                    Some(value)
                }))
            }
        }
    }
}
pub(crate) fn read(input: &str) -> Result<(String, Declarations)> {
    let mut config = Declarations::default();
    static PAIRED_CACHE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)<spark-ssr\s+cache="([0-9]+)"\s*>"#).unwrap());
    for cap in PAIRED_CACHE.captures_iter(input) {
        let seconds = cap[1].parse::<u64>()?;
        if seconds > 3600 {
            return Err("cache max is 3600 seconds".into());
        }
        if seconds > 0 {
            config.cache = Some(config.cache.map_or(seconds, |old| old.min(seconds)));
        }
    }
    let input = PAIRED_CACHE.replace_all(input, "<spark-ssr>");
    let input = input.as_ref();
    let mut markup = String::new();
    let mut end = 0;
    for tag in TAG.captures_iter(input) {
        let span = tag.get(0).unwrap();
        let pairs: BTreeMap<_, _> = ATTR
            .captures_iter(&tag[1])
            .map(|a| (a[1].to_ascii_lowercase(), a.get(2).map(|m| m.as_str())))
            .collect();
        if pairs.contains_key("job") {
            continue;
        }
        if !pairs.keys().all(|name| {
            matches!(
                name.as_str(),
                "table"
                    | "seed"
                    | "limit"
                    | "search"
                    | "live"
                    | "guard"
                    | "redirect"
                    | "api"
                    | "render"
                    | "rate"
                    | "status"
                    | "cache"
            )
        }) {
            return Err(format!("unsupported HTML-mode declaration {}", span.as_str()).into());
        }
        markup.push_str(&input[end..span.start()]);
        end = span.end();
        if let Some(rate) = pairs.get("rate") {
            config.rate = Some(rate.ok_or("rate needs a limit/window")?.to_owned());
            crate::rate::Limiter::inline(config.rate.as_deref().unwrap())?;
        }
        if let Some(cache) = pairs.get("cache") {
            let seconds = cache
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|n| *n <= 3600)
                .ok_or("cache requires seconds (0-3600)")?;
            if seconds > 0 {
                config.cache = Some(config.cache.map_or(seconds, |old| old.min(seconds)));
            }
        }
        if pairs.contains_key("live") {
            config.live = true;
        }
        if pairs.contains_key("api") {
            config.api = Some(true);
        }
        if pairs.contains_key("render") {
            config.api = Some(false);
        }
        if let Some(guard) = pairs.get("guard") {
            let rule = match guard {
                Some("session") => GuardRule::Session,
                Some("session.is_admin") => GuardRule::Admin,
                Some("session.role == 'admin'") | Some("session.role === 'admin'") => {
                    GuardRule::Admin
                }
                Some(value) if value.starts_with("role:") => {
                    let role = &value[5..];
                    if !identifier(role) {
                        return Err("role guard needs a valid role name".into());
                    }
                    GuardRule::Role(role.into())
                }
                Some(value) => {
                    let expr = crate::expression::Expr::parse(value)?;
                    let mut roots = std::collections::BTreeSet::new();
                    expr.roots(&mut roots);
                    if roots.is_empty() {
                        return Err("guard must read a verified session or server binding".into());
                    }
                    GuardRule::Expression(expr)
                }
                _ => return Err("missing guard expression".into()),
            };
            let next = pairs.get("redirect").copied().flatten().unwrap_or("/login");
            if !crate::local_redirect(next) {
                return Err("guard redirect must be a local path".into());
            }
            let status = pairs
                .get("status")
                .map(|s| {
                    s.and_then(|v| v.parse::<u16>().ok())
                        .filter(|n| matches!(n, 401 | 403 | 404 | 410))
                        .ok_or("guard status must be 401, 403, 404 or 410")
                })
                .transpose()?;
            config.guard = Some(Guard {
                redirect: next.into(),
                explicit_redirect: pairs.contains_key("redirect"),
                status,
                rule,
            });
        } else if pairs.contains_key("redirect") || pairs.contains_key("status") {
            return Err("a declaration redirect requires guard=\"session\"".into());
        }
        if let Some(table) = pairs.get("table") {
            let table = table
                .filter(|name| {
                    identifier(name)
                        && !name.to_ascii_lowercase().starts_with("__spark_")
                        && !name.to_ascii_lowercase().starts_with("sqlite_")
                })
                .ok_or("invalid Spark table name")?;
            let seed = pairs.get("seed").copied().flatten().map(str::to_owned);
            merge(&mut config.tables, table, seed)?;
        } else if ["seed", "limit", "search"]
            .iter()
            .any(|key| pairs.contains_key(*key))
        {
            return Err("seed, limit, and search require a table".into());
        }
    }
    markup.push_str(&input[end..]);
    Ok((markup, config))
}

pub(crate) fn merge(
    tables: &mut BTreeMap<String, Option<String>>,
    name: &str,
    path: Option<String>,
) -> Result<()> {
    let current = tables.entry(name.to_owned()).or_default();
    if let Some(path) = path {
        if current.as_ref().is_some_and(|old| old != &path) {
            return Err(format!("conflicting seed paths for {name}").into());
        }
        *current = Some(path);
    }
    Ok(())
}

pub(crate) fn infer(
    root: &Path,
    db: &mut Connection,
    tables: &BTreeMap<String, Option<String>>,
) -> Result<()> {
    let tx = db.transaction()?;
    for (name, seed) in tables {
        if !identifier(name) {
            return Err("invalid inferred table".into());
        }
        tx.execute(&format!(r#"CREATE TABLE IF NOT EXISTS "{name}" (id INTEGER PRIMARY KEY, created_at TEXT DEFAULT CURRENT_TIMESTAMP)"#), [])?;
        let Some(path) = seed else {
            continue;
        };
        let existing = {
            let mut stmt = tx.prepare(&format!(r#"PRAGMA table_info("{name}")"#))?;
            stmt.query_map([], |r| r.get::<_, String>(1))?
                .collect::<std::result::Result<Vec<_>, _>>()?
        };
        let rows: Vec<Data> = serde_json::from_str(&text_file(&local(root, path)?)?)?;
        let mut types = BTreeMap::new();
        for row in rows {
            for (key, value) in row {
                if !identifier(&key) {
                    return Err("invalid seed field name".into());
                }
                if existing.iter().any(|col| col.eq_ignore_ascii_case(&key)) {
                    continue;
                }
                let rank = match value {
                    Value::Null => 0,
                    Value::Bool(_) => 1,
                    Value::Number(v) if v.is_i64() => 1,
                    Value::Number(_) => 2,
                    Value::String(_) => 3,
                    _ => return Err("seed fields must be scalar".into()),
                };
                let slot = types.entry(key.to_ascii_lowercase()).or_insert(0);
                *slot = (*slot).max(rank);
            }
        }
        for (col, rank) in types {
            let affinity = match rank {
                1 => "INTEGER",
                2 => "REAL",
                _ => "TEXT",
            };
            tx.execute(
                &format!(r#"ALTER TABLE "{name}" ADD COLUMN "{col}" {affinity}"#),
                [],
            )?;
        }
    }
    tx.commit()?;
    Ok(())
}
