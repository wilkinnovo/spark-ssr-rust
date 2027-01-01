//! Local Spark HTML component imports. SSR inlines the component, while the
//! unmodified author template in the navigation payload mounts it in Spark.
use crate::{Data, Result};
use regex::{Captures, Regex};
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path, sync::LazyLock};

static TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"(?is)<!--.*?-->|<(script|style)\b[^>]*>.*?</(?:script|style)\s*>|<(/?)([a-z][\w:-]*)((?:[^>'"]|"[^"]*"|'[^']*')*)>"#
).unwrap()
});
static IMPORT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\simport\s*=").unwrap());

pub(crate) fn has_import(markup: &str) -> bool {
    IMPORT.is_match(markup)
}

static ATTR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"([a-zA-Z_:][\w:.-]*)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+)))?"#).unwrap()
});
static SLOT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?is)<slot\b([^>]*?)(?:\s*/>|>(.*?)</slot\s*>)"#).unwrap());
static LITERAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"(?m)^\s*(?:export\s+)?(?:let|const)\s+([A-Za-z_]\w*)\s*=\s*("(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|-?[0-9]+(?:\.[0-9]+)?|true|false|null)\s*;?\s*$"#
).unwrap()
});
static ENTITY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"&(?:#(?:[xX][0-9a-fA-F]+|[0-9]+)|amp|lt|gt|quot|apos);").unwrap()
});

#[derive(Default)]
pub(crate) struct Components {
    sources: BTreeMap<String, String>,
    prepared: BTreeMap<String, (String, Data)>,
}

