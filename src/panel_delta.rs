//! Bounded, request-scoped history for optional live panel deltas. The HTML
//! snapshot remains authoritative; unsupported markup never gets diffed.
use regex::Regex;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::LazyLock,
    time::{SystemTime, UNIX_EPOCH},
};

static REGION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<(tbody|ul|ol)(\s+[^<>]*)>(.*?)</(?:tbody|ul|ol)\s*>"#).unwrap()
});
static ROW: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?is)<(tr|li)(\s+[^<>]*)>(.*?)</(?:tr|li)\s*>"#).unwrap());
static CELL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"(?i)<(?:th|td|span|div|p)\b[^<>]*\sdata-spark-cell(?:\s[^<>]*)?>([^<]*)</(?:th|td|span|div|p)\s*>"#
).unwrap()
});
static ATTR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\s(id|data-spark-key)="([A-Za-z0-9_.:-]{1,100})""#).unwrap());
static LIVE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\sdata-spark-live(?:\s|$)").unwrap());
static ENTITY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"&(?:amp|lt|gt|quot|apos|#[0-9]{1,7}|#[xX][0-9a-fA-F]{1,6});").unwrap()
});

const MAX_HISTORY: usize = 32;
const MAX_SNAPSHOT: usize = 256 * 1024;

#[derive(PartialEq, Eq)]
struct Row {
    key: String,
    html: String,
    shell: String,
    cells: Vec<String>,
}

#[derive(PartialEq, Eq)]
struct Region {
    id: String,
    rows: Vec<Row>,
}

struct Entry {
    scope: String,
    revision: String,
    regions: Vec<Region>,
}

pub(crate) struct History {
    epoch: String,
    next: u64,
    entries: VecDeque<Entry>,
}

pub(crate) struct Update {
    pub revision: String,
    pub patch: Option<String>,
}

fn attr<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    ATTR.captures_iter(text)
        .find(|a| &a[1] == key)
        .and_then(|a| a.get(2))
        .map(|a| a.as_str())
}

fn decoded(raw: &str) -> String {
    ENTITY
        .replace_all(raw, |m: &regex::Captures<'_>| {
            let name = &m[0][1..m[0].len() - 1];
            match name {
                "amp" => "&".into(),
                "lt" => "<".into(),
                "gt" => ">".into(),
                "quot" => "\"".into(),
                "apos" => "'".into(),
                _ => {
                    let number = name.strip_prefix('#').unwrap_or_default();
                    let n = if let Some(hex) = number.strip_prefix(['x', 'X']) {
                        u32::from_str_radix(hex, 16).ok()
                    } else {
                        number.parse().ok()
                    };
                    n.and_then(char::from_u32).unwrap_or('\u{fffd}').to_string()
                }
            }
        })
        .into_owned()
}

fn parse(html: &str) -> Option<Vec<Region>> {
    if html.len() > MAX_SNAPSHOT {
        return None;
    }
    let mut regions = Vec::new();
    let mut seen = BTreeSet::new();
    for region in REGION.captures_iter(html).filter(|m| LIVE.is_match(&m[2])) {
        let id = attr(&region[2], "id")?.to_owned();
        if !seen.insert(id.clone()) {
            return None;
        }
        let interior = &region[3];
        let mut rows = Vec::new();
        let mut keys = BTreeSet::new();
        let mut end = 0;
        for row in ROW.captures_iter(interior) {
            let tag = row.get(0)?;
            if !interior[end..tag.start()].trim().is_empty()
                || (&row[1]
                    != if region[1].eq_ignore_ascii_case("tbody") {
                        "tr"
                    } else {
                        "li"
                    })
            {
                return None;
            }
            let key = attr(&row[2], "data-spark-key")?.to_owned();
            if !keys.insert(key.clone()) {
                return None;
            }
            let mut shell = String::new();
            let mut cells = Vec::new();
            let mut cell_end = 0;
            for cell in CELL.captures_iter(tag.as_str()) {
                let group = cell.get(1)?;
                shell.push_str(&tag.as_str()[cell_end..group.start()]);
                cells.push(decoded(group.as_str()));
                cell_end = group.end();
            }
            shell.push_str(&tag.as_str()[cell_end..]);
            rows.push(Row {
                key,
                html: tag.as_str().to_owned(),
                shell,
                cells,
            });
            end = tag.end();
        }
        if !interior[end..].trim().is_empty() {
            return None;
        }
        regions.push(Region { id, rows });
    }
    // Fall back if there are other live markers, including nested/unsupported regions.
    (regions.len() == html.matches(" data-spark-live").count() && !regions.is_empty())
        .then_some(regions)
}

