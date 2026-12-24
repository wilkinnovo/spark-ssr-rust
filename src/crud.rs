//! Inferred table schema and generated CRUD endpoints for Spark SSR HTML.
//! Only explicitly declared, unscoped tables receive ordinary CRUD.
use crate::{Data, Result, sql::Fields};
use regex::Regex;
use rusqlite::{
    Connection, Statement, params_from_iter,
    types::{Value as SqlValue, ValueRef},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

static CONTENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)<!--.*?-->|<script\b[^>]*>.*?</script\s*>|<style\b[^>]*>.*?</style\s*>")
        .unwrap()
});
static TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<\s*(/?[A-Za-z][A-Za-z0-9-]*)\b((?:[^"'<>]|"[^"]*"|'[^']*')*)>"#).unwrap()
});
static ATTR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)([^\s=/]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+)))?"#).unwrap()
});
static EACH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*([A-Za-z_]\w*)(?:\s*,\s*[A-Za-z_]\w*)?\s+in\s+([A-Za-z_]\w*)\s*$").unwrap()
});
static MEMBER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b([A-Za-z_]\w*)\s*\.\s*([A-Za-z_]\w*)").unwrap());
static DIRECT_MEMBER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*([A-Za-z_]\w*)\s*\.\s*([A-Za-z_]\w*)\s*$").unwrap());
static EMAIL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[^\s@]+@[^\s@]+\.[^\s@]+$").unwrap());
static URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^https?://\S+$").unwrap());
type Attrs = BTreeMap<String, String>;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Kind {
    #[default]
    Text,
    Integer,
    Real,
}

impl Kind {
    fn sql(self) -> &'static str {
        match self {
            Self::Text => "TEXT",
            Self::Integer => "INTEGER",
            Self::Real => "REAL",
        }
    }
}

#[derive(Default)]
struct Table {
    explicit: bool,
    fields: BTreeMap<String, Kind>,
    search: Vec<String>,
    limit: Option<u32>,
}

#[derive(Default, Clone)]
struct Form {
    fields: BTreeMap<String, Rule>,
    redirect: Option<String>,
    flash: Option<String>,
}

#[derive(Default, Clone)]
struct Rule {
    input_type: String,
    required: bool,
    maxlength: Option<usize>,
    minlength: Option<usize>,
    min: Option<f64>,
    max: Option<f64>,
    pattern: Option<String>,
}

#[derive(Default)]
pub(crate) struct Catalog {
    tables: BTreeMap<String, Table>,
    // Store forms even before the corresponding table is declared; they
    // can appear on separate pages and declaration order isn't significant.
    forms: BTreeMap<String, Form>,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Relation {
    parent: String,
    child: String,
    fk: String,
}

/// Callers must supply the positive owner id from a verified session, never
/// from request fields, headers or query parameters.
#[derive(Clone, Copy, Default)]
pub(crate) struct Access<'a> {
    pub auth_table: Option<&'a str>,
    pub owner: Option<i64>,
    pub admin: bool,
}

enum Scope {
    Public,
    Own(i64),
    Blocked,
}

pub(crate) struct Outcome {
    pub status: u16,
    pub body: Value,
    pub change: Option<Change>,
    pub redirect: Option<String>,
    pub flash: Option<String>,
}

pub(crate) struct Change {
    pub table: String,
    pub event: &'static str,
    pub row: Value,
}

impl Outcome {
    fn json(status: u16, body: Value) -> Self {
        Self {
            status,
            body,
            change: None,
            redirect: None,
            flash: None,
        }
    }
}

fn identifier(s: &str) -> bool {
    s.as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn quote(s: &str) -> Result<String> {
    if !identifier(s) {
        return Err(format!("unsupported SQL identifier {s:?}").into());
    }
    Ok(format!("\"{s}\""))
}

fn table_name(s: &str) -> bool {
    identifier(s)
        && !s.to_ascii_lowercase().starts_with("sqlite_")
        && !s.to_ascii_lowercase().starts_with("__spark_")
}

fn sensitive(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "user_id"
            | "password"
            | "password_hash"
            | "passhash"
            | "secret"
            | "token"
            | "access_token"
            | "refresh_token"
            | "api_key"
    )
}

fn reserved(name: &str) -> bool {
    sensitive(name)
        || matches!(
            name.to_ascii_lowercase().as_str(),
            "id" | "created" | "created_at" | "updated" | "updated_at" | "role" | "is_admin"
        )
}

fn html_value(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&#34;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn attrs(text: &str) -> Attrs {
    ATTR.captures_iter(text)
        .filter_map(|c| {
            let key = c.get(1)?.as_str().to_ascii_lowercase();
            let v = (2..=4).find_map(|i| c.get(i)).map_or("", |m| m.as_str());
            Some((key, html_value(v)))
        })
        .collect()
}

fn safe_path(s: &str) -> Option<String> {
    (s.starts_with('/')
        && !s.starts_with("//")
        && !s.contains('\\')
        && !s
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
        && s.parse::<axum::http::Uri>().is_ok())
    .then(|| s.to_owned())
}

