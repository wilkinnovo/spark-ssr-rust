use crate::{Data, Result};
use regex::Regex;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Component, Path, PathBuf},
};
fn walk(path: &Path, depth: usize, visit: &mut impl FnMut(&Path) -> Result<()>) -> Result<()> {
    if depth >= 24 {
        return Err("asset/content directory exceeds nesting limit".into());
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if entry
            .file_name()
            .to_str()
            .is_none_or(|s| s.starts_with('.'))
        {
            continue;
        }
        if kind.is_dir() {
            walk(&entry.path(), depth + 1, visit)?;
        } else if kind.is_file() {
            visit(&entry.path())?;
        }
    }
    Ok(())
}

#[derive(Clone)]
pub struct Content {
    root: PathBuf,
    start: PathBuf,
    regex: Regex,
}

impl Content {
    pub fn new(root: &Path, pattern: &str) -> Result<Self> {
        let rel = pattern
            .strip_prefix("./")
            .ok_or("content paths must start with ./")?;
        if Path::new(rel)
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
            || rel.split('/').any(|p| p.starts_with('.'))
        {
            return Err("content source must be inside the app".into());
        }
        let root = root.canonicalize()?;
        let mut start = root.clone();
        for segment in rel.split('/') {
            if segment.contains(['*', '?']) {
                break;
            }
            start.push(segment);
        }
        if start == root {
            return Err("content glob requires an explicit starting directory".into());
        }
        if !start.is_dir()
            && let Some(parent) = start.parent()
        {
            start = parent.to_owned();
        }
        let mut expression = String::from("^");
        let mut chars = rel.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '*' if chars.peek() == Some(&'*') => {
                    chars.next();
                    expression.push_str(".*");
                }
                '*' => expression.push_str("[^/]*"),
                '?' => expression.push_str("[^/]"),
                c => expression.push_str(&regex::escape(&c.to_string())),
            }
        }
        expression.push('$');
        Ok(Self {
            root,
            start,
            regex: Regex::new(&expression)?,
        })
    }

    pub fn read(&self) -> Result<Value> {
        if !self.start.is_dir() {
            return Ok(json!([]));
        }
        let start = self.start.canonicalize()?;
        if !start.starts_with(&self.root) {
            return Err("content source escapes the app root".into());
        }
        let mut rows: Vec<Data> = Vec::new();
        let mut size = 0;
        walk(&start, 0, &mut |file| {
            let rel = file
                .strip_prefix(&self.root)?
                .to_str()
                .ok_or("invalid content path")?;
            if !self.regex.is_match(rel) {
                return Ok(());
            }
            let meta = file.metadata()?;
            size += meta.len();
            if size > 8 * 1024 * 1024 || rows.len() >= 1000 {
                return Err("content source exceeds safety limits".into());
            }
            let markdown = fs::read_to_string(file)?.replace("\r\n", "\n");
            let (attrs, body) = front_matter(&markdown);
            let mut row = Data::new();
            row.insert(
                "slug".into(),
                json!(
                    file.file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or_default()
                ),
            );
            row.insert("path".into(), json!(format!("/{rel}")));
            row.insert(
                "mtime".into(),
                json!(
                    meta.modified()?
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis() as u64
                ),
            );
            row.extend(attrs);
            row.insert("body".into(), json!(body));
            rows.push(row);
            Ok(())
        })?;
        rows.sort_by(|a, b| {
            if let (Some(ad), Some(bd)) = (
                a.get("date").and_then(Value::as_str),
                b.get("date").and_then(Value::as_str),
            ) {
                let ordered = bd.cmp(ad);
                if !ordered.is_eq() {
                    return ordered;
                }
            }
            a.get("slug")
                .and_then(Value::as_str)
                .cmp(&b.get("slug").and_then(Value::as_str))
        });
        Ok(json!(rows))
    }
}

fn front_matter(raw: &str) -> (Data, &str) {
    let Some((header, body)) = raw.strip_prefix("---\n").and_then(|r| {
        r.split_once("\n---\n")
            .or_else(|| r.strip_suffix("\n---").map(|h| (h, "")))
    }) else {
        return (Data::new(), raw);
    };
    let output = header
        .lines()
        .filter_map(|line| {
            let (key, value) = line.split_once(':')?;
            let key = key.trim();
            if key.is_empty()
                || !key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            {
                return None;
            }
            let val = value.trim().trim_matches(['\'', '"']);
            let value = match val {
                "true" => Value::Bool(true),
                "false" => Value::Bool(false),
                _ if val.parse::<i64>().is_ok() => json!(val.parse::<i64>().unwrap()),
                _ if val.parse::<f64>().ok().is_some_and(f64::is_finite) => {
                    json!(val.parse::<f64>().unwrap())
                }
                _ => json!(val),
            };
            Some((key.to_owned(), value))
        })
        .collect();
    (output, body)
}