impl Components {
    pub(crate) fn load(project: &Path) -> Result<Self> {
        fn visit(dir: &Path, prefix: &str, out: &mut BTreeMap<String, String>) -> Result<()> {
            for item in fs::read_dir(dir)? {
                let item = item?;
                let Some(name) = item.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                let entry_type = item.file_type()?;
                if entry_type.is_dir() && valid_segment(&name) {
                    visit(&item.path(), &format!("{prefix}{name}/"), out)?;
                } else if entry_type.is_file()
                    && let Some(base) = name.strip_suffix(".html").filter(|v| valid_segment(v))
                {
                    out.insert(format!("{prefix}{base}"), fs::read_to_string(item.path())?);
                }
            }
            Ok(())
        }
        let mut this = Self::default();
        let dir = project.join("components");
        match fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() => visit(&dir, "", &mut this.sources)?,
            Ok(_) => return Err("components/ must be a real directory".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        Ok(Self::from_sources(this.sources))
    }

    fn from_sources(sources: BTreeMap<String, String>) -> Self {
        let prepared = sources
            .iter()
            .map(|(name, source)| (name.clone(), prepare_component(source)))
            .collect();
        Self { sources, prepared }
    }

    pub(crate) fn style_css(&self) -> String {
        let mut css = String::new();
        let host = Regex::new(r":host\(([^)]+)\)").unwrap();
        for (name, source) in &self.sources {
            for tag in TAG.captures_iter(source).filter(|m| {
                m.get(1)
                    .is_some_and(|v| v.as_str().eq_ignore_ascii_case("style"))
            }) {
                let raw = tag[0]
                    .split_once('>')
                    .map_or("", |(_, s)| s)
                    .rsplit_once('<')
                    .map_or("", |(s, _)| s);
                let raw = host.replace_all(raw, ":scope$1").replace(":host", ":scope");
                css.push_str(&format!(
                    r#"@scope ([data-spark-component="{name}"]) {{ {raw} }}"#
                ));
            }
        }
        css
    }

    #[cfg(test)]
    pub(crate) fn get(&self, file: &str) -> Option<&str> {
        let key = file.strip_suffix(".html").unwrap_or(file);
        self.sources.get(key).map(String::as_str)
    }

    pub(crate) fn expand(
        &self,
        html: &str,
        render: impl Fn(&str, &Data) -> Result<String>,
    ) -> Result<String> {
        self.expand_inner(html, &render, 0)
    }

    fn expand_inner(
        &self,
        html: &str,
        render: &impl Fn(&str, &Data) -> Result<String>,
        depth: usize,
    ) -> Result<String> {
        if depth > 18 {
            return Err("component nesting limit reached (possible import cycle)".into());
        }
        if !has_import(html) {
            return Ok(html.to_owned());
        }
        let mut output = String::with_capacity(html.len());
        let mut cursor = 0;
        while let Some((start, end, open)) = next_tag(html, cursor) {
            output.push_str(&html[cursor..start]);
            cursor = end;
            let whole = &html[start..end];
            let Some((name, raw_attrs)) = open else {
                output.push_str(whole);
                continue;
            };
            // Most tags are ordinary rendered markup; avoid allocating every
            // attribute just to discover there is no component import.
            if !has_import(raw_attrs) {
                output.push_str(whole);
                continue;
            }
            let attrs = attributes(raw_attrs);
            let Some(spec) = attrs.iter().find(|a| a.0 == "import").map(|a| a.1.as_str()) else {
                output.push_str(whole);
                continue;
            };
            let Some(file) = spec
                .strip_prefix("/components/")
                .or_else(|| spec.strip_prefix("components/"))
            else {
                output.push_str(whole);
                continue;
            };
            let file = file.split(['?', '#']).next().unwrap_or_default();

            if is_void(name) {
                return Err(format!("component host {name} cannot be a void element").into());
            }
            let children = if whole.ends_with("/>") {
                ""
            } else {
                let (start, end) = matching_close(html, cursor, name)
                    .ok_or_else(|| format!("missing closing tag on component {file}"))?;
                let content = &html[cursor..start];
                cursor = end;
                content
            };
            let projected = split_slots(&self.expand_inner(children, render, depth + 1)?);
            let (template, defaults) = self
                .prepared
                .get(file.strip_suffix(".html").unwrap_or(file))
                .ok_or_else(|| format!("component not found: {file}"))?;
            let mut props = defaults.clone();
            output.push('<');
            output.push_str(name);
            output.push_str(&format!(r#" data-spark-component="{file}""#));
            for (key, escaped) in attrs {
                if key == "import" || key == "data-spark-component" {
                    continue;
                }
                if key == "class"
                    || key == "id"
                    || key.starts_with("data-")
                    || key.starts_with("aria-")
                    || key == "role"
                    || key == "slot"
                {
                    output.push_str(&format!(" {key}=\"{}\"", escaped.replace('"', "&quot;")));
                } else {
                    let decoded = unescape(&escaped);
                    let prop = match decoded.as_str() {
                        "∅" => Value::String(String::new()),
                        "" => Value::String(String::new()),
                        _ => serde_json::from_str(&decoded).unwrap_or(Value::String(decoded)),
                    };
                    props.insert(key, prop);
                }
            }
            output.push('>');
            let mut slots = Vec::new();
            let prepared = SLOT.replace_all(template, |s: &Captures<'_>| {
                let named = attributes(&s[1])
                    .into_iter()
                    .find(|a| a.0 == "name")
                    .map_or_else(String::new, |a| a.1);
                if let Some(content) = projected.get(&named).filter(|c| !c.trim().is_empty()) {
                    let marker = format!(
                        "<spark-internal-slot-{}></spark-internal-slot-{}>",
                        slots.len(),
                        slots.len()
                    );
                    slots.push((marker.clone(), content));
                    marker
                } else {
                    s.get(2).map_or("", |c| c.as_str()).to_owned()
                }
            });
            let rendered = render(&prepared, &props)?;
            let mut rendered = self.expand_inner(&rendered, render, depth + 1)?;
            for (marker, content) in slots {
                rendered = rendered.replace(&marker, content);
            }
            output.push_str(&rendered);
            output.push_str(&format!("</{name}>"));
        }
        output.push_str(&html[cursor..]);
        Ok(output)
    }
}

fn prepare_component(source: &str) -> (String, Data) {
    let mut props = Data::new();
    let mut template = String::new();
    let mut offset = 0;
    for raw in TAG.captures_iter(source).filter(|t| t.get(1).is_some()) {
        let span = raw.get(0).unwrap();
        template.push_str(&source[offset..span.start()]);
        if raw[1].eq_ignore_ascii_case("script") {
            let code = span.as_str().split_once('>').map_or("", |(_, s)| s);
            let code = code.rsplit_once('<').map_or(code, |(s, _)| s);
            for value in LITERAL.captures_iter(code) {
                let literal = &value[2];
                let parsed = if literal.starts_with('\'') {
                    Value::String(literal[1..literal.len() - 1].replace("\\'", "'"))
                } else if let Ok(value) = serde_json::from_str(literal) {
                    value
                } else {
                    continue;
                };
                props.insert(value[1].into(), parsed);
            }
        }
        // Spark applies scoped component styles on mount. The SSR
        // shell deliberately omits unscoped copies of those styles.
        offset = span.end();
    }
    template.push_str(&source[offset..]);
    (template, props)
}

fn valid_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

fn is_void(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

/// Return the next tag's byte range and, for an opening tag, its name and
/// raw attributes. The common ASCII case avoids capturing a whole serialized
/// component property with the regex engine. TAG remains authoritative for
/// raw text, comments, Unicode names and malformed input.
fn next_tag(html: &str, cursor: usize) -> Option<(usize, usize, Option<(&str, &str)>)> {
    let start = cursor + html[cursor..].find('<')?;
    let fallback = || {
        let tag = TAG.captures_at(html, start)?;
        let span = tag.get(0)?;
        let open = tag
            .get(3)
            .filter(|_| tag[2].is_empty())
            .map(|name| (name.as_str(), tag.get(4).unwrap().as_str()));
        Some((span.start(), span.end(), open))
    };
    let bytes = html.as_bytes();
    let closing = bytes.get(start + 1) == Some(&b'/');
    let first = start + 1 + usize::from(closing);
    if !bytes.get(first).is_some_and(u8::is_ascii_alphabetic) {
        return fallback();
    }
    let mut end = first + 1;
    while let Some(&c) = bytes.get(end) {
        if !c.is_ascii() {
            return fallback();
        }
        if !c.is_ascii_alphanumeric() && !matches!(c, b'_' | b':' | b'-') {
            break;
        }
        end += 1;
    }
    let name = &html[first..end];
    // TAG's word boundary can also match before a colon or dash.
    if !closing
        && ["script", "style"].iter().any(|s| {
            name.get(..s.len())
                .is_some_and(|p| p.eq_ignore_ascii_case(s))
        })
    {
        return fallback();
    }
    let mut quote = None;
    for (i, &byte) in bytes[end..].iter().enumerate() {
        match quote {
            Some(q) if q == byte => quote = None,
            None if matches!(byte, b'\'' | b'"') => quote = Some(byte),
            None if byte == b'>' => {
                let open = (!closing).then_some((name, &html[end..end + i]));
                return Some((start, end + i + 1, open));
            }
            _ => {}
        }
    }
    fallback()
}

fn matching_close(html: &str, after: usize, name: &str) -> Option<(usize, usize)> {
    let mut depth = 1usize;
    for tag in TAG.captures_iter(&html[after..]) {
        if tag
            .get(3)
            .is_none_or(|t| !t.as_str().eq_ignore_ascii_case(name))
        {
            continue;
        }
        let span = tag.get(0).unwrap();
        if &tag[2] == "/" {
            depth -= 1;
            if depth == 0 {
                return Some((after + span.start(), after + span.end()));
            }
        } else if !span.as_str().ends_with("/>") {
            depth += 1;
        }
    }
    None
}

fn attributes(attrs: &str) -> Vec<(String, String)> {
    ATTR.captures_iter(attrs)
        .map(|a| {
            (
                a[1].to_ascii_lowercase(),
                (2..=4)
                    .find_map(|i| a.get(i))
                    .map_or("true", |v| v.as_str())
                    .to_owned(),
            )
        })
        .collect()
}

fn split_slots(children: &str) -> BTreeMap<String, String> {
    let mut parts = BTreeMap::<String, String>::new();
    let mut cursor = 0;
    while let Some(tag) = TAG.captures_at(children, cursor) {
        let whole = tag.get(0).unwrap();
        if whole.start() != cursor {
            parts
                .entry(String::new())
                .or_default()
                .push_str(&children[cursor..whole.start()]);
        }
        cursor = whole.end();
        let Some(name) = tag.get(3).filter(|_| tag[2].is_empty()) else {
            parts
                .entry(String::new())
                .or_default()
                .push_str(whole.as_str());
            continue;
        };
        let name = name.as_str();
        let named = attributes(&tag[4])
            .into_iter()
            .find(|a| a.0 == "slot")
            .map_or_else(String::new, |a| a.1);
        if !is_void(name)
            && !whole.as_str().ends_with("/>")
            && let Some((_, end)) = matching_close(children, cursor, name)
        {
            cursor = end;
        }
        parts
            .entry(named)
            .or_default()
            .push_str(&children[whole.start()..cursor]);
    }
    if cursor != children.len() {
        parts
            .entry(String::new())
            .or_default()
            .push_str(&children[cursor..]);
    }
    parts
}

fn unescape(s: &str) -> String {
    ENTITY
        .replace_all(s, |c: &Captures<'_>| {
            let e = &c[0];
            match e {
                "&amp;" => "&".into(),
                "&lt;" => "<".into(),
                "&gt;" => ">".into(),
                "&quot;" => "\"".into(),
                "&apos;" => "'".into(),
                _ => {
                    let n = &e[2..e.len() - 1];
                    let v = n.strip_prefix(['x', 'X']).map_or_else(
                        || n.parse::<u32>().ok(),
                        |x| u32::from_str_radix(x, 16).ok(),
                    );
                    v.and_then(char::from_u32)
                        .map_or_else(|| e.to_owned(), |x| x.to_string())
                }
            }
        })
        .into_owned()
}

#[cfg(test)]
mod tests {
    fn test_render(source: &str, data: &crate::Data) -> crate::Result<String> {
        crate::template::Template::compile(source, &std::collections::BTreeMap::new())?
            .render(data)
            .map(|(html, _)| html.replace("&#32;", " "))
    }

    use super::*;

    #[test]
    fn component_tag_boundaries_match_full_pattern() {
        let mut samples = vec![
            r#"text<x-y attr='a>b' import="a"></x-y><p/>"#.to_owned(),
            r#"<script> "<span import='hidden'>" </script> tail <aside>"#.to_owned(),
            r#"<!-- <x import='ignored'> --><style-x><i></style><p>"#.to_owned(),
            r#"<x foo='broken><y>trailing < span <a title="✓">"#.to_owned(),
            r#"<tag:other x='>' more="<div>"><a𝟚><ſcript>ignored</script>"#.to_owned(),
            format!(
                "<div data-x=\"{}\">tail</div>",
                "&#123;&quot;λ&gt;".repeat(4096)
            ),
        ];
        for name in [
            "Div",
            "custom-name",
            "a_b:label",
            "aβ",
            "svg",
            "sCrIpT",
            "STYLE:host",
            "K",
            "3",
            "!",
        ] {
            for attrs in [
                "",
                "/",
                " id=1",
                " x='\"' y=\">\"",
                " x=\"",
                " with-é",
                "><x",
            ] {
                samples.push(format!("😎<<{name}{attrs}><a title='>'></{name}>end"));
            }
        }
        for html in samples {
            let mut cursor = 0;
            for tag in TAG.captures_iter(&html) {
                let m = tag.get(0).unwrap();
                let expected = tag
                    .get(3)
                    .filter(|_| tag[2].is_empty())
                    .map(|n| (n.as_str(), tag.get(4).unwrap().as_str()));
                assert_eq!(
                    next_tag(&html, cursor),
                    Some((m.start(), m.end(), expected))
                );
                cursor = m.end();
            }
            assert!(next_tag(&html, cursor).is_none());
        }
    }

    #[test]
    fn renders_props_and_slots_without_leaking_component_script() {
        let components = Components::from_sources(BTreeMap::from([(
            "card".into(),
            r#"
            <h2>{title}</h2><div><slot name="header"></slot><slot>default</slot></div>
            <script>export let title = "Empty";</script>
        "#
            .into(),
        )]));
        let markup = r#"<div import="/components/card" title="&lt;b&gt;"><div>Body</div><p slot="header">Header</p></div>"#;
        let result = components.expand(markup, test_render).unwrap();
        assert!(result.contains("<h2>&lt;b&gt;</h2>"));
        assert!(result.contains("<p slot=\"header\">Header</p><div>Body</div>"));
        assert!(!result.contains("export let"));
        assert!(components.get("../spark.json").is_none());
    }

    #[test]
    fn empty_props_are_strings_and_bare_props_are_boolean() {
        let components = Components::from_sources(BTreeMap::from([(
            "example".into(),
            "<p>{text === ''} {enabled === true}</p>".into(),
        )]));
        let result = components
            .expand(
                r#"<div import="/components/example" text="" enabled></div>"#,
                test_render,
            )
            .unwrap();
        assert!(result.contains("<p>true true</p>"), "{result}");
    }

    #[test]
    fn guards_import_cycles() {
        let components = Components::from_sources(BTreeMap::from([(
            "cycle".into(),
            r#"<div import="/components/cycle"></div>"#.into(),
        )]));
        let result = components.expand(r#"<div import="/components/cycle"></div>"#, test_render);
        assert!(result.unwrap_err().to_string().contains("nesting limit"));
    }
}
