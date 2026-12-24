//! Declarative JSON sources with fixed approved origins and encoded path/query values.
use crate::Result;
use regex::Regex;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use url::{Host, Position, Url};

#[derive(Debug)]
pub(crate) struct Missing(pub u16);
impl std::fmt::Display for Missing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "declared HTTP source returned {}", self.0)
    }
}
impl std::error::Error for Missing {}

pub(crate) struct Policy {
    origins: BTreeSet<String>,
    agent: ureq::Agent,
}

pub(crate) struct Source {
    prefix: String,
    suffix: String,
    origin: String,
    agent: ureq::Agent,
    cached: Mutex<BTreeMap<String, (Instant, Value)>>,
}

fn url(raw: &str) -> Result<Url> {
    let url = Url::parse(raw)?;
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return Err("HTTP source URLs cannot contain credentials or fragments".into());
    }
    match url.scheme() {
        "https" => {}
        "http" if matches!(url.host(), Some(Host::Ipv4(v)) if v.is_loopback()) => {}
        "http" if matches!(url.host(), Some(Host::Ipv6(v)) if v.is_loopback()) => {}
        _ => return Err("HTTP sources require HTTPS except literal loopback test origins".into()),
    }
    Ok(url)
}

impl Policy {
    pub fn from_config(value: &Value) -> Result<Self> {
        static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
        let mut origins = BTreeSet::new();
        if !value.is_null() {
            let configured = value
                .as_array()
                .ok_or("httpSources must be an array of exact origins")?;
            if configured.len() > 32 {
                return Err("too many HTTP origins".into());
            }
            for item in configured {
                let parsed = url(item.as_str().ok_or("httpSources origins must be strings")?)?;
                if parsed.path() != "/" || parsed.query().is_some() {
                    return Err("allowlist origins cannot contain paths or queries".into());
                }
                origins.insert(parsed.origin().ascii_serialization());
            }
        }
        let agent = AGENT
            .get_or_init(|| {
                let tls = ureq::tls::TlsConfig::builder()
                    .unversioned_rustls_crypto_provider(Arc::new(
                        rustls::crypto::aws_lc_rs::default_provider(),
                    ))
                    .build();
                ureq::Agent::config_builder()
                    .timeout_global(Some(Duration::from_secs(5)))
                    .max_redirects(0)
                    .max_redirects_will_error(true)
                    .tls_config(tls)
                    .build()
                    .into()
            })
            .clone();
        Ok(Self { origins, agent })
    }

    pub fn source(&self, raw: &str) -> Result<Source> {
        let url = url(raw)?;
        if !self.origins.contains(&url.origin().ascii_serialization()) {
            return Err("HTTP source origin is not listed in spark.json httpSources".into());
        }
        Ok(Source {
            prefix: url[..Position::BeforePath].to_owned(),
            suffix: url[Position::BeforePath..].to_owned(),
            origin: url.origin().ascii_serialization(),
            agent: self.agent.clone(),
            cached: Mutex::default(),
        })
    }
}

impl Source {
    pub fn get(&self, input: &crate::sql::Input) -> Result<Value> {
        self.get_with_limit(input, 1024 * 1024, true)
    }

    pub fn get_job(&self, input: &crate::sql::Input) -> Result<Value> {
        self.get_with_limit(input, 8 * 1024 * 1024, false)
    }

    fn get_with_limit(
        &self,
        input: &crate::sql::Input,
        max_bytes: u64,
        use_cache: bool,
    ) -> Result<Value> {
        static PARAM: OnceLock<Regex> = OnceLock::new();
        let re = PARAM.get_or_init(|| Regex::new(r":([A-Za-z_]\w*)(?:\.([A-Za-z_]\w*))?").unwrap());
        let mut suffix = String::new();
        let mut end = 0;
        for m in re.captures_iter(&self.suffix) {
            let span = m.get(0).unwrap();
            suffix.push_str(&self.suffix[end..span.start()]);
            end = span.end();
            let value = match m.get(2) {
                Some(name) => match &m[1] {
                    "params" => input.params.get(name.as_str()),
                    "query" => input.query.get(name.as_str()),
                    _ => return Err("HTTP URL sources may only use path or query fields".into()),
                },
                None => input.params.get(&m[1]).or_else(|| input.query.get(&m[1])),
            }
            .map(String::as_str)
            .unwrap_or("");
            if value.len() > if use_cache { 512 } else { 4096 }
                || value == "."
                || value == ".."
                || value.contains('/')
                || value.contains(char::from(92))
                || value.chars().any(char::is_control)
            {
                return Err("unsafe HTTP URL parameter".into());
            }
            suffix.push_str(
                &percent_encoding::utf8_percent_encode(value, percent_encoding::NON_ALPHANUMERIC)
                    .to_string(),
            );
        }
        suffix.push_str(&self.suffix[end..]);
        let target = url(&format!("{}{}", self.prefix, suffix))?;
        if target.origin().ascii_serialization() != self.origin {
            return Err("HTTP source origin changed".into());
        }
        let target = target.to_string();
        let mut cached = self
            .cached
            .lock()
            .map_err(|_| "HTTP source lock poisoned")?;
        cached.retain(|_, (loaded, _)| loaded.elapsed() < Duration::from_secs(10));
        if use_cache && let Some((_, value)) = cached.get(&target) {
            return Ok(value.clone());
        }
        let mut response = self
            .agent
            .get(&target)
            .header("Accept", "application/json")
            .header("User-Agent", "spark-ssr-html-rust")
            .call()
            .map_err(|error| -> Box<dyn std::error::Error + Send + Sync> {
                match error {
                    ureq::Error::StatusCode(code @ (404 | 410)) => Box::new(Missing(code)),
                    _ => "declared HTTP source failed".into(),
                }
            })?;
        if !response.status().is_success() {
            return Err("declared HTTP source did not return a successful status".into());
        }
        let mime = response
            .headers()
            .get("content-type")
            .and_then(|h| h.to_str().ok())
            .and_then(|m| m.split(';').next())
            .unwrap_or("");
        if mime != "application/json" && !mime.ends_with("+json") {
            return Err("declared HTTP source must return JSON".into());
        }
        let bytes = response
            .body_mut()
            .with_config()
            .limit(max_bytes)
            .read_to_vec()
            .map_err(|_| "declared HTTP source body exceeded its limits or failed")?;
        let value: Value = serde_json::from_slice(&bytes)?;
        if !use_cache {
            return Ok(value);
        }
        if cached.len() >= 16 {
            if let Some(old) = cached
                .iter()
                .min_by_key(|(_, v)| v.0)
                .map(|(k, _)| k.clone())
            {
                cached.remove(&old);
            }
        }
        cached.insert(target, (Instant::now(), value.clone()));
        Ok(value)
    }
}
