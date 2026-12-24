//! Typed, value-free API descriptions and generated optional TypeScript client.
use crate::{Data, Result, auth::Auth, postgres_db::Pg};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
#[derive(Clone)]
pub(crate) struct Shape {
    pub row: String,
    pub input: String,
    pub scoped: bool,
}
#[derive(Default)]
pub(crate) struct Models {
    pub tables: BTreeMap<String, Shape>,
    pub schemas: Data,
}
fn pascal(s: &str) -> String {
    let mut value = String::new();
    let mut start = true;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            value.push(if start { c.to_ascii_uppercase() } else { c });
            start = false
        } else {
            start = true
        }
    }
    if value.is_empty() || value.as_bytes()[0].is_ascii_digit() {
        value.insert_str(0, "T")
    }
    value
}
fn private(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "password"
            | "password_hash"
            | "passhash"
            | "secret"
            | "token"
            | "access_token"
            | "refresh_token"
            | "api_key"
    )
}
fn readonly(name: &str) -> bool {
    private(name)
        || matches!(
            name.to_ascii_lowercase().as_str(),
            "id" | "user_id"
                | "created"
                | "created_at"
                | "updated"
                | "updated_at"
                | "role"
                | "is_admin"
        )
}
fn kind(ty: &str) -> &'static str {
    let s = ty.to_ascii_lowercase();
    if s.contains("bool") {
        "boolean"
    } else if s.contains("int") {
        "integer"
    } else if ["real", "double", "numeric", "decimal", "float"]
        .iter()
        .any(|v| s.contains(v))
    {
        "number"
    } else {
        "string"
    }
}
impl Models {
    pub(crate) fn collect(
        db: &Connection,
        pg: Option<&Pg>,
        names: impl Iterator<Item = String>,
        auth: Option<&Auth>,
    ) -> Result<Self> {
        let mut result = Self::default();
        let mut used = BTreeSet::new();
        let mut names: BTreeSet<_> = names.collect();
        if let Some(a) = auth {
            names.insert(a.table().to_owned());
        }
        for table in names {
            let identity = auth.filter(|a| a.table() == table);
            let cols: Vec<(String, String)> = if let Some(pg) =
                pg.filter(|_| identity.is_none() || identity.is_some_and(Auth::native_pg))
            {
                let mut c = pg.connect()?;
                c.query("SELECT column_name,data_type FROM information_schema.columns WHERE table_schema=current_schema() AND table_name=$1 ORDER BY ordinal_position",&[&table])?.iter().map(|row|(row.get(0),row.get(1))).collect()
            } else {
                let mut stmt = db.prepare("SELECT name,type FROM pragma_table_info(?1)")?;
                stmt.query_map([&table], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<_>>()?
            };
            let scoped = identity.is_some() || cols.iter().any(|(n, _)| n == "user_id");
            // Match Catalog's secret-column block; don't document an unusable table.
            if identity.is_none() && cols.iter().any(|(n, _)| private(n)) {
                continue;
            }
            let mut row = pascal(&table);
            if row.ends_with('s') && row.len() > 1 {
                row.pop();
            }
            if row.len() > 64 {
                row.truncate(64)
            }
            let base = row.clone();
            let mut n = 2;
            while used.contains(&row) || used.contains(&format!("{row}Input")) {
                row = format!("{base}{n}");
                n += 1
            }
            let input = format!("{row}Input");
            used.insert(row.clone());
            used.insert(input.clone());
            let mut fields = Data::new();
            let mut writes = Data::new();
            for (name, ty) in cols {
                if private(&name) {
                    continue;
                }
                if let Some(a) = identity
                    && ![a.identity(), "id", "name", "role", "is_admin"].contains(&name.as_str())
                {
                    continue;
                }
                let field = json!({"type":[if identity.is_some()&&name=="is_admin"{"boolean"}else{kind(&ty)},"null"]});
                fields.insert(name.clone(), field.clone());
                if !readonly(&name) {
                    writes.insert(name, field);
                }
            }
            result.schemas.insert(
                row.clone(),
                json!({"type":"object","properties":fields,"additionalProperties":false}),
            );
            result.schemas.insert(
                input.clone(),
                json!({"type":"object","properties":writes,"additionalProperties":false}),
            );
            result.tables.insert(table, Shape { row, input, scoped });
        }
        Ok(result)
    }
}
fn ts(schema: &Value) -> String {
    if let Some(reference) = schema["$ref"].as_str() {
        return reference.rsplit('/').next().unwrap_or("unknown").into();
    }
    if schema["type"] == "array" {
        return format!("{}[]", ts(&schema["items"]));
    }
    if let Some(types) = schema["type"].as_array() {
        return types
            .iter()
            .map(|v| match v.as_str() {
                Some("integer" | "number") => "number",
                Some("string") => "string",
                Some("boolean") => "boolean",
                Some("null") => "null",
                _ => "unknown",
            })
            .collect::<Vec<_>>()
            .join(" | ");
    }
    match schema["type"].as_str() {
        Some("integer" | "number") => "number",
        Some("string") => "string",
        Some("boolean") => "boolean",
        Some("object") => "Record<string, unknown>",
        _ => "unknown",
    }
    .into()
}
pub(crate) fn client(doc: &Value) -> String {
    let mut out =
        "// Generated by Spark SSR HTML. Optional client for external API consumers.\n".to_owned();
    if let Some(schemas) = doc["components"]["schemas"].as_object() {
        for (name, schema) in schemas {
            out.push_str(&format!("export type {name} = {{\n"));
            if let Some(props) = schema["properties"].as_object() {
                for (p, v) in props {
                    out.push_str(&format!(
                        "  {}?: {};\n",
                        serde_json::to_string(p).unwrap(),
                        ts(v)
                    ));
                }
            }
            out.push_str("};\n");
        }
    }
    out.push_str("type TypedResponse<T> = Omit<Response, 'json'> & { json(): Promise<T> };\nexport function createClient(base = '') {\n  return {\n");
    let mut used = BTreeSet::new();
    if let Some(paths) = doc["paths"].as_object() {
        for (path, methods) in paths {
            if let Some(methods) = methods.as_object() {
                for (method, operation) in methods {
                    let mut name = format!("{method}{}", pascal(path));
                    let orig = name.clone();
                    let mut n = 2;
                    while !used.insert(name.clone()) {
                        name = format!("{orig}{n}");
                        n += 1;
                    }
                    let params = operation["parameters"]
                        .as_array()
                        .map(|v| {
                            v.iter()
                                .filter_map(|p| p["name"].as_str())
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    let body = operation["requestBody"]["content"]["application/json"]["schema"]
                        .as_object()
                        .is_some();
                    let body_type =
                        ts(&operation["requestBody"]["content"]["application/json"]["schema"]);
                    let status = if method == "post"
                        && operation["responses"]["201"]["content"].is_object()
                    {
                        "201"
                    } else {
                        "200"
                    };
                    let result = ts(
                        &operation["responses"][status]["content"]["application/json"]["schema"],
                    );
                    let mut signature = Vec::new();
                    if !params.is_empty() {
                        signature.push(format!(
                            "params: {{ {} }}",
                            params
                                .iter()
                                .map(|p| format!(
                                    "{}: string | number",
                                    serde_json::to_string(p).unwrap()
                                ))
                                .collect::<Vec<_>>()
                                .join("; ")
                        ))
                    }
                    if body {
                        signature.push(format!("body: {body_type}"))
                    }
                    signature.push("query?: Record<string, string | number>".into());
                    let path = serde_json::to_string(path).unwrap();
                    out.push_str(&format!("    async {name}({}): Promise<TypedResponse<{result}>> {{\n      let path = {path};\n",signature.join(", ")));
                    for p in params {
                        let p = serde_json::to_string(p).unwrap();
                        out.push_str(&format!("      path = path.replace('{{' + {p} + '}}', encodeURIComponent(String(params[{p}])));\n"));
                    }
                    out.push_str("      const search = new URLSearchParams(Object.entries(query || {}).map(([k,v]) => [k,String(v)]));\n      const suffix = search.size ? '?' + search.toString() : '';\n");
                    let body_cfg = if body {
                        ", headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body)"
                    } else {
                        ""
                    };
                    out.push_str(&format!("      return await fetch(base + path + suffix, {{ method: '{}', credentials: 'same-origin'{body_cfg} }}) as TypedResponse<{result}>;\n    }},\n",method.to_ascii_uppercase()));
                }
            }
        }
    }
    out.push_str("  };\n}\n");
    out
}