fn diff(old: &[Region], next: &[Region]) -> Option<Vec<Value>> {
    if old.iter().map(|r| &r.id).ne(next.iter().map(|r| &r.id)) {
        return None;
    }
    let mut result = Vec::new();
    for (past, current) in old.iter().zip(next) {
        let by_key: BTreeMap<_, _> = past.rows.iter().map(|r| (r.key.as_str(), r)).collect();
        let new_keys: BTreeSet<_> = current.rows.iter().map(|r| r.key.as_str()).collect();
        let remove: Vec<_> = past
            .rows
            .iter()
            .filter(|r| !new_keys.contains(r.key.as_str()))
            .map(|r| &r.key)
            .collect();
        let order = if past
            .rows
            .iter()
            .map(|r| &r.key)
            .ne(current.rows.iter().map(|r| &r.key))
        {
            Some(current.rows.iter().map(|r| &r.key).collect::<Vec<_>>())
        } else {
            None
        };
        let mut changed = Vec::new();
        for row in &current.rows {
            match by_key.get(row.key.as_str()) {
                Some(last) if last.html == row.html => {}
                Some(last) if last.shell == row.shell && last.cells.len() == row.cells.len() => {
                    let replacements: Vec<_> = last
                        .cells
                        .iter()
                        .zip(&row.cells)
                        .enumerate()
                        .filter_map(|(i, (old, value))| (old != value).then_some((i, value)))
                        .collect();
                    if !replacements.is_empty() {
                        changed.push(json!({"key": row.key, "cells": replacements}));
                    }
                }
                _ => changed.push(json!({"key": row.key, "html": row.html})),
            }
        }
        if !changed.is_empty() || !remove.is_empty() || order.is_some() {
            result.push(
                json!({"id": current.id, "replace": changed, "remove": remove, "order": order}),
            );
        }
    }
    Some(result)
}

impl History {
    pub fn new() -> Self {
        let epoch = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|t| t.as_nanos())
            .unwrap_or_default();
        Self {
            epoch: format!("{epoch:x}-{:x}", std::process::id()),
            next: 0,
            entries: VecDeque::new(),
        }
    }

    pub fn update(&mut self, scope: String, baseline: Option<&str>, html: &str) -> Option<Update> {
        let regions = parse(html)?;
        let cached = self
            .entries
            .iter()
            .rev()
            .find(|e| e.scope == scope && e.regions == regions);
        let revision = cached.map(|e| e.revision.clone()).unwrap_or_else(|| {
            self.next += 1;
            format!("{}-{:x}", self.epoch, self.next)
        });
        let patch = baseline.and_then(|known| {
            let old = self
                .entries
                .iter()
                .find(|e| e.scope == scope && e.revision == known)?;
            let regions = diff(&old.regions, &regions)?;
            let body = json!({"from": known, "revision": revision, "regions": regions}).to_string();
            (body.len() < html.len()).then_some(body)
        });
        if cached.is_none() {
            self.entries.push_back(Entry {
                scope,
                revision: revision.clone(),
                regions,
            });
            if self.entries.len() > MAX_HISTORY {
                self.entries.pop_front();
            }
        }
        Some(Update { revision, patch })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(rows: &str) -> String {
        format!(
            "<p>{}</p><ul id=\"list\" data-spark-live>{rows}</ul>",
            "padding ".repeat(100)
        )
    }

    #[test]
    fn cells_reorder_add_remove_and_do_not_use_cross_scope_baselines() {
        let mut history = History::new();
        let old = page(
            r#"<li data-spark-key="a"><span data-spark-cell>A</span></li><li data-spark-key="b"><span data-spark-cell>B</span></li><li data-spark-key="d"><span data-spark-cell>D</span></li>"#,
        );
        let new = page(
            r#"<li data-spark-key="b"><span data-spark-cell>B &amp; &lt;test&gt;</span></li><li data-spark-key="a"><span data-spark-cell>A</span></li><li data-spark-key="c"><span data-spark-cell>C</span></li>"#,
        );
        let baseline = history
            .update("example".into(), None, &old)
            .unwrap()
            .revision;
        let u = history
            .update("example".into(), Some(&baseline), &new)
            .unwrap();
        let v: Value = serde_json::from_str(&u.patch.unwrap()).unwrap();
        let r = &v["regions"][0];
        assert_eq!(r["order"], json!(["b", "a", "c"]));
        assert_eq!(r["remove"], json!(["d"]));
        assert_eq!(
            r["replace"][0],
            json!({"key":"b","cells":[[0,"B & <test>"]]})
        );
        assert_eq!(r["replace"][1]["key"], "c");
        assert!(r["replace"][1]["html"].as_str().unwrap().contains(">C</"));
        assert!(
            history
                .update("other user".into(), Some(&baseline), &new)
                .unwrap()
                .patch
                .is_none()
        );
        let restart = History::new()
            .update("example".into(), Some(&baseline), &new)
            .unwrap();
        assert!(restart.patch.is_none());
        for value in 0..MAX_HISTORY {
            history
                .update(
                    "another filter".into(),
                    None,
                    &page(&format!("<li data-spark-key=\"{value}\">X</li>")),
                )
                .unwrap();
        }
        assert!(
            history
                .update("example".into(), Some(&baseline), &new)
                .unwrap()
                .patch
                .is_none()
        );
    }
}
