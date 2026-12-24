use crate::{
    Data, Result,
    expression::{Expr, scalar, truth},
};
use regex::Regex;
use serde_json::Value;
use std::{collections::BTreeMap, sync::LazyLock};

static CONTROL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)<!--.*?-->|<template\s+(each|if|unless|await)="([^"]+)"(?:\s+key="[A-Za-z_]\w*(?:\.[A-Za-z_]\w*)*")?(?:\s+status="(4[0-9]{2}|5[0-9]{2})")?\s*>|<template\s+else(?:\s+status="(4[0-9]{2}|5[0-9]{2})")?\s*>|</template>|<spark-include name="([a-z0-9-]+)"\s*/>"#).unwrap()
});
static FIELD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{([^{}\r\n]{1,512})\}").unwrap());
static PATH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_]\w*(?:\.[A-Za-z_]\w*)*$").unwrap());

static URL_ATTR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)\b(href|src|action|formaction|poster|xlink:href)\s*=\s*(?:"([^"]*)"|'([^']*)')"#,
    )
    .unwrap()
});
static URL_ENTITY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)&(#(?:x[0-9a-f]{1,6}|[0-9]{1,7});?|colon;|tab;|newline;)").unwrap()
});

fn permitted_url(raw: &str) -> bool {
    let decoded = URL_ENTITY.replace_all(raw, |capture: &regex::Captures<'_>| {
        let token = capture[1].trim_end_matches(';').to_ascii_lowercase();
        match token.as_str() {
            "colon" => ":".into(),
            "tab" => "\t".into(),
            "newline" => "\n".into(),
            _ => {
                let prefix = token.trim_start_matches('#');
                let number = if let Some(hex) = prefix.strip_prefix('x') {
                    u32::from_str_radix(hex, 16).ok()
                } else {
                    prefix.parse().ok()
                };
                number
                    .and_then(char::from_u32)
                    .unwrap_or('\u{fffd}')
                    .to_string()
            }
        }
    });
    let cleaned: String = decoded
        .trim()
        .chars()
        .filter(|c| !c.is_ascii_control())
        .collect();
    let before = cleaned.split(['/', '?', '#']).next().unwrap_or_default();
    match before.split_once(':') {
        Some((scheme, _)) => matches!(
            scheme.to_ascii_lowercase().as_str(),
            "http" | "https" | "mailto" | "tel"
        ),
        None => true,
    }
}

fn evaluate(input: &str, data: &Data, locals: &[(&str, &Value)]) -> Option<Value> {
    if PATH.is_match(input)
        && !matches!(input, "true" | "false" | "null")
        && let Some(value) = lookup(input, data, locals)
    {
        return Some(value.clone());
    }
    Expr::parse(input)
        .ok()
        .map(|e| e.eval(&|p| lookup(p, data, locals).cloned()))
}
fn raw_fields(input: &str, data: &Data, locals: &[(&str, &Value)]) -> String {
    FIELD
        .replace_all(input, |m: &regex::Captures<'_>| {
            evaluate(&m[1], data, locals)
                .map(|v| scalar(&v))
                .unwrap_or_else(|| m[0].to_owned())
        })
        .into_owned()
}

static BOUND_ATTR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\s:([a-z][a-z0-9-]*|aria-[a-z-]+|data-[a-z-]+)="([^"]*)""#).unwrap()
});
fn dynamic_attributes(input: &str, data: &Data, locals: &[(&str, &Value)]) -> String {
    BOUND_ATTR
        .replace_all(input, |m: &regex::Captures<'_>| {
            let name = m[1].to_ascii_lowercase();
            // State expressions are evaluated by the optional, framework-owned
            // runtime. Don't disable native form controls before JS runs.
            if m[2].contains("state.") && Expr::parse(&m[2]).is_ok() {
                let mut expression = String::new();
                escape(&mut expression, &m[2]);
                return format!(r#" data-spark-reactive data-spark-expr-{name}="{expression}""#);
            }

            let Some(v) = evaluate(&m[2], data, locals) else {
                return String::new();
            };
            if matches!(
                name.as_str(),
                "disabled"
                    | "checked"
                    | "selected"
                    | "hidden"
                    | "required"
                    | "multiple"
                    | "readonly"
                    | "open"
            ) {
                return if truth(&v) {
                    format!(" {name}")
                } else {
                    String::new()
                };
            }
            if !matches!(
                name.as_str(),
                "src"
                    | "href"
                    | "action"
                    | "formaction"
                    | "poster"
                    | "alt"
                    | "title"
                    | "value"
                    | "class"
                    | "id"
                    | "placeholder"
                    | "name"
                    | "type"
                    | "width"
                    | "height"
                    | "role"
                    | "tabindex"
            ) && !name.starts_with("aria-")
                && !name.starts_with("data-")
            {
                return String::new();
            }
            let raw = scalar(&v);
            let raw = if matches!(
                name.as_str(),
                "src" | "href" | "action" | "formaction" | "poster"
            ) && !permitted_url(&raw)
            {
                "#"
            } else {
                &raw
            };
            let mut escaped = String::new();
            escape(&mut escaped, raw);
            format!(" {name}=\"{escaped}\"")
        })
        .into_owned()
}