fn option_number<T: std::str::FromStr>(a: &Attrs, key: &str) -> Option<T> {
    a.get(key).and_then(|v| v.parse::<T>().ok())
}

impl Catalog {
    pub fn has_table(&self, name: &str) -> bool {
        self.tables.get(name).is_some_and(|table| table.explicit)
    }

    pub fn register_forms(&mut self, source: &str) -> Result<()> {
        let html = CONTENT.replace_all(source, "");
        let mut current: Option<(String, Form)> = None;
        for tag in TAG.captures_iter(&html) {
            let name = tag[1].to_ascii_lowercase();
            if name == "/form" || name == "form" {
                if let Some((table, form)) = current.take() {
                    self.merge_form(table, form);
                }
                if name == "/form" {
                    continue;
                }
                let a = attrs(&tag[2]);
                if !a
                    .get("method")
                    .is_some_and(|m| m.eq_ignore_ascii_case("post"))
                {
                    continue;
                }
                let Some(table) = a.get("action").and_then(|v| v.strip_prefix("/api/")) else {
                    continue;
                };
                // The auth form (?auth) and custom nested endpoints don't
                // infer normal columns or validators.
                if !table_name(table) {
                    continue;
                }
                current = Some((
                    table.to_owned(),
                    Form {
                        redirect: a.get("redirect").and_then(|v| safe_path(v)),
                        flash: a
                            .get("flash")
                            .filter(|v| !v.contains(['{', '}']) && v.len() <= 512)
                            .cloned(),
                        ..Default::default()
                    },
                ));
            } else if matches!(name.as_str(), "input" | "textarea" | "select")
                && let Some((_, form)) = current.as_mut()
            {
                let a = attrs(&tag[2]);
                let Some(field) = a.get("name").filter(|x| identifier(x) && !reserved(x)) else {
                    continue;
                };
                let t = a
                    .get("type")
                    .map_or("text".to_owned(), |v| v.to_ascii_lowercase());
                if field.starts_with('_') || matches!(t.as_str(), "submit" | "button" | "image") {
                    continue;
                }
                form.fields.insert(
                    field.clone(),
                    Rule {
                        required: t != "checkbox" && a.contains_key("required"),
                        maxlength: option_number(&a, "maxlength"),
                        minlength: option_number(&a, "minlength"),
                        min: option_number::<f64>(&a, "min").filter(|x| x.is_finite()),
                        max: option_number::<f64>(&a, "max").filter(|x| x.is_finite()),
                        pattern: a.get("pattern").filter(|v| !v.is_empty()).cloned(),
                        input_type: t,
                    },
                );
            }
        }
        if let Some((table, form)) = current.take() {
            self.merge_form(table, form);
        }
        Ok(())
    }

    fn merge_form(&mut self, table: String, mut next: Form) {
        if let Some(old) = self.forms.get_mut(&table) {
            old.fields.append(&mut next.fields);
            if next.redirect.is_some() {
                old.redirect = next.redirect;
            }
            if next.flash.is_some() {
                old.flash = next.flash;
            }
        } else {
            self.forms.insert(table, next);
        }
    }

    pub fn register(&mut self, name: &str, source: &str) -> Result<()> {
        if !table_name(name) {
            return Err(format!("invalid declared table {name:?}").into());
        }
        let table = self.tables.entry(name.to_owned()).or_default();
        table.explicit = true;
        let html = CONTENT.replace_all(source, "");
        let mut aliases = Vec::new();
        for tag in TAG.captures_iter(&html) {
            if tag[1].eq_ignore_ascii_case("spark-ssr") {
                let a = attrs(&tag[2]);
                if a.get("table").is_some_and(|t| t == name) {
                    if let Some(v) = a.get("search") {
                        table.search = v
                            .split(',')
                            .map(str::trim)
                            .filter(|s| identifier(s) && !sensitive(s))
                            .map(str::to_owned)
                            .collect();
                    }
                    if let Some(v) = option_number::<u32>(&a, "limit").filter(|n| *n > 0) {
                        table.limit = Some(v.min(1000));
                    }
                }
            } else if tag[1].eq_ignore_ascii_case("template")
                && let Some(m) = attrs(&tag[2])
                    .get("each")
                    .and_then(|x| EACH.captures(x))
                    .map(|m| (m[1].to_owned(), m[2].to_owned()))
                && m.1 == name
                && identifier(&m.0)
            {
                aliases.push(m.0);
            }
        }
        for c in MEMBER.captures_iter(&html) {
            if aliases.iter().any(|alias| alias == &c[1]) && identifier(&c[2]) && !reserved(&c[2]) {
                table.fields.entry(c[2].to_owned()).or_default();
            }
        }
        for tag in TAG.captures_iter(&html) {
            let a = attrs(&tag[2]);
            for (attr, kind) in [
                ("bind:value", Kind::Text),
                ("bind:group", Kind::Text),
                ("bind:checked", Kind::Integer),
            ] {
                if let Some(c) = a.get(attr).and_then(|v| DIRECT_MEMBER.captures(v))
                    && aliases.iter().any(|alias| alias == &c[1])
                    && identifier(&c[2])
                    && !reserved(&c[2])
                {
                    if kind == Kind::Text {
                        table.fields.entry(c[2].to_owned()).or_default();
                    } else {
                        table.fields.insert(c[2].to_owned(), kind);
                    }
                }
            }
        }
        Ok(())
    }

