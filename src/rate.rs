//! Local process fixed-window request policy. Never trusts client IP headers.
use crate::{Result, auth::User};
use regex::Regex;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    sync::Mutex,
    time::{Duration, Instant},
};
#[derive(Clone)]
struct Rule {
    max: u64,
    window: Duration,
    key: String,
}
impl Default for Rule {
    fn default() -> Self {
        Self {
            max: 0,
            window: Duration::from_secs(60),
            key: "ip".into(),
        }
    }
}
fn window(v: &Value) -> Result<Duration> {
    let ms = if let Some(n) = v.as_u64() {
        n
    } else {
        let s = v
            .as_str()
            .ok_or("rate window must be milliseconds or N[s/m/h/d]")?;
        if !s
            .as_bytes()
            .last()
            .is_some_and(|b| matches!(b, b's' | b'm' | b'h' | b'd'))
        {
            return Err("invalid rate window".into());
        }
        let (n, u) = s.split_at(s.len() - 1);
        n.trim()
            .parse::<u64>()?
            .checked_mul(match u {
                "s" => 1000,
                "m" => 60000,
                "h" => 3600000,
                "d" => 86400000,
                _ => return Err("invalid rate window".into()),
            })
            .ok_or("rate window too large")?
    };
    if !(1000..=86400000).contains(&ms) {
        return Err("rate window must be between one second and one day".into());
    }
    Ok(Duration::from_millis(ms))
}
fn merge(mut rule: Rule, v: &Value) -> Result<Rule> {
    if v.is_null() {
        return Ok(rule);
    }
    if v == &Value::Bool(false) {
        rule.max = 0;
        return Ok(rule);
    }
    if let Some(n) = v.as_u64() {
        rule.max = n;
        return Ok(rule);
    }
    let map = v.as_object().ok_or("invalid rate rule")?;
    if let Some(n) = map.get("max") {
        rule.max = n.as_u64().ok_or("rate max must be nonnegative")?;
    }
    if let Some(w) = map.get("window") {
        rule.window = window(w)?
    }
    if let Some(k) = map.get("key") {
        rule.key = k
            .as_str()
            .filter(|k| matches!(*k, "ip" | "session" | "ip+path"))
            .ok_or("unsupported rate key (no untrusted proxy or header keys)")?
            .to_owned()
    }
    Ok(rule)
}
pub(crate) struct Limiter {
    config: Value,
    global: Rule,
    routes: Vec<(String, Regex, String, Value)>,
    inline: BTreeMap<String, Value>,
    buckets: Mutex<BTreeMap<String, (Instant, u64)>>,
}
impl Limiter {
    pub(crate) fn new(config: &Value, inline: BTreeMap<String, Value>) -> Result<Option<Self>> {
        if (config.is_null() || config == &Value::Bool(false)) && inline.is_empty() {
            return Ok(None);
        }
        let global = if config == &Value::Bool(true) {
            Rule {
                max: 120,
                ..Default::default()
            }
        } else {
            merge(Rule::default(), config)?
        };
        let mut routes = Vec::new();
        if let Some(map) = config["routes"].as_object() {
            for (k, v) in map {
                let (method, path) = k.split_once(' ').ok_or("rate route expects METHOD /path")?;
                if !path.starts_with('/')
                    || !matches!(
                        method,
                        "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "*"
                    )
                {
                    return Err("invalid rate route".into());
                }
                merge(global.clone(), v)?;
                let pattern =
                    Regex::new(&format!("^{}$", regex::escape(path).replace("\\*", ".*")))?;
                routes.push((method.into(), pattern, k.clone(), v.clone()));
            }
        }
        routes.sort_by_key(|(_, _, k, _)| k.contains('*'));
        for name in ["methods", "roles", "tables"] {
            if let Some(map) = config[name].as_object() {
                for v in map.values() {
                    merge(global.clone(), v)?;
                    if let Some(methods) = v["methods"].as_object() {
                        for rule in methods.values() {
                            merge(global.clone(), rule)?;
                        }
                    }
                }
            }
        }
        for v in inline.values() {
            merge(global.clone(), v)?;
        }
        Ok(Some(Self {
            config: config.clone(),
            global,
            routes,
            inline,
            buckets: Mutex::default(),
        }))
    }
    pub(crate) fn inline(raw: &str) -> Result<Value> {
        let (n, d) = raw.split_once('/').ok_or("rate expects N/window")?;
        let n = n.trim().parse::<u64>()?;
        let v = serde_json::json!({"max":n,"window":d.trim()});
        merge(Rule::default(), &v)?;
        Ok(v)
    }
    pub(crate) fn check(
        &self,
        method: &str,
        path: &str,
        user: Option<&User>,
    ) -> Result<Option<u64>> {
        let role = user
            .map(|u| {
                if u.is_admin() {
                    "admin"
                } else {
                    u.profile["role"].as_str().unwrap_or("user")
                }
            })
            .unwrap_or("anon");
        let mut rule = self.global.clone();
        let mut policy = "global".to_owned();
        for (kind, v) in [
            ("method", &self.config["methods"][method]),
            ("role", &self.config["roles"][role]),
        ] {
            if !v.is_null() {
                rule = merge(rule, v)?;
                policy = format!("{kind}:{method}:{role}");
            }
        }
        if let Some(table) = path.strip_prefix("/api/").and_then(|s| s.split('/').next()) {
            let v = &self.config["tables"][table];
            if !v.is_null() {
                rule = merge(rule, v)?;
                rule = merge(rule, &v["methods"][method])?;
                policy = format!("table:{table}:{method}");
            }
        }
        if let Some((base, v)) = self
            .inline
            .iter()
            .filter(|(base, _)| {
                path == base.as_str()
                    || path
                        .strip_prefix(base.as_str())
                        .is_some_and(|s| s.starts_with('/'))
            })
            .max_by_key(|(base, _)| base.len())
        {
            rule = merge(rule, v)?;
            policy = format!("inline:{base}:{method}");
        }
        if let Some((_, _, k, v)) = self
            .routes
            .iter()
            .find(|(m, p, _, _)| (m == "*" || m == method) && p.is_match(path))
        {
            rule = merge(rule, v)?;
            policy = format!("route:{k}");
        }
        if rule.max == 0 {
            return Ok(None);
        }
        let who = match rule.key.as_str() {
            "session" => user
                .and_then(|u| u.profile["id"].as_i64())
                .map(|id| format!("session:{id}"))
                .unwrap_or("loopback".into()),
            "ip+path" => format!("loopback:{path}"),
            _ => "loopback".into(),
        };
        let now = Instant::now();
        let mut buckets = self
            .buckets
            .lock()
            .map_err(|_| "rate limiter lock poisoned")?;
        if buckets.len() >= 10000 {
            buckets.retain(|_, (until, _)| *until > now);
        }
        let key = format!("{who}|{method}|{policy}");
        if buckets.len() >= 10000 && !buckets.contains_key(&key) {
            return Ok(Some(rule.window.as_secs().max(1)));
        }
        let (until, count) = buckets.entry(key).or_insert((now + rule.window, 0));
        if *until <= now {
            *until = now + rule.window;
            *count = 0
        }
        *count = count.saturating_add(1);
        Ok((*count > rule.max).then(|| (*until - now).as_secs().saturating_add(1)))
    }
}