fn safe_bound_markup(input: &str, data: &Data, locals: &[(&str, &Value)]) -> String {
    URL_ATTR
        .replace_all(input, |capture: &regex::Captures<'_>| {
            let Some(value) = capture.get(2).or_else(|| capture.get(3)) else {
                return capture[0].to_owned();
            };
            if !FIELD.is_match(value.as_str())
                || permitted_url(&raw_fields(value.as_str(), data, locals))
            {
                capture[0].to_owned()
            } else {
                format!("{}=\"#\"", &capture[1])
            }
        })
        .into_owned()
}

// Compile the common case once. Dynamic URL and attribute binding uses the
// existing sanitizing pipeline, where substitutions can alter source offsets.
struct Text {
    source: String,
    fields: Option<Vec<CompiledField>>,
}

struct CompiledField {
    start: usize,
    end: usize,
    path: Option<String>,
    expr: Option<Expr>,
    component: bool,
}

impl Text {
    fn compile(source: &str) -> Self {
        let dynamic = BOUND_ATTR.is_match(source)
            || URL_ATTR.captures_iter(source).any(|m| {
                m.get(2)
                    .or_else(|| m.get(3))
                    .is_some_and(|v| FIELD.is_match(v.as_str()))
            });
        let fields = (!dynamic).then(|| {
            FIELD
                .captures_iter(source)
                .map(|cap| {
                    let m = cap.get(0).unwrap();
                    let input = &cap[1];
                    CompiledField {
                        start: m.start(),
                        end: m.end(),
                        path: (PATH.is_match(input) && !matches!(input, "true" | "false" | "null"))
                            .then(|| input.to_owned()),
                        expr: Expr::parse(input).ok(),
                        component: component_field(source, m.start(), m.end()),
                    }
                })
                .collect()
        });
        Self {
            source: source.into(),
            fields,
        }
    }

    fn render(&self, data: &Data, locals: &[(&str, &Value)], out: &mut String) {
        if let Some(fields) = &self.fields {
            let mut end = 0;
            for field in fields {
                out.push_str(&self.source[end..field.start]);
                if let Some(value) = field.path.as_deref().and_then(|p| lookup(p, data, locals)) {
                    write_value(out, value, field.component);
                } else if let Some(expr) = &field.expr {
                    write_value(
                        out,
                        &expr.eval(&|p| lookup(p, data, locals).cloned()),
                        field.component,
                    );
                } else {
                    out.push_str(&self.source[field.start..field.end]);
                }
                end = field.end;
            }
            out.push_str(&self.source[end..]);
            return;
        }
        let text = dynamic_attributes(&self.source, data, locals);
        let text = safe_bound_markup(&text, data, locals);
        let mut end = 0;
        for cap in FIELD.captures_iter(&text) {
            let m = cap.get(0).unwrap();
            out.push_str(&text[end..m.start()]);
            if let Some(value) = evaluate(&cap[1], data, locals) {
                write_value(out, &value, component_field(&text, m.start(), m.end()));
            } else {
                out.push_str(m.as_str());
            }
            end = m.end();
        }
        out.push_str(&text[end..]);
    }
}

fn component_field(text: &str, start: usize, end: usize) -> bool {
    text[..start].rfind('<').is_some_and(|tag| {
        text[..start].rfind('>').is_none_or(|close| close < tag)
            && text[end..]
                .find('>')
                .is_some_and(|close| crate::components::has_import(&text[tag..end + close]))
    })
}

