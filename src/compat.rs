//! Compatibility helpers for native forms and filesystem SQL endpoints.
use crate::{Data, Result, sql::Sql};
use regex::Regex;
use std::{collections::BTreeMap, path::Path, sync::LazyLock};

pub(crate) fn local_redirect(path: &str) -> bool {
    path.starts_with('/')
        && !path.starts_with("//")
        && path.bytes().all(|b| b.is_ascii_graphic() && b != b'\\')
        && path
            .parse::<axum::http::Uri>()
            .is_ok_and(|u| u.scheme().is_none() && u.authority().is_none())
}

static FORM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?is)<form\b(?:[^>'"]|"[^"]*"|'[^']*')*>"#).unwrap());
static ATTR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(action|redirect|flash)\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap()
});

fn form_fields(markup: &str) -> String {
    FORM.replace_all(markup, |tag: &regex::Captures<'_>| {
        let attrs: BTreeMap<_, _> = ATTR
            .captures_iter(&tag[0])
            .map(|a| {
                (
                    a[1].to_ascii_lowercase(),
                    a.get(2).or_else(|| a.get(3)).unwrap().as_str(),
                )
            })
            .collect();
        let mut html = tag[0].to_owned();
        if !attrs.get("action").is_some_and(|a| a.starts_with("/api/")) {
            return html;
        }
        for (attribute, name) in [("redirect", "_redirect"), ("flash", "_flash")] {
            if let Some(value) = attrs.get(attribute)
                && (attribute != "redirect" || local_redirect(value))
                && value.len() <= 512
            {
                let value = value
                    .replace('"', "&quot;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;");
                html.push_str(&format!(
                    r#"<input type="hidden" name="{name}" value="{value}">"#
                ));
            }
        }
        html
    })
    .into_owned()
}