    // A related child is inferred from an HTML loop over a SQL/table binding.
    // Inference alone never publishes a new generic CRUD endpoint.
    pub(crate) fn register_relations(
        &mut self,
        source: &str,
        tables: &mut BTreeMap<String, Option<String>>,
        auth_table: Option<&str>,
    ) -> Result<Vec<Relation>> {
        let html = CONTENT.replace_all(source, "");
        let (_, declarations) = crate::table_declarations::read(&html)?;
        let roots = Regex::new(r"(?im)(?:^|<spark-ssr>)\s*([A-Za-z_]\w*)\s*=\s*SELECT\b")?;
        let mut bindings: BTreeSet<String> = declarations.tables.keys().cloned().collect();
        bindings.extend(roots.captures_iter(&html).map(|m| m[1].to_owned()));
        let each = Regex::new(r"^\s*([A-Za-z_]\w*)\s+in\s+([A-Za-z_]\w*)\.([A-Za-z_]\w*)\s*$")?;
        let loops: Vec<String> = TAG
            .captures_iter(&html)
            .filter(|tag| tag[1].eq_ignore_ascii_case("template"))
            .filter_map(|tag| attrs(&tag[2]).remove("each"))
            .collect();
        let aliases: BTreeMap<String, String> = loops
            .iter()
            .filter_map(|expr| {
                let m = EACH.captures(expr)?;
                bindings
                    .contains(&m[2])
                    .then(|| (m[1].to_owned(), m[2].to_owned()))
            })
            .collect();
        let mut relations = Vec::new();
        for expr in loops {
            let Some(m) = each.captures(&expr) else {
                continue;
            };
            let parent = if bindings.contains(&m[2]) {
                m[2].to_owned()
            } else if let Some(binding) = aliases.get(&m[2]) {
                binding.clone()
            } else {
                continue;
            };
            let child = m[3].to_owned();
            if !table_name(&child) || auth_table.is_some_and(|t| t.eq_ignore_ascii_case(&child)) {
                return Err("relations cannot target internal or authentication tables".into());
            }
            let stem = if let Some(s) = parent.strip_suffix("ies") {
                format!("{s}y")
            } else {
                parent.strip_suffix('s').unwrap_or(&parent).to_owned()
            };
            let fk = format!("{stem}_id");
            if !identifier(&fk) || sensitive(&fk) {
                return Err("unsafe inferred relation key".into());
            }
            tables.entry(child.clone()).or_default();
            let info = self.tables.entry(child.clone()).or_default();
            info.fields.insert(fk.clone(), Kind::Integer);
            for c in MEMBER.captures_iter(&html) {
                if c[1] == m[1] && identifier(&c[2]) && !reserved(&c[2]) {
                    info.fields.entry(c[2].to_owned()).or_default();
                }
            }
            let relation = Relation { parent, child, fk };
            if !relations.contains(&relation) {
                relations.push(relation);
            }
        }
        Ok(relations)
    }