fn write_value(out: &mut String, value: &Value, component: bool) {
    match value {
        Value::String(s) => escape(out, s),
        Value::Object(_) | Value::Array(_) if component => escape(out, &value.to_string()),
        _ => escape(out, &scalar(value)),
    }
}

enum Node {
    Text(Text),
    Each(String, String, Vec<Node>),
    Await(String, Vec<Node>),
    When(Condition, bool, Option<u16>, Vec<Node>),
}

#[derive(Clone)]
struct Condition(Expr);
impl Condition {
    fn parse(raw: &str) -> Result<Self> {
        Ok(Self(Expr::parse(raw)?))
    }
    fn check(&self, data: &Data, locals: &[(&str, &Value)]) -> bool {
        truth(&self.0.eval(&|p| lookup(p, data, locals).cloned()))
    }
}
pub struct Template(Vec<Node>);

impl Template {
    pub fn compile(input: &str, includes: &BTreeMap<String, String>) -> Result<Self> {
        static FORBIDDEN: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?i)<\s*script\b|\s+on[a-z]+\s*=|javascript\s*:").unwrap()
        });
        let forbidden = &*FORBIDDEN;
        if forbidden.is_match(input) || includes.values().any(|s| forbidden.is_match(s)) {
            return Err("HTML mode does not accept scripts or event handler attributes".into());
        }
        Ok(Self(parse(input, includes, &mut 0, false, 0)?))
    }

    /// Named roots read by the compiled render program. Keep both branches
    /// and loop aliases conservatively; interpolations inside imported props
    /// are ordinary Text nodes, and includes are already expanded in the AST.
    pub(crate) fn roots(&self) -> std::collections::BTreeSet<String> {
        fn path_root(path: &str, out: &mut std::collections::BTreeSet<String>) {
            if let Some(root) = path.split('.').next() {
                out.insert(root.to_owned());
            }
        }
        fn visit(nodes: &[Node], out: &mut std::collections::BTreeSet<String>) {
            for node in nodes {
                match node {
                    Node::Text(text) => {
                        if let Some(fields) = &text.fields {
                            for field in fields {
                                if let Some(path) = &field.path {
                                    path_root(path, out);
                                }
                                if let Some(expr) = &field.expr {
                                    expr.roots(out);
                                }
                            }
                        } else {
                            for cap in FIELD.captures_iter(&text.source) {
                                if let Ok(expr) = Expr::parse(&cap[1]) {
                                    expr.roots(out);
                                }
                            }
                            for cap in BOUND_ATTR.captures_iter(&text.source) {
                                if let Ok(expr) = Expr::parse(&cap[2]) {
                                    expr.roots(out);
                                }
                            }
                        }
                    }
                    Node::Each(_, source, body) | Node::Await(source, body) => {
                        path_root(source, out);
                        visit(body, out);
                    }
                    Node::When(condition, _, _, body) => {
                        condition.0.roots(out);
                        visit(body, out);
                    }
                }
            }
        }
        let mut out = std::collections::BTreeSet::new();
        visit(&self.0, &mut out);
        out
    }

    pub fn render(&self, data: &Data) -> Result<(String, Option<u16>)> {
        let mut output = String::new();
        let mut status = None;
        render(&self.0, data, &mut Vec::new(), &mut output, &mut status)?;
        Ok((output, status))
    }
}