pub(crate) fn native_forms(markup: &str) -> String {
    static INPUT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?is)<(?:input|textarea|select)\b(?:[^>'"]|"[^"]*"|'[^']*')*>"#).unwrap()
    });
    static BIND: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"\bbind:(value|checked|group)="([A-Za-z_]\w*(?:\.[A-Za-z_]\w*)*)""#).unwrap()
    });
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\sname\s*=").unwrap());
    let html = form_fields(markup);
    INPUT
        .replace_all(&html, |m: &regex::Captures<'_>| {
            let tag = &m[0];
            let Some(b) = BIND.captures(tag) else {
                return tag.to_owned();
            };
            let path = &b[2];
            let name = path.rsplit('.').next().unwrap_or(path);
            let mut attrs = String::new();
            if !NAME.is_match(tag) {
                attrs.push_str(&format!(r#" name="{name}""#));
            }
            if !path.starts_with("state.") && path.contains('.') {
                if &b[1] == "value"
                    && tag.to_ascii_lowercase().starts_with("<input")
                    && !tag.contains(" value=")
                {
                    attrs.push_str(&format!(r#" :value="{path}""#));
                }
                if &b[1] == "checked" && !tag.contains(" checked") {
                    attrs.push_str(&format!(r#" :checked="{path}""#));
                }
            }
            let end = if tag.ends_with("/>") {
                tag.len() - 2
            } else {
                tag.len() - 1
            };
            format!("{}{attrs}{}", &tag[..end], &tag[end..])
        })
        .into_owned()
}

pub(crate) enum EndpointProgram {
    Sql(Sql),
    NativeRead(crate::native::DataFn),
    DbRead(crate::native::DbSourceFn),
    NativeWrite(crate::native::WriteFn),
    DbWrite(crate::native::DbActionFn),
}
pub(crate) struct Endpoint {
    pub program: EndpointProgram,
    pub one: bool,
    pub guard: Option<crate::table_declarations::Guard>,
    pub guard_page: Option<String>,
}

impl Endpoint {
    pub fn accepts_files(&self, pending: &crate::uploads::Pending) -> bool {
        match &self.program {
            EndpointProgram::Sql(s) => s.accepts_files(pending),
            EndpointProgram::NativeWrite(_) | EndpointProgram::DbWrite(_) => true,
            _ => false,
        }
    }
    pub fn requires_file(&self) -> bool {
        matches!(&self.program,EndpointProgram::Sql(s) if s.uses_upload())
    }
}
pub(crate) type Endpoints = BTreeMap<(String, String), Endpoint>;

#[derive(Clone, Copy)]
pub(crate) struct Backend<'a> {
    pub sqlite: &'a rusqlite::Connection,
    pub auth: bool,
    pub pg: Option<&'a crate::postgres_db::Pg>,
}

impl Backend<'_> {
    pub fn validate(&self, sql: &Sql, read: bool) -> Result<()> {
        if let Some(pg) = self.pg {
            pg.validate(sql, read)
        } else {
            let _guard = crate::guard_read(self.sqlite, self.auth && read);
            crate::check_sql(self.sqlite, sql, read)
        }
    }
}

pub(crate) fn filesystem_endpoints(
    root: &Path,
    backend: Backend<'_>,
    native: &crate::NativeRegistry,
) -> Result<Endpoints> {
    let dir = root.join("api");
    let mut listed = Vec::new();
    crate::files(&dir, &mut listed)?;
    let block = Regex::new(
        r"(?is)^\s*<spark-ssr>\s*(GET|POST|PUT|PATCH|DELETE)\s*(?:->|→)\s*(.+?)\s*</spark-ssr>\s*$",
    )?;
    let mut result = BTreeMap::new();
    for file in listed
        .into_iter()
        .filter(|p| p.extension().is_some_and(|ext| ext == "html"))
    {
        let rel = file.strip_prefix(&dir)?.with_extension("");
        let rel = rel.to_str().ok_or("invalid API path")?;
        let rel = rel.strip_suffix("/index").unwrap_or(rel);
        let path = format!("/api/{rel}");
        if rel.split('/').any(|part| {
            !part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_[]".contains(&b))
        }) {
            return Err("unsupported API route path".into());
        }
        let raw = crate::text_file(&file)?;
        let (raw, decl) = crate::table_declarations::read(&raw)?;
        let cap = block
            .captures(&raw)
            .ok_or_else(|| format!("{path}: expected a SQL endpoint in <spark-ssr>"))?;
        register_endpoint(
            &mut result,
            backend,
            &cap[1].to_ascii_uppercase(),
            &path,
            &cap[2],
            native,
        )?;
        if let Some(guard) = decl.guard {
            if guard.requires_data() {
                return Err("filesystem endpoint guards must use verified session; declare the data guard on its page".into());
            }
            result
                .get_mut(&(cap[1].to_ascii_uppercase(), path.clone()))
                .expect("registered endpoint")
                .guard = Some(guard);
        }
    }
    Ok(result)
}

pub(crate) fn register_endpoint(
    result: &mut Endpoints,
    backend: Backend<'_>,
    method: &str,
    path: &str,
    raw: &str,
    native: &crate::NativeRegistry,
) -> Result<()> {
    if matches!(path, "/api/login" | "/api/logout" | "/api/signup") {
        return Err("API path is reserved for auth".into());
    }
    let read = method == "GET";
    let program = if let Some(name) = raw.trim().strip_prefix("rust:") {
        if read {
            if let Some(run) = native.db_source(name) {
                EndpointProgram::DbRead(run)
            } else {
                EndpointProgram::NativeRead(
                    native
                        .source(name)
                        .ok_or("native API source not registered")?,
                )
            }
        } else {
            if let Some(run) = native.db_action(name) {
                EndpointProgram::DbWrite(run)
            } else {
                if backend.pg.is_some() {
                    return Err("native API write needs a portable DB action for PostgreSQL".into());
                }
                EndpointProgram::NativeWrite(
                    native
                        .action(name)
                        .ok_or("native API action not registered")?,
                )
            }
        }
    } else {
        if !read && !crate::writable(raw) {
            return Err(
                "SQL endpoints require SELECT or INSERT/UPDATE/DELETE according to HTTP method"
                    .into(),
            );
        }
        let sql = Sql::new(raw);
        backend.validate(&sql, read)?;
        EndpointProgram::Sql(sql)
    };
    let one = Regex::new(r"(?i)\bLIMIT\s+1\s*;?$")?.is_match(raw);
    if result
        .insert(
            (method.to_owned(), path.into()),
            Endpoint {
                program,
                one,
                guard: None,
                guard_page: None,
            },
        )
        .is_some()
    {
        return Err(format!("duplicate {method} endpoint {path}").into());
    }
    Ok(())
}

pub(crate) fn errors(outcome: &Value, body: Data) -> Data {
    let mut data = Data::new();
    data.insert(
        "errors".into(),
        outcome.get("errors").cloned().unwrap_or_default(),
    );
    data.insert(
        "values".into(),
        serde_json::json!(
            body.into_iter()
                .filter(|(key, _)| {
                    !matches!(
                        key.to_ascii_lowercase().as_str(),
                        "password"
                            | "password_hash"
                            | "token"
                            | "secret"
                            | "_method"
                            | "_redirect"
                            | "_flash"
                    )
                })
                .collect::<Data>()
        ),
    );
    data
}

use serde_json::Value;

// A standalone HTML page can opt into the same navigation runtime with
// a single <form navigate>. Its body is the outlet, scoped to that page.
pub(crate) fn standalone_navigation(
    root: &Path,
    page: &Path,
    markup: &str,
) -> Result<(String, Option<String>)> {
    static NAVIGATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\s(?:navigate)(?:\s|=|/?>)").unwrap()
    });
    static BODY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?is)(<body\b(?:[^>'"]|"[^"]*"|'[^']*')*>)(.*?)(</body\s*>)"#).unwrap()
    });
    if !FORM.find_iter(markup).any(|m| NAVIGATE.is_match(m.as_str())) {
        return Ok((markup.to_owned(), None));
    }
    let Some(body) = BODY.captures(markup) else {
        return Ok((markup.to_owned(), None));
    };
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    ("standalone", page.strip_prefix(root)?).hash(&mut hash);
    let content = format!(
        r#"{}<div data-spark-outlet tabindex="-1">{}</div>{}"#,
        &body[1], &body[2], &body[3]
    );
    let span = body.get(0).unwrap();
    let html = format!("{}{}{}", &markup[..span.start()], content, &markup[span.end()..]);
    Ok((html, Some(format!("{:x}", hash.finish()))))
}

