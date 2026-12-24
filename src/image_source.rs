//! Opt-in, named raster sources for same-origin HTML and canvas images.
//! Each source has a fixed HTTPS URL with exactly one restricted key.
use crate::Result;
use axum::{
    body::Bytes,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use image::{ImageFormat, ImageReader, Limits, imageops::FilterType};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::Cursor,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;
use url::{Host, Url};

const MAX_BYTES: usize = 512 * 1024;
const MAX_CACHE: usize = 128;
type Cache = BTreeMap<(String, String), (Instant, Option<Bytes>)>;

#[derive(Clone)]
pub(crate) struct Sources {
    templates: Arc<BTreeMap<String, String>>,
    agent: ureq::Agent,
    cache: Arc<Mutex<Cache>>,
    slots: Arc<Semaphore>,
}

fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 128
        && key
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

fn target(template: &str, key: &str) -> Result<Url> {
    if !valid_key(key) || template.matches(":key").count() != 1 {
        return Err("image sources need exactly one safe :key".into());
    }
    let url = Url::parse(&template.replace(":key", key))?;
    if url.scheme() != "https"
        || !matches!(url.host(), Some(Host::Domain(_)))
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err("image sources require a fixed HTTPS domain".into());
    }
    let probe = Url::parse(&template.replace(":key", "spark-image-probe"))?;
    if probe.origin() != url.origin() || !probe.path().contains("spark-image-probe") {
        return Err("image source key must be in the URL path, not the origin".into());
    }
    Ok(url)
}

fn raster(bytes: &[u8]) -> Result<Bytes> {
    let format = image::guess_format(bytes)?;
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
    ) {
        return Err("unsupported raster type".into());
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(24 * 1024 * 1024);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    let image = reader.decode()?.resize(256, 256, FilterType::Triangle);
    let mut output = Cursor::new(Vec::new());
    image.write_to(&mut output, ImageFormat::Png)?;
    let output = output.into_inner();
    if output.len() > MAX_BYTES {
        return Err("image too large".into());
    }
    Ok(Bytes::from(output))
}

impl Sources {
    pub(crate) fn configure(value: &Value) -> Result<Option<Self>> {
        if value.is_null() {
            return Ok(None);
        }
        let object = value
            .as_object()
            .ok_or("imageSources must be named URL templates")?;
        if object.len() > 16 {
            return Err("too many image sources".into());
        }
        let mut templates = BTreeMap::new();
        for (name, template) in object {
            let template = template
                .as_str()
                .ok_or("image source must be a URL template")?;
            if !valid_key(name) || name.len() > 40 || template.len() > 1024 {
                return Err("invalid image source".into());
            }
            target(template, "test")?;
            templates.insert(name.clone(), template.to_owned());
        }
        let tls = ureq::tls::TlsConfig::builder()
            .unversioned_rustls_crypto_provider(Arc::new(
                rustls::crypto::aws_lc_rs::default_provider(),
            ))
            .build();
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(3)))
            .max_redirects(0)
            .max_redirects_will_error(true)
            .tls_config(tls)
            .build()
            .into();
        Ok(Some(Self {
            templates: Arc::new(templates),
            agent,
            cache: Arc::new(Mutex::new(BTreeMap::new())),
            slots: Arc::new(Semaphore::new(8)),
        }))
    }

    fn fetch(&self, url: Url) -> Result<Bytes> {
        let mut response = self
            .agent
            .get(url.as_str())
            .header("Accept", "image/png,image/jpeg,image/webp")
            .header("User-Agent", "spark-ssr-html-rust")
            .call()
            .map_err(|_| "image source unavailable")?;
        if !response.status().is_success() {
            return Err("image source unavailable".into());
        }
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_BYTES as u64)
            .read_to_vec()?;
        raster(&bytes)
    }

    fn cached(&self, key: &(String, String)) -> Option<Option<Bytes>> {
        self.cache
            .lock()
            .ok()?
            .get(key)
            .filter(|(expires, _)| *expires > Instant::now())
            .map(|(_, value)| value.clone())
    }

    pub(crate) async fn serve(&self, source: String, key: String) -> Response {
        let Some(template) = self.templates.get(&source) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let Ok(url) = target(template, &key) else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        let cache_key = (source, key);
        if let Some(value) = self.cached(&cache_key) {
            return reply(value);
        }
        // Don't hold a database or cache lock during external I/O.
        let Ok(permit) = self.slots.clone().try_acquire_owned() else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        let this = self.clone();
        let value = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            if let Some(value) = this.cached(&cache_key) {
                return value;
            }
            let value = this.fetch(url).ok();
            if let Ok(mut cache) = this.cache.lock() {
                cache.retain(|_, (expires, _)| *expires > Instant::now());
                if cache.len() >= MAX_CACHE {
                    if let Some(oldest) = cache
                        .iter()
                        .min_by_key(|(_, v)| v.0)
                        .map(|(k, _)| k.clone())
                    {
                        cache.remove(&oldest);
                    }
                }
                let ttl = if value.is_some() { 3600 } else { 30 };
                cache.insert(
                    cache_key,
                    (Instant::now() + Duration::from_secs(ttl), value.clone()),
                );
            }
            value
        })
        .await
        .ok()
        .flatten();
        reply(value)
    }
}

fn reply(value: Option<Bytes>) -> Response {
    match value {
        Some(bytes) => (
            [
                (header::CONTENT_TYPE, "image/png"),
                (header::CACHE_CONTROL, "public, max-age=3600"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ],
            bytes,
        )
            .into_response(),
        None => (
            StatusCode::NOT_FOUND,
            [(header::CACHE_CONTROL, "public, max-age=30")],
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixed_origin_and_safe_key() {
        let source = "https://example.com/logos/:key.png?size=128";
        assert_eq!(
            target(source, "abc-123").unwrap().as_str(),
            "https://example.com/logos/abc-123.png?size=128"
        );
        for key in ["../x", "a/b", "a%2fb", "a?x", "", "a.b"] {
            assert!(target(source, key).is_err());
        }
        for source in [
            "https://:key.example.com/a",
            "http://example.com/:key",
            "https://127.0.0.1/:key",
            "https://user@example.com/:key",
            "https://example.com/?q=:key",
            "https://example.com/:key#:key",
        ] {
            assert!(target(source, "abc").is_err());
        }
        assert!(raster(b"<svg xmlns='http://www.w3.org/2000/svg'/>").is_err());
    }
}