fn parse(
    input: &str,
    includes: &BTreeMap<String, String>,
    cursor: &mut usize,
    nested: bool,
    depth: usize,
) -> Result<Vec<Node>> {
    if depth > 24 {
        return Err("template nesting or component recursion exceeded 24".into());
    }
    let mut out = Vec::new();
    while let Some(tag) = CONTROL.captures_at(input, *cursor) {
        let span = tag.get(0).unwrap();
        push_text(&mut out, &input[*cursor..span.start()])?;
        *cursor = span.end();
        if span.as_str().starts_with("<!--") {
            continue;
        }
        if span.as_str() == "</template>" {
            if nested {
                return Ok(out);
            }
            return Err("unexpected </template>".into());
        }
        if tag.get(1).is_none() && tag.get(5).is_none() {
            while matches!(out.last(), Some(Node::Text(s)) if s.source.trim().is_empty()) {
                out.pop();
            }
            let Some(Node::When(condition, true, _, _)) = out.last() else {
                return Err("else must follow an if at the same level".into());
            };
            let condition = condition.clone();
            let status = tag.get(4).map(|m| m.as_str().parse()).transpose()?;
            let child = parse(input, includes, cursor, true, depth + 1)?;
            out.push(Node::When(condition, false, status, child));
            continue;
        }
        if let Some(component) = tag.get(5) {
            let name = component.as_str();
            let source = includes
                .get(name)
                .ok_or_else(|| format!("missing component {name}"))?;
            out.extend(parse(source, includes, &mut 0, false, depth + 1)?);
            continue;
        }
        let kind = &tag[1];
        let body = &tag[2];
        let child = parse(input, includes, cursor, true, depth + 1)?;
        let status = tag.get(3).map(|m| m.as_str().parse()).transpose()?;
        if kind == "await" {
            if !PATH.is_match(body) || status.is_some() {
                return Err("await expects a named server data source".into());
            }
            out.push(Node::Await(body.to_owned(), child));
        } else if kind == "each" {
            let (alias, source) = body
                .split_once(" in ")
                .ok_or("each expects \"row in rows\"")?;
            if status.is_some()
                || !PATH.is_match(alias)
                || alias.contains('.')
                || !PATH.is_match(source)
            {
                return Err("invalid each binding".into());
            }
            out.push(Node::Each(alias.into(), source.into(), child));
        } else {
            out.push(Node::When(
                Condition::parse(body)?,
                kind == "if",
                status,
                child,
            ));
        }
    }
    if nested {
        return Err("missing </template>".into());
    }
    push_text(&mut out, &input[*cursor..])?;
    Ok(out)
}

fn push_text(out: &mut Vec<Node>, input: &str) -> Result<()> {
    if input.contains("<template")
        || input.contains("<spark-include")
        || input.contains("<spark-ssr")
    {
        return Err("unsupported HTML-mode template tag".into());
    }
    if !input.is_empty() {
        out.push(Node::Text(Text::compile(input)));
    }
    Ok(())
}

