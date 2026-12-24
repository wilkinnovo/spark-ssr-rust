//! Prepared SQLite bindings for Spark SSR's :query.x, :body.x and :params.x.
use super::{Data, Result};
use rusqlite::{Statement, types::Value as SqlValue};
use serde_json::Value;
use std::collections::BTreeMap;

pub type Fields = BTreeMap<String, String>;

#[derive(Default)]
pub struct Input {
    pub path: String,
    pub method: String,
    pub query: Fields,
    pub headers: Fields,
    pub params: Fields,
    pub body: Data,
    pub file: Data,
    pub session_id: Option<i64>,
}

#[derive(Clone)]
pub struct Sql {
    pub text: String,
    pub pg_text: String,
    names: Vec<String>,
}

fn ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}
fn ident(b: u8) -> bool {
    ident_start(b) || b.is_ascii_digit()
}

impl Sql {
    pub fn new(source: &str) -> Self {
        let bytes = source.as_bytes();
        let mut text = Vec::new();
        let mut pg_text = Vec::new();
        let mut names = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            let start = i;
            let byte = bytes[i];
            i += 1;
            match byte {
                b'\'' | b'"' | b'`' => {
                    while i < bytes.len() {
                        if bytes[i] == byte {
                            i += 1;
                            if bytes.get(i) != Some(&byte) {
                                break;
                            }
                        }
                        i += 1;
                    }
                }
                b'[' => {
                    while i < bytes.len() {
                        i += 1;
                        if bytes[i - 1] == b']' {
                            break;
                        }
                    }
                }
                b'-' if bytes.get(i) == Some(&b'-') => {
                    while i < bytes.len() && bytes[i] != b'\n' {
                        i += 1;
                    }
                }
                b'/' if bytes.get(i) == Some(&b'*') => {
                    i += 1;
                    while i < bytes.len() {
                        if bytes.get(i..i + 2) == Some(b"*/") {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                b'$' => {
                    let mut next = i;
                    if bytes.get(next).is_some_and(|b| ident_start(*b)) {
                        while bytes.get(next).is_some_and(|b| ident(*b)) {
                            next += 1;
                        }
                    }
                    if bytes.get(next) == Some(&b'$') {
                        let delimiter = &source[start..=next];
                        i = source[next + 1..]
                            .find(delimiter)
                            .map_or(bytes.len(), |relative| {
                                next + 1 + relative + delimiter.len()
                            });
                    }
                }
                b':' if bytes.get(i) == Some(&b':') => i += 1,
                b':' if bytes.get(i).is_some_and(|b| ident_start(*b)) => {
                    while i < bytes.len() && ident(bytes[i]) {
                        i += 1;
                    }
                    if bytes.get(i) == Some(&b'.')
                        && bytes.get(i + 1).is_some_and(|b| ident_start(*b))
                    {
                        let header = &source[start + 1..i] == "header";
                        i += 2;
                        while i < bytes.len() && (ident(bytes[i]) || header && bytes[i] == b'-') {
                            i += 1;
                        }
                    }
                    names.push(source[start + 1..i].to_owned());
                    text.extend_from_slice(format!("?{}", names.len()).as_bytes());
                    pg_text
                        .extend_from_slice(format!("{}{}", char::from(36), names.len()).as_bytes());
                    continue;
                }
                _ => {}
            }
            text.extend_from_slice(&bytes[start..i]);
            pg_text.extend_from_slice(&bytes[start..i]);
        }
        Self {
            text: String::from_utf8(text).expect("only ASCII boundaries replaced"),
            pg_text: String::from_utf8(pg_text).expect("only ASCII boundaries replaced"),
            names,
        }
    }

    pub(crate) fn has_path_parameter(&self, params: &Fields) -> bool {
        self.names
            .iter()
            .any(|name| params.contains_key(name.strip_prefix("params.").unwrap_or(name)))
    }
    // Enumerate only an unambiguous path parameter lookup. Never remove
    // additional predicates or session filters to invent public results.
    pub(crate) fn sitemap_source(&self, param: &str) -> Option<(String, String)> {
        if self.names.len() != 1
            || self.names[0]
                .strip_prefix("params.")
                .unwrap_or(&self.names[0])
                != param
        {
            return None;
        }
        let re=regex::Regex::new(r"(?i)^\s*SELECT\s+[A-Za-z0-9_*,.\s]+\s+FROM\s+([A-Za-z_]\w*)\s+WHERE\s+([A-Za-z_]\w*)\s*=\s*\?1\s+LIMIT\s+1\s*;?\s*$").ok()?;
        let m = re.captures(&self.text)?;
        let table = &m[1];
        let col = &m[2];
        if !crate::identifier(table)
            || !crate::identifier(col)
            || table.starts_with("__spark_")
            || table.starts_with("sqlite_")
            || matches!(
                col.to_ascii_lowercase().as_str(),
                "password" | "password_hash" | "secret" | "token" | "user_id" | "email" | "api_key"
            )
        {
            return None;
        }
        Some((table.into(), col.into()))
    }
    pub fn param_count(&self) -> usize {
        self.names.len()
    }

    pub fn validate_scopes(&self) -> Result<()> {
        if self.names.iter().any(|p| {
            p.split_once('.').is_some_and(|(scope, field)| {
                !matches!(scope, "body" | "query" | "params" | "file" | "header")
                    && (scope, field) != ("session", "id")
            })
        }) {
            return Err("unsupported named SQL parameter scope".into());
        }
        Ok(())
    }

    pub fn validate(&self, stmt: &Statement<'_>, readonly: bool) -> Result<()> {
        self.validate_scopes()?;
        if stmt.readonly() != readonly || stmt.parameter_count() != self.names.len() {
            return Err("unsupported statement type or SQL parameter count".into());
        }
        Ok(())
    }

    pub(crate) fn accepts_files(&self, pending: &crate::uploads::Pending) -> bool {
        pending.fields().enumerate().all(|(i, field)| {
            self.names.iter().any(|n| {
                n == &format!("body.{field}")
                    || n == &format!("file.{field}")
                    || n.starts_with(&format!("file.field_{field}_"))
                    || i == 0
                        && matches!(
                            n.as_str(),
                            "file.url" | "file.original" | "file.size" | "file.type" | "file.name"
                        )
            })
        })
    }
    pub fn uses_upload(&self) -> bool {
        self.names.iter().any(|param| param.starts_with("file."))
    }

    pub fn values(&self, input: &Input) -> Result<Vec<SqlValue>> {
        self.names
            .iter()
            .map(|name| {
                let text =
                    |v: Option<&String>| v.cloned().map(SqlValue::Text).unwrap_or(SqlValue::Null);
                let Some((scope, key)) = name.split_once('.') else {
                    return Ok(text(
                        input.params.get(name).or_else(|| input.query.get(name)),
                    ));
                };
                Ok(match scope {
                    "query" => text(input.query.get(key)),
                    "header" => text(input.headers.get(&key.to_ascii_lowercase())),
                    "params" => text(input.params.get(key)),
                    "session" if key == "id" => {
                        input.session_id.map_or(SqlValue::Null, SqlValue::Integer)
                    }
                    "body" | "file" => match if scope == "file" {
                        input.file.get(key)
                    } else {
                        input.body.get(key)
                    } {
                        None | Some(Value::Null) => SqlValue::Null,
                        Some(Value::Bool(v)) => SqlValue::Integer(i64::from(*v)),
                        Some(Value::Number(v)) if v.is_i64() => {
                            SqlValue::Integer(v.as_i64().unwrap())
                        }
                        Some(Value::Number(v)) => {
                            SqlValue::Real(v.as_f64().ok_or("invalid number")?)
                        }
                        Some(Value::String(v)) => SqlValue::Text(v.clone()),
                        _ => return Err("SQL inputs must be scalar".into()),
                    },
                    _ => return Err("unsupported SQL parameter scope".into()),
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rewrites_parameters_without_changing_literal_or_comment_colons() {
        let sql =
            Sql::new("SELECT :body.name, 'x'' :body.x', :q, 'café', :params.id -- :body.ignored");
        assert_eq!(
            sql.text,
            "SELECT ?1, 'x'' :body.x', ?2, 'café', ?3 -- :body.ignored"
        );
        assert_eq!(sql.names, ["body.name", "q", "params.id"]);
    }

    #[test]
    fn session_id_is_never_bound_from_query_or_body() {
        let sql = Sql::new("SELECT :session.id");
        let mut input = Input::default();
        input.query.insert("session.id".into(), "1".into());
        input.body.insert("session.id".into(), 1.into());
        assert_eq!(sql.values(&input).unwrap(), [SqlValue::Null]);
        input.session_id = Some(42);
        assert_eq!(sql.values(&input).unwrap(), [SqlValue::Integer(42)]);
    }
}
