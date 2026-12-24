//! Public, explicitly configured browser-side numeric WebSocket projections.
//! No server credentials, scripts, arbitrary JS, or HTML from remote streams.
use crate::Result;
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Default)]
pub(crate) struct Streams {
    pub config: Vec<Value>,
    pub origins: BTreeSet<String>,
}
fn path(value: &Value) -> bool {
    value.as_str().is_some_and(|s| {
        s.len() <= 128
            && !s.is_empty()
            && s.split('.').all(|part| {
                !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            })
    })
}
impl Streams {
    pub fn parse(value: &Value) -> Result<Self> {
        if value.is_null() {
            return Ok(Self::default());
        }
        let configs = value
            .as_array()
            .filter(|v| v.len() <= 4)
            .ok_or("browserStreams must be an array of at most four public streams")?;
        let mut origins = BTreeSet::new();
        for config in configs {
            let object = config
                .as_object()
                .ok_or("browser stream must be an object")?;
            if object.keys().any(|key| {
                !matches!(
                    key.as_str(),
                    "url"
                        | "subscribe"
                        | "match"
                        | "key"
                        | "stripSuffix"
                        | "price"
                        | "open"
                        | "time"
                        | "timeFormat"
                        | "quote"
                        | "referenceRates"
                        | "convertWith"
                        | "channel"
                        | "absoluteChange"
                )
            }) {
                return Err("unknown browserStreams field".into());
            }
            let endpoint = url::Url::parse(config["url"].as_str().ok_or("stream URL required")?)?;
            let local = matches!(
                endpoint.host_str(),
                Some("localhost" | "127.0.0.1" | "[::1]")
            );
            if (endpoint.scheme() != "wss" && !(endpoint.scheme() == "ws" && local))
                || !endpoint.username().is_empty()
                || endpoint.password().is_some()
                || endpoint.fragment().is_some()
                || endpoint.host_str().is_none()
                || endpoint.query().is_some()
            {
                return Err("stream requires a public wss URL (ws only for loopback tests), without credentials or query".into());
            }
            origins.insert(endpoint.origin().ascii_serialization());
            let channel = config["channel"].as_object();
            if !path(&config["price"])
                || (!path(&config["open"]) && !path(&config["absoluteChange"]))
                || (config["timeFormat"] != "received" && !path(&config["time"]))
                || (channel.is_none() && !path(&config["key"]))
            {
                return Err("stream price, open/change, time and key must be JSON paths".into());
            }
            if !matches!(
                config["timeFormat"].as_str(),
                Some("iso" | "milliseconds" | "received")
            ) || !matches!(config["quote"].as_str(), Some("USD" | "USDT"))
                || !config["stripSuffix"]
                    .as_str()
                    .is_some_and(|s| s.len() <= 16 && !s.chars().any(char::is_control))
                || !config["subscribe"].is_object()
                || config["subscribe"].to_string().len() > 4096
            {
                return Err("invalid stream format, quote, suffix or public subscription".into());
            }
            let symbol = |s: &str| {
                (2..=20).contains(&s.len())
                    && s.bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            };
            if !config["referenceRates"].is_null()
                && !config["referenceRates"].as_object().is_some_and(|m| {
                    m.len() <= 4
                        && m.iter().all(|(k, v)| {
                            symbol(k) && v.as_f64().is_some_and(|n| n.is_finite() && n > 0.0)
                        })
                })
            {
                return Err(
                    "referenceRates must declare up to four positive reference baselines".into(),
                );
            }
            if !config["convertWith"].is_null()
                && !config["convertWith"].as_str().is_some_and(symbol)
            {
                return Err("convertWith must be a reference symbol".into());
            }
            if !config["channel"].is_null()
                && !channel.is_some_and(|m| {
                    m.keys().all(|k| {
                        matches!(
                            k.as_str(),
                            "symbol"
                                | "ackMatch"
                                | "ackId"
                                | "messageId"
                                | "heartbeatPath"
                                | "heartbeatValue"
                        )
                    }) && m.get("symbol").and_then(Value::as_str).is_some_and(symbol)
                        && ["ackId", "messageId"]
                            .into_iter()
                            .all(|k| m.get(k).is_some_and(path))
                        && m.get("ackMatch")
                            .and_then(Value::as_object)
                            .is_some_and(|v| {
                                !v.is_empty()
                                    && v.len() <= 4
                                    && v.iter().all(|(k, v)| {
                                        path(&Value::String(k.clone())) && v.is_string()
                                    })
                            })
                        && (m.get("heartbeatPath").is_none()
                            || (m.get("heartbeatPath").is_some_and(path)
                                && m.get("heartbeatValue").is_some_and(Value::is_string)))
                })
            {
                return Err("invalid fixed-symbol channel mapping".into());
            }
            if !config["match"].is_null()
                && !config["match"].as_object().is_some_and(|m| {
                    m.len() <= 8
                        && m.iter().all(|(k, v)| {
                            path(&Value::String(k.clone()))
                                && (v.is_string() || v.is_number() || v.is_boolean())
                        })
                })
            {
                return Err("stream match must map JSON paths to scalar values".into());
            }
        }
        Ok(Self {
            config: configs.clone(),
            origins,
        })
    }
    pub fn enabled(&self) -> bool {
        !self.config.is_empty()
    }
}