pub(crate) fn layout_sources(
    root: &Path,
    page: &Path,
    source: &str,
) -> Result<(String, String, Option<String>)> {
    if source
        .trim_start()
        .to_ascii_lowercase()
        .starts_with("<!doctype html>")
    {
        return Ok((source.into(), String::new(), None));
    }
    let path = page.strip_prefix(root)?;
    let mut dirs = Vec::new();
    let mut dir = path.parent().unwrap_or(Path::new(""));
    loop {
        dirs.push(dir);
        let Some(parent) = dir.parent() else {
            break;
        };
        dir = parent;
    }
    let block = Regex::new(r"(?s)<spark-ssr>\s*(.*?)</spark-ssr>")?;
    let comments = Regex::new(r"(?s)<!--.*?-->")?;
    let mut markup = source.to_owned();
    let mut declarations = String::new();
    let mut layers = Vec::new();
    let mut opted_in = false;
    for relative in dirs {
        let layout = root.join(relative).join("_layout.html");
        if !layout.exists() {
            continue;
        }
        let raw = crate::text_file(&layout)?;
        let raw = comments.replace_all(&raw, "");
        for m in block.find_iter(&raw) {
            declarations.push_str(m.as_str());
            declarations.push('\n');
        }
        let raw = block.replace_all(&raw, "");
        let navigate = raw.contains("<slot navigate></slot>");
        let template = raw.replace("<slot navigate></slot>", "<slot></slot>");
        if template.matches("<slot></slot>").count() != 1 {
            return Err(format!("{} needs one default slot", layout.display()).into());
        }
        if navigate && !opted_in {
            markup = format!(r#"<div data-spark-outlet tabindex="-1">{markup}</div>"#);
            opted_in = true;
        }
        layers.push(relative.display().to_string());
        markup = template.replace("<slot></slot>", &markup);
    }
    let titles = Regex::new(r"(?is)<title\s*>([^<]*)</title\s*>")?;
    let page_title = titles.captures(source).map(|m| m[1].to_owned());
    if let Some(title) = page_title.as_ref() {
        markup = titles.replace_all(&markup, "").into_owned();
        if markup.contains("</head>") {
            markup = markup.replacen("</head>", &format!("<title>{title}</title></head>"), 1);
        }
    }
    if !markup
        .trim_start()
        .to_ascii_lowercase()
        .starts_with("<!doctype html>")
    {
        let title = page_title.as_deref().unwrap_or("Spark SSR");
        markup = format!(
            r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>{title}</title></head><body>{markup}</body></html>"#
        );
    }
    // Move predictable page SEO tags into the real document head so readers
    // and the navigation shell see the same metadata. No script is lifted.
    static META: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?is)<meta\b(?:[^>"']|"[^"]*"|'[^']*')*>|<link\b(?:[^>"']|"[^"]*"|'[^']*')*>"#,
        )
        .unwrap()
    });
    static META_KEY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r#"(?i)\b(name|property|rel)\s*=\s*["'](description|robots|canonical|og:[a-z0-9:_-]+|twitter:[a-z0-9:_-]+)["']"#
    ).unwrap()
    });
    let mut tags = BTreeMap::new();
    let remainder = META.replace_all(&markup, |capture: &regex::Captures<'_>| {
        let tag = &capture[0];
        if let Some(k) = META_KEY.captures(tag) {
            let key = k[2].to_ascii_lowercase();
            let canonical = key == "canonical";
            if (canonical && tag.to_ascii_lowercase().starts_with("<link"))
                || (!canonical && tag.to_ascii_lowercase().starts_with("<meta"))
            {
                tags.insert(key, tag.to_owned());
                return String::new();
            }
        }
        tag.to_owned()
    });
    let mark = tags.into_values().collect::<Vec<_>>().join("\n");
    markup = remainder.replacen("</head>", &format!("{mark}</head>"), 1);
    use std::hash::{DefaultHasher, Hash, Hasher};
    let layout = opted_in.then(|| {
        let mut hash = DefaultHasher::new();
        layers.hash(&mut hash);
        format!("{:x}", hash.finish())
    });
    Ok((markup, declarations, layout))
}