    pub(crate) fn attach_relations(
        &self,
        db: &Connection,
        pg: Option<&crate::postgres_db::Pg>,
        relations: &[Relation],
        data: &mut Data,
        access: Access<'_>,
    ) -> Result<()> {
        for relation in relations {
            let Some(parent) = data.get_mut(&relation.parent) else {
                continue;
            };
            let mut objects: Vec<&mut Value> = match parent {
                Value::Array(items) => items.iter_mut().collect(),
                Value::Object(_) => vec![parent],
                _ => continue,
            };
            let ids: BTreeSet<i64> = objects
                .iter()
                .filter(|o| o.get(&relation.child).is_none())
                .filter_map(|o| o["id"].as_i64())
                .collect();
            if ids.is_empty() {
                continue;
            }
            if ids.len() > 1000 {
                return Err("too many relation parents".into());
            }
            let cols = if let Some(pg) = pg {
                let mut conn = pg.connect()?;
                let mut tx = conn.build_transaction().read_only(true).start()?;
                let cols = pg_support::pg_columns(&mut tx, &relation.child)?;
                tx.commit()?;
                cols
            } else {
                columns(db, &relation.child)?
            };
            let permission = scope_read(&relation.child, &cols, access);
            let rows = if matches!(permission, Scope::Blocked) {
                Vec::new()
            } else {
                let mut input = crate::sql::Input::default();
                input.session_id = access.owner;
                let keys: Vec<_> = ids
                    .iter()
                    .enumerate()
                    .map(|(i, id)| {
                        let name = format!("r{i}");
                        input.body.insert(name.clone(), json!(id));
                        format!(":body.{name}")
                    })
                    .collect();
                let mut sql = format!(
                    "SELECT * FROM {} WHERE {} IN ({})",
                    quote(&relation.child)?,
                    quote(&relation.fk)?,
                    keys.join(",")
                );
                if matches!(permission, Scope::Own(_)) {
                    sql.push_str(" AND user_id = :session.id");
                }
                sql.push_str(" ORDER BY id LIMIT 1001");
                let sql = crate::sql::Sql::new(&sql);
                if let Some(pg) = pg {
                    pg.read(&sql, &input)?
                } else {
                    crate::query_rows(db, &sql, &input)?
                }
            };
            let mut grouped: BTreeMap<i64, Vec<Value>> = BTreeMap::new();
            for row in rows {
                if let Some(id) = row[&relation.fk].as_i64() {
                    grouped.entry(id).or_default().push(row);
                }
            }
            for o in &mut objects {
                if let Some(id) = o["id"].as_i64()
                    && let Some(map) = o.as_object_mut()
                {
                    map.entry(relation.child.clone())
                        .or_insert_with(|| json!(grouped.get(&id).cloned().unwrap_or_default()));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn accepts_uploads(
        &self,
        db: &Connection,
        table: &str,
        pending: &crate::uploads::Pending,
    ) -> Result<bool> {
        let cols = columns(db, table)?;
        Ok(self.has_table(table)
            && pending
                .fields()
                .all(|f| !reserved(f) && cols.iter().any(|col| col == f)))
    }
    pub(crate) fn page_details(
        &self,
        db: &Connection,
        pg: Option<&crate::postgres_db::Pg>,
        name: &str,
        query: &Fields,
        access: Access<'_>,
    ) -> Result<Option<(u64, u64)>> {
        let Some(info) = self.tables.get(name).filter(|t| t.explicit) else {
            return Ok(None);
        };
        let cols = if let Some(pg) = pg {
            let mut c = pg.connect()?;
            let mut tx = c.build_transaction().read_only(true).start()?;
            let cols = pg_support::pg_columns(&mut tx, name)?;
            tx.commit()?;
            cols
        } else {
            columns(db, name)?
        };
        let mut sql = format!("SELECT count(*) AS n FROM {}", quote(name)?);
        let mut clauses = Vec::new();
        let mut input = crate::sql::Input {
            session_id: access.owner,
            ..Default::default()
        };
        match scope_read(name, &cols, access) {
            Scope::Blocked => return Ok(None),
            Scope::Own(_) => clauses.push("user_id=:session.id".into()),
            Scope::Public => {}
        }
        if let Some(search) = query.get("q").filter(|s| !s.is_empty()) {
            let mut terms = Vec::new();
            for key in info.search.iter().filter(|k| cols.contains(k)) {
                terms.push(format!(
                    "CAST({} AS TEXT) {} :body.search",
                    quote(key)?,
                    if pg.is_some() { "ILIKE" } else { "LIKE" }
                ));
            }
            if !terms.is_empty() {
                input
                    .body
                    .insert("search".into(), json!(format!("%{search}%")));
                clauses.push(format!("({})", terms.join(" OR ")));
            }
        }
        if !clauses.is_empty() {
            sql.push_str(&format!(" WHERE {}", clauses.join(" AND ")));
        }
        let sql = crate::sql::Sql::new(&sql);
        let rows = if let Some(pg) = pg {
            pg.read(&sql, &input)?
        } else {
            crate::query_rows(db, &sql, &input)?
        };
        let count = rows.first().and_then(|r| r["n"].as_u64()).unwrap_or(0);
        let size = u64::from(info.limit.unwrap_or(20));
        let page = query
            .get("page")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(1)
            .clamp(1, 1_000_000);
        Ok(Some((page, count.div_ceil(size).max(1))))
    }
    pub(crate) fn infer_owner_scope(&mut self, name: &str) {
        self.tables
            .entry(name.to_owned())
            .or_default()
            .fields
            .insert("user_id".into(), Kind::Integer);
    }

    pub fn ensure_schema(&self, db: &mut Connection) -> Result<()> {
        let tx = db.transaction()?;
        for (name, table) in &self.tables {
            let quoted = quote(name)?;
            tx.execute(&format!("CREATE TABLE IF NOT EXISTS {quoted} (id INTEGER PRIMARY KEY, created_at TEXT DEFAULT CURRENT_TIMESTAMP)"), [])?;
            let known = columns(&tx, name)?;
            let mut fields = table.fields.clone();
            if let Some(form) = self.forms.get(name) {
                for (name, rule) in &form.fields {
                    match rule.input_type.as_str() {
                        "checkbox" => {
                            fields.insert(name.clone(), Kind::Integer);
                        }
                        "number" | "range" => {
                            fields.insert(name.clone(), Kind::Real);
                        }
                        _ => {
                            fields.entry(name.clone()).or_default();
                        }
                    }
                }
            }
            for (name, typ) in &fields {
                if !known.iter().any(|v| v.eq_ignore_ascii_case(name)) {
                    tx.execute(
                        &format!(
                            "ALTER TABLE {quoted} ADD COLUMN {} {}",
                            quote(name)?,
                            typ.sql()
                        ),
                        [],
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    #[cfg(test)]
    pub fn read(
        &self,
        db: &Connection,
        name: &str,
        query: &Fields,
        auth_table: Option<&str>,
    ) -> Result<Option<Vec<Value>>> {
        self.read_scoped(
            db,
            name,
            query,
            Access {
                auth_table,
                owner: None,
                admin: false,
            },
        )
    }

    pub fn read_scoped(
        &self,
        db: &Connection,
        name: &str,
        query: &Fields,
        access: Access<'_>,
    ) -> Result<Option<Vec<Value>>> {
        let Some(table) = self.tables.get(name) else {
            return Ok(None);
        };
        let cols = columns(db, name)?;
        let mut where_parts = Vec::new();
        let mut select = format!("SELECT * FROM {}", quote(name)?);
        let mut params = Vec::new();
        match scope_read(name, &cols, access) {
            Scope::Blocked => return Ok(None),
            Scope::Own(id) => {
                where_parts.push("user_id = ?".to_owned());
                params.push(SqlValue::Integer(id));
            }
            Scope::Public => {}
        }
        if let Some(search) = query.get("q").filter(|q| !q.is_empty()) {
            let search_cols = table
                .search
                .iter()
                .filter(|c| cols.contains(c))
                .map(|c| Ok(format!("{} LIKE ?", quote(c)?)))
                .collect::<Result<Vec<_>>>()?;
            if !search_cols.is_empty() {
                where_parts.push(format!("({})", search_cols.join(" OR ")));
                params.extend(std::iter::repeat_n(
                    SqlValue::Text(format!("%{search}%")),
                    search_cols.len(),
                ));
            }
        }
        if !where_parts.is_empty() {
            select.push_str(" WHERE ");
            select.push_str(&where_parts.join(" AND "));
        }
        if let Some(sort) = query.get("sort") {
            let (col, dir) = sort.split_once(':').unwrap_or((sort, "asc"));
            if cols.iter().any(|c| c == col)
                && (dir.eq_ignore_ascii_case("asc") || dir.eq_ignore_ascii_case("desc"))
            {
                let dir = if dir.eq_ignore_ascii_case("desc") {
                    "DESC"
                } else {
                    "ASC"
                };
                select.push_str(&format!(" ORDER BY {} {dir}", quote(col)?));
            }
        }
        if query.contains_key("page") || table.limit.is_some() {
            let size = i64::from(table.limit.unwrap_or(20));
            let page = query
                .get("page")
                .and_then(|p| p.parse::<i64>().ok())
                .unwrap_or(1)
                .clamp(1, 1_000_000);
            select.push_str(" LIMIT ? OFFSET ?");
            params.push(SqlValue::Integer(size));
            params.push(SqlValue::Integer((page - 1) * size));
        }
        let mut stmt = db.prepare(&select)?;
        Ok(Some(read_rows(&mut stmt, &params)?))
    }

    #[cfg(test)]
    pub fn handle(
        &self,
        db: &Connection,
        method: &str,
        path: &str,
        query: &Fields,
        body: &Data,
        auth_table: Option<&str>,
    ) -> Result<Option<Outcome>> {
        self.handle_scoped(
            db,
            method,
            path,
            query,
            body,
            Access {
                auth_table,
                owner: None,
                admin: false,
            },
        )
    }

    pub fn handle_scoped(
        &self,
        db: &Connection,
        method: &str,
        path: &str,
        query: &Fields,
        body: &Data,
        access: Access<'_>,
    ) -> Result<Option<Outcome>> {
        let Some(path) = path.strip_prefix("/api/") else {
            return Ok(None);
        };
        let (name, id) = match path.split_once('/') {
            Some((name, id)) if !id.is_empty() && !id.contains('/') => (name, Some(id)),
            Some(_) => return Ok(None),
            None => (path, None),
        };
        if !self.has_table(name) {
            return Ok(None);
        }
        if !matches!(
            (method, id),
            ("GET" | "POST", None) | ("GET" | "PUT" | "PATCH" | "DELETE", Some(_))
        ) {
            return Ok(None);
        }
        let cols = columns(db, name)?;
        let owner = match if method == "POST" {
            scope(name, &cols, access)
        } else {
            scope_read(name, &cols, access)
        } {
            Scope::Blocked => return Ok(Some(Outcome::json(401, json!({"error":"unauthorized"})))),
            Scope::Own(id) => Some(id),
            Scope::Public => None,
        };
        if method == "GET"
            && let Some(id) = id
        {
            let Some(id) = id.parse::<i64>().ok().filter(|id| *id > 0) else {
                return Ok(Some(Outcome::json(404, json!({"error":"not found"}))));
            };
            let mut sql = format!("SELECT * FROM {} WHERE id = ?", quote(name)?);
            let mut args = vec![SqlValue::Integer(id)];
            if let Some(owner) = owner {
                sql.push_str(" AND user_id = ?");
                args.push(SqlValue::Integer(owner));
            }
            let mut stmt = db.prepare(&sql)?;
            return Ok(Some(match read_rows(&mut stmt, &args)?.pop() {
                Some(row) => Outcome::json(200, row),
                None => Outcome::json(404, json!({"error":"not found"})),
            }));
        }
        if method == "GET" {
            return Ok(Some(Outcome::json(
                200,
                json!(
                    self.read_scoped(db, name, query, access)?
                        .unwrap_or_default()
                ),
            )));
        }
        let form = self.forms.get(name);
        if method != "DELETE"
            && let Some(form) = form
            && let Some(errors) = validate(form, body, method == "PATCH")?
        {
            return Ok(Some(Outcome::json(422, json!({"errors": errors}))));
        }

        let mut cols_body = Vec::new();
        let mut params = Vec::new();
        if method != "DELETE" {
            for (k, v) in body {
                if !identifier(k) || reserved(k) || !cols.contains(k) {
                    continue;
                }
                cols_body.push(quote(k)?);
                params.push(sql_value(v)?);
            }
            if method == "POST"
                && let Some(id) = owner
            {
                cols_body.push("user_id".to_owned());
                params.push(SqlValue::Integer(id));
            }
            if cols_body.is_empty() {
                return Ok(Some(Outcome::json(400, json!({"error":"empty body"}))));
            }
        }
        let mut where_row = "WHERE id = ?".to_owned();
        if let Some(id) = id {
            let Ok(id) = percent_encoding::percent_decode_str(id).decode_utf8() else {
                return Ok(Some(Outcome::json(404, json!({"error":"not found"}))));
            };
            params.push(SqlValue::Text(id.into_owned()));
            if let Some(owner) = owner {
                where_row.push_str(" AND user_id = ?");
                params.push(SqlValue::Integer(owner));
            }
        }
        let qt = quote(name)?;
        let (sql, event, status) = match method {
            "POST" => (
                format!(
                    "INSERT INTO {qt} ({}) VALUES ({}) RETURNING *",
                    cols_body.join(", "),
                    vec!["?"; params.len()].join(", ")
                ),
                "insert",
                201,
            ),
            "PUT" | "PATCH" => (
                format!(
                    "UPDATE {qt} SET {} {where_row} RETURNING *",
                    cols_body
                        .iter()
                        .map(|c| format!("{c} = ?"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                "update",
                200,
            ),
            "DELETE" => (
                format!("DELETE FROM {qt} {where_row} RETURNING *"),
                "delete",
                200,
            ),
            _ => unreachable!(),
        };
        let mut stmt = db.prepare(&sql)?;
        let row = match read_rows(&mut stmt, &params) {
            Ok(mut v) => v.pop(),
            Err(err)
                if err
                    .downcast_ref::<rusqlite::Error>()
                    .and_then(rusqlite::Error::sqlite_error_code)
                    == Some(rusqlite::ErrorCode::ConstraintViolation) =>
            {
                return Ok(Some(Outcome::json(
                    422,
                    json!({"error":"write did not meet the database constraints"}),
                )));
            }
            Err(err) => return Err(err),
        };
        let Some(row) = row else {
            return Ok(Some(Outcome::json(404, json!({"error":"not found"}))));
        };
        let mut out = Outcome::json(
            status,
            if method == "DELETE" {
                json!({"ok":true})
            } else {
                row.clone()
            },
        );
        out.change = Some(Change {
            table: name.to_owned(),
            event,
            row,
        });
        out.redirect = body
            .get("_redirect")
            .and_then(Value::as_str)
            .and_then(safe_path)
            .or_else(|| form.and_then(|f| f.redirect.clone()));
        out.flash = body
            .get("_flash")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty() && v.len() <= 512)
            .map(str::to_owned)
            .or_else(|| form.and_then(|f| f.flash.clone()));
        Ok(Some(out))
    }
}

fn columns(db: &Connection, name: &str) -> Result<Vec<String>> {
    let mut stmt = db.prepare(&format!("PRAGMA table_info({})", quote(name)?))?;
    let iter = stmt.query_map([], |row| row.get::<_, String>(1))?;
    Ok(iter.collect::<std::result::Result<Vec<_>, _>>()?)
}

fn scope(name: &str, cols: &[String], access: Access<'_>) -> Scope {
    if access
        .auth_table
        .is_some_and(|t| t.eq_ignore_ascii_case(name))
        || cols
            .iter()
            .any(|c| sensitive(c) && !c.eq_ignore_ascii_case("user_id"))
    {
        return Scope::Blocked;
    }
    if cols.iter().any(|c| c.eq_ignore_ascii_case("user_id")) {
        return match (access.auth_table, access.owner) {
            (Some(_), Some(id)) if id > 0 => Scope::Own(id),
            _ => Scope::Blocked,
        };
    }
    Scope::Public
}

// A verified administrator may see or manage scoped application rows. This
// never overrides the auth store or secret-column block.
fn scope_read(name: &str, cols: &[String], access: Access<'_>) -> Scope {
    match scope(name, cols, access) {
        Scope::Own(_) if access.admin => Scope::Public,
        other => other,
    }
}
#[cfg(test)]
pub(crate) fn is_restricted(
    db: &Connection,
    table: &str,
    auth_table: Option<&str>,
) -> Result<bool> {
    Ok(matches!(
        scope(
            table,
            &columns(db, table)?,
            Access {
                auth_table,
                owner: None,
                admin: false
            }
        ),
        Scope::Blocked
    ))
}

fn sql_value(v: &Value) -> Result<SqlValue> {
    Ok(match v {
        Value::Null => SqlValue::Null,
        Value::Bool(v) => SqlValue::Integer(i64::from(*v)),
        Value::String(v) => SqlValue::Text(v.clone()),
        Value::Number(v) if v.is_i64() => SqlValue::Integer(v.as_i64().unwrap()),
        Value::Number(v) if v.is_f64() => SqlValue::Real(v.as_f64().unwrap()),
        _ => return Err("CRUD values must be scalar, with numbers inside SQLite's range".into()),
    })
}

fn read_rows(stmt: &mut Statement<'_>, params: &[SqlValue]) -> Result<Vec<Value>> {
    let names: Vec<_> = stmt.column_names().into_iter().map(str::to_owned).collect();
    let mut rows = stmt.query(params_from_iter(params))?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let mut obj = Data::new();
        for (i, name) in names.iter().enumerate() {
            let v = match row.get_ref(i)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(v) => json!(v),
                ValueRef::Real(v) => json!(v),
                ValueRef::Text(v) => json!(std::str::from_utf8(v)?),
                ValueRef::Blob(_) => Value::Null,
            };
            obj.insert(name.clone(), v);
        }
        out.push(Value::Object(obj));
    }
    Ok(out)
}

fn pattern_matches(pattern: &str, literal: &str) -> Result<bool> {
    let compiled = regex::RegexBuilder::new(&format!(r"\A(?:{pattern})\z"))
        .size_limit(256 * 1024)
        .build();
    // The safe native subset does not interpret JavaScript regex extensions.
    Ok(compiled.is_ok_and(|re| re.is_match(literal)))
}

fn validate(form: &Form, body: &Data, partial: bool) -> Result<Option<Data>> {
    let mut errors = Data::new();
    for (field, rule) in &form.fields {
        let text = match body.get(field) {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(v)) => v.clone(),
            Some(v) => v.to_string(),
        };
        let len = text.encode_utf16().count();
        let msg = if text.is_empty() {
            (rule.required && !partial).then(|| "required".to_owned())
        } else if let Some(n) = rule.maxlength.filter(|n| len > *n) {
            Some(format!("too long (max {n})"))
        } else if let Some(n) = rule.minlength.filter(|n| len < *n) {
            Some(format!("too short (min {n})"))
        } else if rule.input_type == "email" && !EMAIL.is_match(&text) {
            Some("invalid email".to_owned())
        } else if rule.input_type == "url" && !URL.is_match(&text) {
            Some("invalid url".to_owned())
        } else {
            let number = if text.trim().is_empty() {
                Some(0.)
            } else {
                text.trim().parse::<f64>().ok().filter(|n| n.is_finite())
            };
            if rule.input_type == "number" && number.is_none() {
                Some("not a number".to_owned())
            } else if let Some((v, n)) = number.zip(rule.min).filter(|(v, n)| v < n) {
                let _ = v;
                Some(format!("below min ({n})"))
            } else if let Some((v, n)) = number.zip(rule.max).filter(|(v, n)| v > n) {
                let _ = v;
                Some(format!("above max ({n})"))
            } else if let Some(p) = &rule.pattern {
                (!pattern_matches(p, &text)?).then(|| "invalid format".to_owned())
            } else {
                None
            }
        };
        if let Some(msg) = msg {
            errors.insert(field.to_owned(), json!(msg));
        }
    }
    Ok((!errors.is_empty()).then_some(errors))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inferred_columns_fields_and_validated_crud() {
        let html = r#"
          <form action="/api/tasks" method="post" redirect="/tasks" flash="Saved">
            <input name="title" required minlength="2" maxlength="12" pattern="\w+">
            <input name="cost" type="number" min="1" max="10">
          </form>
          <template each="task in tasks"><p>{task.title}, {task.note}</p>
            <input bind:checked="task.done">
          </template>
          <spark-ssr table="tasks" search="title" limit="20" />
        "#;
        let mut cat = Catalog::default();
        cat.register_forms(html).unwrap();
        cat.register("tasks", html).unwrap();
        let mut db = Connection::open_in_memory().unwrap();
        cat.ensure_schema(&mut db).unwrap();
        let cols = columns(&db, "tasks").unwrap();
        assert!(
            cols.contains(&"note".into())
                && cols.contains(&"done".into())
                && cols.contains(&"cost".into())
        );
        assert_eq!(cols.len(), 6);
        let go = |method, path, body: Value| {
            cat.handle(
                &db,
                method,
                path,
                &Fields::new(),
                body.as_object().unwrap(),
                None,
            )
            .unwrap()
            .unwrap()
        };
        assert_eq!(
            go("POST", "/api/tasks", json!({})).body,
            json!({"errors":{"title":"required"}})
        );
        assert_eq!(
            go("POST", "/api/tasks", json!({"title":"a b"})).body,
            json!({"errors":{"title":"invalid format"}})
        );
        let created = go(
            "POST",
            "/api/tasks",
            json!({"title":"First","cost":5.2, "id":99, "_redirect":"//elsewhere"}),
        );
        assert_eq!(created.status, 201);
        assert_eq!(created.body["id"], 1);
        assert_eq!(created.change.unwrap().event, "insert");
        assert_eq!(created.redirect.as_deref(), Some("/tasks"));
        assert_eq!(created.flash.as_deref(), Some("Saved"));
        assert_eq!(
            go("PATCH", "/api/tasks/1", json!({"done":true})).body["done"],
            1
        );
        assert_eq!(go("GET", "/api/tasks", json!({})).body[0]["title"], "First");
        let query = Fields::from([("q".into(), "missing".into())]);
        assert!(
            cat.read(&db, "tasks", &query, None)
                .unwrap()
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            go("DELETE", "/api/tasks/1", json!({})).change.unwrap().row["id"],
            1
        );
        assert_eq!(go("DELETE", "/api/tasks/1", json!({})).status, 404);
    }

    #[test]
    fn identity_scopes_and_passwords_never_exposed_by_generic_crud() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE users (id INTEGER PRIMARY KEY, identity TEXT);
            CREATE TABLE hashes (id INTEGER PRIMARY KEY, PaSsWoRd_HaSh TEXT);
            CREATE TABLE secrets (id INTEGER PRIMARY KEY, password TEXT);
            CREATE TABLE private_tasks (id INTEGER PRIMARY KEY, user_id INTEGER);
            INSERT INTO hashes VALUES (1, 'secret');",
        )
        .unwrap();
        let mut cat = Catalog::default();
        for table in ["users", "hashes", "secrets", "private_tasks"] {
            cat.register(table, "").unwrap();
            assert!(is_restricted(&db, table, Some("users")).unwrap());
            assert!(
                cat.read(&db, table, &Fields::new(), Some("users"))
                    .unwrap()
                    .is_none()
            );
            for (method, suffix) in [("GET", ""), ("POST", ""), ("PATCH", "/1"), ("DELETE", "/1")] {
                let out = cat
                    .handle(
                        &db,
                        method,
                        &format!("/api/{table}{suffix}"),
                        &Fields::new(),
                        &Data::new(),
                        Some("users"),
                    )
                    .unwrap()
                    .unwrap();
                assert_eq!(out.status, 401);
                assert!(out.change.is_none());
            }
        }
    }
    #[test]
    fn verified_owners_only_see_and_mutate_their_rows() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE tasks (id INTEGER PRIMARY KEY, title TEXT, user_id INTEGER, is_admin INTEGER DEFAULT 0);
            INSERT INTO tasks (id, title, user_id) VALUES (1, 'owner 10', 10), (2, 'owner 20', 20);").unwrap();
        let mut cat = Catalog::default();
        cat.register("tasks", r#"<spark-ssr table="tasks" search="title" />"#)
            .unwrap();
        let call = |owner, method: &str, path: &str, body: Value| {
            cat.handle_scoped(
                &db,
                method,
                path,
                &Fields::new(),
                body.as_object().unwrap(),
                Access {
                    auth_table: Some("users"),
                    owner,
                    admin: false,
                },
            )
            .unwrap()
            .unwrap()
        };
        assert_eq!(call(None, "GET", "/api/tasks", json!({})).status, 401);
        assert_eq!(call(Some(0), "GET", "/api/tasks", json!({})).status, 401);
        for owner in [10, 20] {
            let rows = call(Some(owner), "GET", "/api/tasks", json!({})).body;
            assert_eq!(rows.as_array().unwrap().len(), 1);
            assert_eq!(rows[0]["user_id"], owner);
        }
        let got = cat
            .read_scoped(
                &db,
                "tasks",
                &Fields::from([("q".into(), "20".into())]),
                Access {
                    auth_table: Some("users"),
                    owner: Some(10),
                    admin: false,
                },
            )
            .unwrap()
            .unwrap();
        assert!(got.is_empty());
        let denied = call(Some(10), "PATCH", "/api/tasks/2", json!({"title":"no"}));
        assert_eq!(denied.status, 404);
        assert!(denied.change.is_none());
        assert_eq!(
            call(Some(10), "DELETE", "/api/tasks/2", json!({})).status,
            404
        );
        let inserted = call(
            Some(10),
            "POST",
            "/api/tasks",
            json!({"title":"safe","user_id":20,"is_admin":1}),
        );
        assert_eq!(inserted.status, 201);
        assert_eq!(inserted.body["user_id"], 10);
        assert_eq!(inserted.body["is_admin"], 0);
        assert_eq!(
            call(
                Some(20),
                "PATCH",
                "/api/tasks/2",
                json!({"title":"changed","user_id":10})
            )
            .body["user_id"],
            20
        );
        assert_eq!(
            call(Some(20), "DELETE", "/api/tasks/2", json!({})).status,
            200
        );
        assert_eq!(
            call(Some(10), "GET", "/api/tasks", json!({}))
                .body
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }
}

#[path = "crud_pg.rs"]
mod pg_support;