fn lookup<'a>(path: &str, global: &'a Data, locals: &[(&str, &'a Value)]) -> Option<&'a Value> {
    let mut names = path.split('.');
    let root = names.next()?;
    let value = locals
        .iter()
        .rev()
        .find(|(name, _)| *name == root)
        .map(|(_, v)| *v);
    let mut value = value.or_else(|| global.get(root))?;
    for key in names {
        value = value.get(key)?;
    }
    Some(value)
}

fn render<'a>(
    nodes: &'a [Node],
    data: &'a Data,
    locals: &mut Vec<(&'a str, &'a Value)>,
    out: &mut String,
    status: &mut Option<u16>,
) -> Result<()> {
    for node in nodes {
        match node {
            Node::Text(text) => text.render(data, locals, out),
            Node::Await(source, body) => {
                if lookup(source, data, locals).is_some_and(|value| !value.is_null()) {
                    render(body, data, locals, out, status)?;
                }
            }
            Node::Each(alias, source, body) => {
                if let Some(rows) = lookup(source, data, locals).and_then(Value::as_array) {
                    for row in rows {
                        locals.push((alias, row));
                        render(body, data, locals, out, status)?;
                        locals.pop();
                    }
                }
            }
            Node::When(condition, expected, code, body) => {
                if condition.check(data, locals) == *expected {
                    if let Some(code) = code {
                        *status = Some(*code);
                    }
                    render(body, data, locals, out, status)?;
                }
            }
        }
        if out.len() > 2 * 1024 * 1024 {
            return Err("render output exceeds 2 MiB".into());
        }
    }
    Ok(())
}

fn escape(out: &mut String, s: &str) {
    // Safe for text and quoted attributes. Escape separators as well so a
    // missing quote cannot introduce a second HTML attribute.
    for c in s.chars() {
        out.push_str(match c {
            '&' => "&amp;",
            '<' => "&lt;",
            '>' => "&gt;",
            '"' => "&quot;",
            '\'' => "&#39;",
            ' ' => "&#32;",
            '\t' => "&#9;",
            '\r' => "&#13;",
            '\n' => "&#10;",
            '=' => "&#61;",
            '\x60' => "&#96;",
            '{' => "&#123;",
            '}' => "&#125;",
            _ => {
                out.push(c);
                continue;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn nested_templates_escape_input_and_refuse_javascript() {
        let data = Data::from_iter([("rows".into(), json!([{"name":"<b>x</b>", "ok":true}]))]);
        let template = Template::compile(r#"<template each="r in rows"><template if="r.ok"><p>{r.name}</p></template></template>"#, &BTreeMap::new()).unwrap();
        assert_eq!(
            template.render(&data).unwrap().0,
            "<p>&lt;b&gt;x&lt;/b&gt;</p>"
        );
        assert!(Template::compile("<script>alert(1)</script>", &BTreeMap::new()).is_err());
    }
    #[test]
    fn literal_conditions_and_else_are_html_native() {
        let template = Template::compile(r#"<template if="posts.length > 0"><p>Posts exist</p></template>
        <template else status="404"><p>Empty</p></template><template if="!session"><p>Guest</p></template>"#, &BTreeMap::new()).unwrap();
        let data = Data::from_iter([("posts".into(), json!([]))]);
        assert_eq!(
            template.render(&data).unwrap(),
            ("<p>Empty</p><p>Guest</p>".into(), Some(404))
        );
        assert!(
            Template::compile(
                r#"<template if="window.eval()">never</template>"#,
                &BTreeMap::new()
            )
            .is_err()
        );
    }
    #[test]
    fn pure_dynamic_attributes_and_interpolation() {
        let template=Template::compile(r#"<template if="peer && peer.id === 2"><a :href="peer.url" :class="peer.id === 2 ? 'on' : 'off'">{peer.name + '!'}</a><input :value="peer.text" :disabled="peer.id === 2"></template>"#,&BTreeMap::new()).unwrap();
        let data = Data::from_iter([
            (
                "peer".into(),
                json!({"id":2,"url":"javascript:alert(1)","name":"Ada","text":"{secret}"}),
            ),
            ("secret".into(), json!("must not render")),
        ]);
        let (html, _) = template.render(&data).unwrap();
        assert_eq!(
            html,
            r##"<a href="#" class="on">Ada!</a><input value="&#123;secret&#125;" disabled>"##
        );
    }

    #[test]
    fn compiled_loop_values_match_sanitized_path_and_allow_readable_multiline_tags() {
        let template = Template::compile(
            r#"<template
                each="row in rows"
                key="row.id"
            ><p>{row.name} {row.price * 2} {row.name.length} {missing} {row.id}</p><article
                import="/components/card"
                row="{row}"></article><template
                if="row.show"
            >visible</template><template
                else
            >hidden</template></template>"#,
            &BTreeMap::new(),
        )
        .unwrap();
        let data = Data::from_iter([(
            "rows".into(),
            json!([
                {"id":1,"name":"<b>A</b>","price":3,"show":true},
                {"id":2,"name":"B","price":4,"show":false}
            ]),
        )]);
        let (html, _) = template.render(&data).unwrap();
        assert!(
            html.contains("<p>&lt;b&gt;A&lt;/b&gt; 6 8  1</p>"),
            "{html}"
        );
        assert!(html.contains("<p>B 8 1  2</p>"), "{html}");
        assert!(html.contains(r#"row="&#123;&quot;id&quot;:1"#), "{html}");
        assert!(
            html.contains(">visible") && html.contains(">hidden"),
            "{html}"
        );
    }

    #[test]
    fn bound_urls_cannot_activate_script_schemes() {
        let template = Template::compile(r#"<a href="{link}">test</a>"#, &BTreeMap::new()).unwrap();
        for value in [
            "javascript:alert(1)",
            "java\nscript:alert(1)",
            "jav&#x61;script&colon;x",
            "data:text/html,<b>bad</b>",
        ] {
            let data = Data::from_iter([("link".into(), json!(value))]);
            assert_eq!(
                template.render(&data).unwrap().0,
                r##"<a href="#">test</a>"##
            );
        }
        let data = Data::from_iter([("link".into(), json!("/safe/a?x=1&y=2"))]);
        assert!(
            template
                .render(&data)
                .unwrap()
                .0
                .contains("/safe/a?x&#61;1&amp;y&#61;2")
        );
    }
}
