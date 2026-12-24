// Bounded gzip for public HTML snapshots, never for SSE or private responses.
use axum::{
    body::{Body, HttpBody, to_bytes},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use flate2::{Compression, write::GzEncoder};
use std::io::Write;

const MAX_HTML: u64 = 8 * 1024 * 1024;

pub(crate) fn accepts_gzip(headers: &HeaderMap) -> bool {
    let mut gzip = None;
    let mut wildcard = None;
    for value in headers.get_all(header::ACCEPT_ENCODING) {
        let Ok(value) = value.to_str() else { continue };
        for item in value.split(',') {
            let mut parts = item.trim().split(';');
            let coding = parts.next().unwrap_or("").trim();
            let mut quality = 1.0f64;
            for parameter in parts {
                if let Some((name, value)) = parameter.trim().split_once('=')
                    && name.trim().eq_ignore_ascii_case("q")
                {
                    quality = value.trim().parse().unwrap_or(0.0);
                }
            }
            let allowed = quality > 0.0 && quality <= 1.0;
            if coding.eq_ignore_ascii_case("gzip") {
                gzip = Some(gzip.unwrap_or(false) || allowed);
            } else if coding == "*" {
                wildcard = Some(wildcard.unwrap_or(false) || allowed);
            }
        }
    }
    gzip.or(wildcard).unwrap_or(false)
}

pub(crate) async fn html(mut response: Response, gzip: bool) -> Response {
    let headers = response.headers();
    if !response.status().is_success()
        || headers.contains_key(header::CONTENT_ENCODING)
        || headers.contains_key(header::SET_COOKIE)
        || headers.contains_key(header::CONTENT_RANGE)
        || !headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("text/html"))
        || !response
            .body()
            .size_hint()
            .exact()
            .is_some_and(|len| (1024..=MAX_HTML).contains(&len))
    {
        return response;
    }
    response
        .headers_mut()
        .append(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    if !gzip {
        return response;
    }

    let (mut parts, body) = response.into_parts();
    let Ok(original) = to_bytes(body, MAX_HTML as usize).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let input = original.clone();
    let compressed = tokio::task::spawn_blocking(move || {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&input)?;
        encoder.finish()
    })
    .await;
    if let Ok(Ok(bytes)) = compressed
        && bytes.len() < original.len()
    {
        parts
            .headers
            .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        parts.headers.remove(header::CONTENT_LENGTH);
        parts.headers.remove(header::ETAG);
        return Response::from_parts(parts, Body::from(bytes));
    }
    Response::from_parts(parts, Body::from(original))
}
