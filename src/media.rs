//! Native font declarations and bounded responsive WebP variants.
use crate::Result;
use bytes::Bytes;
use image::{ImageEncoder, ImageReader, Limits, imageops::FilterType};
use regex::Regex;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Cursor,
    sync::LazyLock,
};
// Immutable buffers share their contents across asset responses.
pub(crate) type Assets = BTreeMap<String, (&'static str, Bytes)>;
static IMAGE_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<img\b(?:[^>'"]|"[^"]*"|'[^']*')*>"#).unwrap()
});
static IMAGE_SRC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\bsrc\s*=\s*["']([^"']+)["']"#).unwrap()
});
#[derive(Default)]
pub(crate) struct Media {
    pub head: String,
    pub google_fonts: bool,
    images: BTreeMap<String, Image>,
    sizes: String,
    lazy: bool,
}
struct Image {
    width: u32,
    height: u32,
    variants: Vec<(u32, String)>,
}
fn attr(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
fn family(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 80
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-'))
}
impl Media {
    pub(crate) fn build(config: &Value, assets: &mut Assets) -> Result<Self> {
        let mut out = Self {
            sizes: "100vw".into(),
            lazy: true,
            ..Default::default()
        };
        if !config["fonts"].is_null() {
            let mut css = String::new();
            for font in config["fonts"].as_array().ok_or("fonts must be an array")? {
                let name = font["family"]
                    .as_str()
                    .filter(|s| family(s))
                    .ok_or("invalid font family")?;
                let slug = name.to_ascii_lowercase().replace(' ', "-");
                let display = font["display"].as_str().unwrap_or("swap");
                if !matches!(display, "auto" | "block" | "swap" | "fallback" | "optional") {
                    return Err("unsupported font display".into());
                }
                if font["google"] == Value::Bool(true) {
                    out.google_fonts = true;
                    let weights = font["weights"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .map(|v| {
                                    v.as_u64()
                                        .filter(|n| (100..=900).contains(n))
                                        .map(|n| n.to_string())
                                        .ok_or("invalid Google font weight")
                                })
                                .collect::<std::result::Result<Vec<_>, _>>()
                        })
                        .transpose()?
                        .unwrap_or_else(|| vec!["400".into()]);
                    let family = format!("{name}:wght@{}", weights.join(";"));
                    let query = form_urlencoded::Serializer::new(String::new())
                        .append_pair("family", &family)
                        .append_pair("display", display)
                        .finish();
                    out.head.push_str(&format!(
                        r#"<link rel="stylesheet" href="https://fonts.googleapis.com/css2?{}">"#,
                        attr(&query)
                    ));
                } else {
                    let src = font["src"]
                        .as_str()
                        .filter(|s| {
                            s.starts_with('/')
                                && !s.starts_with("//")
                                && !s.contains(['"', '\'', '(', ')', '\\', '\n', '\r'])
                        })
                        .ok_or("local font needs a public src path")?;
                    let (mime, _) = assets.get(src).ok_or("configured font asset is missing")?;
                    let format = match *mime {
                        "font/woff2" => "woff2",
                        "font/woff" => "woff",
                        "font/ttf" => "truetype",
                        "font/otf" => "opentype",
                        _ => return Err("unsupported font format".into()),
                    };
                    let weight = font["weight"]
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| font["weight"].as_u64().map(|n| n.to_string()))
                        .unwrap_or("400".into());
                    if weight.split_ascii_whitespace().count() > 2
                        || !weight
                            .split_ascii_whitespace()
                            .all(|s| s.parse::<u16>().is_ok_and(|n| (100..=900).contains(&n)))
                    {
                        return Err("invalid font weight".into());
                    }
                    css.push_str(&format!(r#"@font-face {{font-family:"{name}";src:url("{src}") format("{format}");font-weight:{weight};font-display:{display};}}"#));
                    if font["preload"] != Value::Bool(false) {
                        out.head.push_str(&format!(
                            r#"<link rel="preload" as="font" href="{}" type="{mime}" crossorigin>"#,
                            attr(src)
                        ));
                    }
                }
                if font["adjust"] != Value::Bool(false) {
                    css.push_str(&format!(
                        r#"@font-face {{font-family:"{name} Fallback";src:local("Arial");"#
                    ));
                    if let Some(metrics) = font["metrics"].as_object() {
                        for (key, property) in [
                            ("sizeAdjust", "size-adjust"),
                            ("ascent", "ascent-override"),
                            ("descent", "descent-override"),
                            ("lineGap", "line-gap-override"),
                        ] {
                            if let Some(v) = metrics.get(key) {
                                let text = v.as_str().ok_or("font metrics require percentages")?;
                                if !text
                                    .strip_suffix('%')
                                    .and_then(|s| s.parse::<f64>().ok())
                                    .is_some_and(|n| n.is_finite() && (0. ..=300.).contains(&n))
                                {
                                    return Err("invalid font metric".into());
                                }
                                css.push_str(&format!("{property}:{text};"));
                            }
                        }
                    }
                    css.push_str("}");
                }
                css.push_str(&format!(
                    r#":root {{--font-{slug}:"{name}","{name} Fallback",system-ui,sans-serif;}}"#
                ));
            }
            if !css.is_empty() {
                assets.insert(
                    "/__spark/fonts.css".into(),
                    ("text/css; charset=utf-8", css.into_bytes().into()),
                );
                out.head
                    .push_str(r#"<link rel="stylesheet" href="/__spark/fonts.css">"#);
            }
        }
        if config["images"].is_object() || config["images"] == Value::Bool(true) {
            let opts = &config["images"];
            if let Some(formats) = opts["formats"].as_array()
                && formats.iter().any(|f| f != "webp")
            {
                return Err("native image optimizer supports WebP; AVIF encoding needs an explicit external pipeline".into());
            }
            let widths: Vec<u32> = if let Some(widths) = opts["widths"].as_array() {
                widths
                    .iter()
                    .map(|w| {
                        w.as_u64()
                            .filter(|v| (1..=4096).contains(v))
                            .map(|v| v as u32)
                            .ok_or("invalid image width")
                    })
                    .collect::<std::result::Result<_, _>>()?
            } else {
                vec![640, 960, 1280, 1920]
            };
            if widths.len() > 8 {
                return Err("at most eight responsive widths".into());
            }
            out.sizes = opts["sizes"].as_str().unwrap_or("100vw").to_owned();
            out.lazy = opts["lazy"] != Value::Bool(false);
            let mut added = 0usize;
            let sources: Vec<_> = assets
                .iter()
                .filter(|(_, v)| matches!(v.0, "image/png" | "image/jpeg"))
                .map(|(k, v)| (k.clone(), v.1.clone()))
                .collect();
            for (path, bytes) in sources {
                let mut limits = Limits::default();
                limits.max_image_width = Some(8192);
                limits.max_image_height = Some(8192);
                limits.max_alloc = Some(64 * 1024 * 1024);
                let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
                reader.limits(limits);
                let decoded = reader.decode()?;
                let (w, h) = (decoded.width(), decoded.height());
                let stem = path.rsplit_once('.').ok_or("image extension missing")?.0;
                let target: BTreeSet<_> = widths
                    .iter()
                    .map(|n| (*n).min(w))
                    .chain(std::iter::once(w))
                    .collect();
                let mut variants = Vec::new();
                for width in target {
                    let size = if width == w {
                        stem.to_owned() + ".webp"
                    } else {
                        format!("{stem}-{width}.webp")
                    };
                    if assets.contains_key(&size) {
                        continue;
                    }
                    let image = decoded.resize(width, h, FilterType::Triangle).to_rgba8();
                    let mut encoded = Vec::new();
                    image::codecs::webp::WebPEncoder::new_lossless(&mut encoded).write_image(
                        image.as_raw(),
                        image.width(),
                        image.height(),
                        image::ExtendedColorType::Rgba8,
                    )?;
                    added += encoded.len();
                    if added > 32 * 1024 * 1024 {
                        return Err("responsive image output exceeds 32 MiB".into());
                    }
                    variants.push((image.width(), size.clone()));
                    assets.insert(size, ("image/webp", encoded.into()));
                }
                if !variants.is_empty() {
                    out.images.insert(
                        path,
                        Image {
                            width: w,
                            height: h,
                            variants,
                        },
                    );
                }
            }
        }
        Ok(out)
    }
    pub(crate) fn render(&self, html: &str) -> String {
        let html = if self.head.is_empty() {
            html.into()
        } else {
            html.replacen("</head>", &format!("{}</head>", self.head), 1)
        };
        if self.images.is_empty() {
            return html;
        }
        IMAGE_TAG.replace_all(&html, |m: &regex::Captures<'_>| {
            let tag = m.get(0).unwrap();
            let raw = tag.as_str();
            let before = &html[..tag.start()];
            let in_picture = before
                .rfind("<picture")
                .is_some_and(|p| before.rfind("</picture").is_none_or(|end| p > end));
            if in_picture || raw.contains("srcset=") {
                return raw.to_owned();
            }
            let Some(img) = IMAGE_SRC.captures(raw).and_then(|s| self.images.get(&s[1])) else {
                return raw.to_owned();
            };
            let srcset = img
                .variants
                .iter()
                .map(|(w, path)| format!("{} {w}w", attr(path)))
                .collect::<Vec<_>>()
                .join(", ");
            let mut attrs = format!(r#" srcset="{srcset}""#);
            if !raw.contains("sizes=") {
                attrs.push_str(&format!(r#" sizes="{}""#, attr(&self.sizes)));
            }
            if !raw.contains("width=") {
                attrs.push_str(&format!(r#" width="{}""#, img.width));
            }
            if !raw.contains("height=") {
                attrs.push_str(&format!(r#" height="{}""#, img.height));
            }
            if self.lazy && !raw.contains("loading=") {
                attrs.push_str(r#" loading="lazy""#);
            }
            if self.lazy && !raw.contains("decoding=") {
                attrs.push_str(r#" decoding="async""#);
            }
            let end = if raw.ends_with("/>") {
                raw.len() - 2
            } else {
                raw.len() - 1
            };
            format!("{}{attrs}{}", &raw[..end], &raw[end..])
        })
        .into_owned()
    }
}