pub(crate) fn noindex(markup: &str) -> bool {
    static META: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<meta\b[^<>]*>").unwrap());
    static NAME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)\bname\s*=\s*["']robots["']"#).unwrap());
    static VALUE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)\bcontent\s*=\s*["']([^"']*)["']"#).unwrap());
    META.find_iter(markup).any(|tag| {
        NAME.is_match(tag.as_str())
            && VALUE.captures(tag.as_str()).is_some_and(|m| {
                m[1].contains('{')
                    || m[1].split([' ', ',']).any(|token| {
                        token.eq_ignore_ascii_case("noindex") || token.eq_ignore_ascii_case("none")
                    })
            })
    })
}

/// Derive social head tags from rendered page metadata, without overwriting
/// author-provided tags. Values are already HTML-escaped by the template.
pub(crate) fn derive_social_head(html: &str) -> String {
    let Some((head, _)) = html.split_once("</head>") else {
        return html.into();
    };
    static TITLE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?is)<title[^>]*>([^<]*)</title>").unwrap());
    static DESC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?is)<meta\s+name=["']description["']\s+content=(?:"([^"]*)"|'([^']*)')[^>]*>"#,
        )
        .unwrap()
    });
    let mut extra = String::new();
    let esc = |v: &str| {
        v.replace('"', "&quot;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    if !head.contains("og:title")
        && let Some(cap) = TITLE.captures(head)
    {
        extra.push_str(&format!(
            r#"<meta property="og:title" content="{}">"#,
            esc(&cap[1])
        ));
    }
    if !head.contains("og:description")
        && let Some(cap) = DESC.captures(head)
    {
        let value = cap.get(1).or_else(|| cap.get(2)).unwrap().as_str();
        extra.push_str(&format!(
            r#"<meta property="og:description" content="{}">"#,
            esc(value)
        ));
    }
    html.replacen("</head>", &format!("{extra}</head>"), 1)
}

pub(crate) fn list_controls(
    markup: &str,
    query: &crate::sql::Fields,
    pages: &BTreeMap<String, (u64, u64)>,
) -> String {
    static CONTROL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)<spark-(pager|search)(?:\s+for="([A-Za-z_]\w*)")?\s*/?>"#).unwrap()
    });
    fn escape_attr(s: &str) -> String {
        s.replace('&', "&amp;")
            .replace('"', "&quot;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }
    CONTROL.replace_all(markup,|m:&regex::Captures<'_>|{
        let name=m.get(2).map(|s|s.as_str()).or_else(||pages.keys().next().map(String::as_str));
        let Some((page,total))=name.and_then(|name|pages.get(name)) else{return String::new()};
        if &m[1]=="search" {
            let mut result=format!(r#"<form method="get" role="search"><label>Search <input type="search" name="q" value="{}"></label>"#,escape_attr(query.get("q").map(String::as_str).unwrap_or("")));
            for (k,v) in query.iter().filter(|(k,_)|!matches!(k.as_str(),"q"|"page")){
                result.push_str(&format!(r#"<input type="hidden" name="{}" value="{}">"#,escape_attr(k),escape_attr(v)));
            }
            result.push_str("<button>Search</button></form>");return result
        }
        let href=|n:u64|{
            let mut q=query.clone();q.insert("page".into(),n.to_string());
            let encoded=form_urlencoded::Serializer::new(String::new()).extend_pairs(q.iter()).finish();
            format!("?{}",escape_attr(&encoded))
        };
        let previous=if *page>1{format!(r#"<a rel="prev" href="{}">Previous</a>"#,href(page-1))}else{String::new()};
        let next=if *page<*total{format!(r#"<a rel="next" href="{}">Next</a>"#,href(page+1))}else{String::new()};
        format!(r#"<nav aria-label="Pagination">{previous}<span>Page {page} of {total}</span>{next}</nav>"#)
    }).into_owned()
}

pub(crate) fn render_flash(html: &str, message: Option<&str>) -> String {
    static MARK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)<spark-flash\s*(?:/\s*>|>\s*</spark-flash\s*>)").unwrap()
    });
    let Some(message) = message else {
        return MARK.replace_all(html, "").into_owned();
    };
    let escaped = message
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace(char::from(39), "&#39;");
    let alert = format!(r#"<p class="spark-flash" role="status">{escaped}</p>"#);
    if MARK.is_match(html) {
        return MARK
            .replace_all(html, |_: &regex::Captures<'_>| alert.clone())
            .into_owned();
    }
    // Explicit {flash} output should not be duplicated.
    if html.contains(&escaped) || html.contains(&escaped.replace(' ', "&#32;")) {
        return html.to_owned();
    }
    let body = Regex::new(r"(?i)<body\b[^>]*>").unwrap();
    body.replacen(html, 1, |m: &regex::Captures<'_>| {
        format!("{}{alert}", &m[0])
    })
    .into_owned()
}
