//! Opt-in multipart uploads. Store a verified image or a document in the same
//! SQLite transaction as the app write; never put user names on disk paths.
use crate::{Data, Result};
use axum::{
    extract::{DefaultBodyLimit, FromRequest, Multipart, Request},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

#[derive(Clone, Copy)]
pub(crate) struct Policy {
    pub max: usize,
    pub public: bool,
    allow_public: bool,
    allow_shared: bool,
    attachments: bool,
    webp_width: Option<u32>,
}

pub(crate) struct Pending {
    field: String,
    additional: Vec<Pending>,
    name: String,
    bytes: Vec<u8>,
    media: &'static str,
    optimized: Option<Vec<u8>>,
    public_requested: bool,
}

impl Pending {
    pub(crate) fn fields(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.field.as_str()).chain(self.additional.iter().map(|p| p.field.as_str()))
    }
    pub(crate) fn inject(&self, metadata: &Data, body: &mut Data) {
        for field in self.fields() {
            if let Some(url) = metadata.get(&format!("field_{field}_url")) {
                body.insert(field.to_owned(), url.clone());
            }
        }
    }
}
impl Policy {
    pub fn configure(
        cfg: &Value,
        max: &Value,
        db: &Connection,
        pg: Option<&crate::postgres_db::Pg>,
    ) -> Result<Option<Self>> {
        if cfg.is_null() || cfg == &Value::Bool(false) {
            return Ok(None);
        }
        let object = cfg
            .as_object()
            .ok_or("uploads must be an object with public: true or false")?;
        if object.keys().any(|k| {
            !matches!(
                k.as_str(),
                "public" | "webpWidth" | "allowPublic" | "allowShared" | "attachments"
            )
        }) {
            return Err("unsupported uploads setting".into());
        }
        let public = match &cfg["public"] {
            Value::Null => false,
            Value::Bool(value) => *value,
            _ => return Err("uploads.public must be boolean".into()),
        };
        let flag = |name: &str| -> Result<bool> {
            match &cfg[name] {
                Value::Null => Ok(false),
                Value::Bool(v) => Ok(*v),
                _ => Err(format!("uploads.{name} must be boolean").into()),
            }
        };
        let allow_public = flag("allowPublic")?;
        let allow_shared = flag("allowShared")?;
        let attachments = flag("attachments")?;
        let max = if max.is_null() {
            2
        } else {
            max.as_u64()
                .filter(|n| (1..=8).contains(n))
                .ok_or("maxBodyMb must be between 1 and 8")?
        };
        let webp_width = match &cfg["webpWidth"] {
            Value::Null => None,
            value => Some(
                value
                    .as_u64()
                    .filter(|width| (32..=4096).contains(width))
                    .ok_or("uploads.webpWidth must be between 32 and 4096")? as u32,
            ),
        };
        if let Some(pg) = pg {
            pg.apply_schema("CREATE TABLE IF NOT EXISTS __spark_uploads (
                id TEXT PRIMARY KEY, owner BIGINT, public BOOLEAN NOT NULL, mime TEXT NOT NULL, contents BYTEA NOT NULL
            )")?;
        } else {
            db.execute_batch(
                "CREATE TABLE IF NOT EXISTS __spark_uploads (
                id TEXT PRIMARY KEY, owner INTEGER, public INTEGER NOT NULL,
                mime TEXT NOT NULL, contents BLOB NOT NULL
            )",
            )?;
        }
        if allow_shared {
            let schema = "CREATE TABLE IF NOT EXISTS __spark_upload_acl (
                upload_id TEXT NOT NULL REFERENCES __spark_uploads(id) ON DELETE CASCADE,
                user_id BIGINT NOT NULL,
                PRIMARY KEY (upload_id, user_id)
            )";
            if let Some(pg) = pg {
                pg.apply_schema(schema)?;
            } else {
                db.execute_batch(schema)?;
            }
        }
        Ok(Some(Self {
            max: usize::try_from(max)? * 1024 * 1024,
            public,
            allow_public,
            allow_shared,
            attachments,
            webp_width,
        }))
    }

    pub async fn decode(
        self,
        mut request: Request,
    ) -> std::result::Result<(Data, Option<Pending>), StatusCode> {
        DefaultBodyLimit::max(self.max + 64 * 1024).apply(&mut request);
        let mut multipart = Multipart::from_request(request, &())
            .await
            .map_err(|e| e.status())?;
        let mut data = Data::new();
        let mut upload: Option<Pending> = None;
        let mut file_bytes = 0usize;
        let mut fields = 0;
        let mut text_bytes = 0;
        while let Some(mut field) = multipart.next_field().await.map_err(|e| e.status())? {
            fields += 1;
            if fields > 64 {
                return Err(StatusCode::PAYLOAD_TOO_LARGE);
            }
            let key = field.name().ok_or(StatusCode::BAD_REQUEST)?.to_owned();
            if key.len() > 128
                || data.contains_key(&key)
                || upload
                    .as_ref()
                    .is_some_and(|u| u.fields().any(|f| f == key))
            {
                return Err(StatusCode::BAD_REQUEST);
            }
            let name = field.file_name().map(str::to_owned);
            if let Some(name) = name {
                if !crate::identifier(&key)
                    || matches!(
                        key.to_ascii_lowercase().as_str(),
                        "password"
                            | "password_hash"
                            | "role"
                            | "is_admin"
                            | "user_id"
                            | "id"
                            | "token"
                            | "secret"
                    )
                    || upload.as_ref().is_some_and(|u| u.fields().count() >= 8)
                {
                    return Err(StatusCode::BAD_REQUEST);
                }
                let mut bytes = Vec::new();
                while let Some(chunk) = field.chunk().await.map_err(|e| e.status())? {
                    file_bytes += chunk.len();
                    if file_bytes > self.max {
                        return Err(StatusCode::PAYLOAD_TOO_LARGE);
                    }
                    bytes.extend_from_slice(&chunk);
                }
                if name.is_empty() && bytes.is_empty() {
                    continue;
                }
                let media = file_type(&bytes)
                    .or_else(|| {
                        (self.attachments && !bytes.is_empty())
                            .then_some("application/octet-stream")
                    })
                    .ok_or(StatusCode::UNSUPPORTED_MEDIA_TYPE)?;
                let name = name
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or("upload")
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(128)
                    .collect();
                let mut pending = Pending {
                    field: key,
                    additional: Vec::new(),
                    name,
                    bytes,
                    media,
                    optimized: None,
                    public_requested: false,
                };
                if let Some(width) = self.webp_width
                    && matches!(media, "image/png" | "image/jpeg")
                {
                    use std::sync::{Arc, OnceLock};
                    static SLOTS: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
                    let slot = SLOTS
                        .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(4)))
                        .clone()
                        .try_acquire_owned()
                        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
                    pending = tokio::task::spawn_blocking(move || {
                        let _slot = slot;
                        pending.optimized = Some(make_webp(&pending.bytes, width, self.max)?);
                        Ok::<_, StatusCode>(pending)
                    })
                    .await
                    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)??;
                }
                if let Some(first) = upload.as_mut() {
                    first.additional.push(pending);
                } else {
                    upload = Some(pending);
                }
            } else {
                let mut bytes = Vec::new();
                while let Some(chunk) = field.chunk().await.map_err(|e| e.status())? {
                    text_bytes += chunk.len();
                    if text_bytes > 16 * 1024 {
                        return Err(StatusCode::PAYLOAD_TOO_LARGE);
                    }
                    bytes.extend_from_slice(&chunk);
                }
                let text = String::from_utf8(bytes).map_err(|_| StatusCode::BAD_REQUEST)?;
                data.insert(key, Value::String(text));
            }
        }
        if self.allow_public
            && let Some(file) = upload.as_mut()
        {
            file.public_requested =
                data.get("visibility").and_then(Value::as_str) == Some("public");
            for part in &mut file.additional {
                part.public_requested = file.public_requested;
            }
        }
        Ok((data, upload))
    }

    pub fn store(self, db: &Connection, upload: &Pending, owner: Option<i64>) -> Result<Data> {
        let mut combined = self.store_one(db, upload, owner)?;
        let main = combined.clone();
        add_named(&mut combined, &upload.field, &main);
        for part in &upload.additional {
            let metadata = self.store_one(db, part, owner)?;
            add_named(&mut combined, &part.field, &metadata);
        }
        Ok(combined)
    }
    fn store_one(self, db: &Connection, upload: &Pending, owner: Option<i64>) -> Result<Data> {
        let id = upload_id()?;
        let public =
            self.public || (self.allow_public && upload.public_requested && owner.is_some());
        db.execute("INSERT INTO __spark_uploads (id, owner, public, mime, contents) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, owner, public, upload.media, upload.bytes])?;
        let derived = if let Some(bytes) = &upload.optimized {
            let derived = upload_id()?;
            db.execute("INSERT INTO __spark_uploads (id,owner,public,mime,contents) VALUES (?1,?2,?3,'image/webp',?4)",
                params![derived,owner,public,bytes])?;
            Some(derived)
        } else {
            None
        };
        Ok(metadata(&id, derived.as_deref(), upload))
    }

    pub fn download_pg(
        self,
        pg: &crate::postgres_db::Pg,
        id: &str,
        owner: Option<i64>,
    ) -> Result<Response> {
        if !valid_id(id) {
            return Ok(StatusCode::NOT_FOUND.into_response());
        }
        let mut client = pg.connect()?;
        let query = if self.allow_shared {
            "SELECT mime,contents FROM __spark_uploads WHERE id=$1 AND (public OR owner=$2 OR EXISTS (SELECT 1 FROM __spark_upload_acl WHERE upload_id=$1 AND user_id=$2))"
        } else {
            "SELECT mime,contents FROM __spark_uploads WHERE id=$1 AND (public OR owner=$2)"
        };
        let row = client.query_opt(query, &[&id, &owner])?;
        match row {
            Some(row) => serve_file(row.try_get(0)?, row.try_get(1)?),
            None => Ok(StatusCode::NOT_FOUND.into_response()),
        }
    }

    pub fn download(self, db: &Connection, id: &str, owner: Option<i64>) -> Result<Response> {
        if !valid_id(id) {
            return Ok(StatusCode::NOT_FOUND.into_response());
        }
        let query = if self.allow_shared {
            "SELECT mime,contents FROM __spark_uploads WHERE id=?1 AND (public=1 OR owner=?2 OR EXISTS (SELECT 1 FROM __spark_upload_acl WHERE upload_id=?1 AND user_id=?2))"
        } else {
            "SELECT mime,contents FROM __spark_uploads WHERE id=?1 AND (public=1 OR owner=?2)"
        };
        let item = db
            .query_row(query, params![id, owner], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?))
            })
            .optional()?;
        let Some((mime, bytes)) = item else {
            return Ok(StatusCode::NOT_FOUND.into_response());
        };
        serve_file(mime, bytes)
    }
}

pub(crate) struct PgUpload<'a> {
    pub policy: Policy,
    pub upload: &'a Pending,
    pub owner: Option<i64>,
}
impl PgUpload<'_> {
    pub fn store(&self, tx: &mut postgres::Transaction<'_>) -> Result<Data> {
        let mut combined = self.store_one(tx)?;
        let main = combined.clone();
        add_named(&mut combined, &self.upload.field, &main);
        for part in &self.upload.additional {
            let metadata = PgUpload {
                policy: self.policy,
                upload: part,
                owner: self.owner,
            }
            .store_one(tx)?;
            add_named(&mut combined, &part.field, &metadata);
        }
        Ok(combined)
    }
    fn store_one(&self, tx: &mut postgres::Transaction<'_>) -> Result<Data> {
        let id = upload_id()?;
        let public = self.policy.public
            || (self.policy.allow_public && self.upload.public_requested && self.owner.is_some());
        tx.execute(
            "INSERT INTO __spark_uploads (id,owner,public,mime,contents) VALUES ($1,$2,$3,$4,$5)",
            &[
                &id,
                &self.owner,
                &public,
                &self.upload.media,
                &self.upload.bytes,
            ],
        )?;
        let derived = if let Some(bytes) = &self.upload.optimized {
            let derived = upload_id()?;
            tx.execute("INSERT INTO __spark_uploads (id,owner,public,mime,contents) VALUES ($1,$2,$3,'image/webp',$4)",
                &[&derived,&self.owner,&public,bytes])?;
            Some(derived)
        } else {
            None
        };
        Ok(metadata(&id, derived.as_deref(), self.upload))
    }
}
fn add_named(combined: &mut Data, field: &str, part: &Data) {
    for name in ["url", "original", "size", "type", "name"] {
        if let Some(value) = part.get(name) {
            combined.insert(format!("field_{field}_{name}"), value.clone());
        }
    }
    if !combined.contains_key(field) {
        combined.insert(field.to_owned(), part["url"].clone());
    }
}
fn upload_id() -> Result<String> {
    let mut random = [0_u8; 16];
    getrandom::getrandom(&mut random)?;
    Ok(random.into_iter().map(|b| format!("{b:02x}")).collect())
}
fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn metadata(id: &str, derived: Option<&str>, upload: &Pending) -> Data {
    Data::from_iter([
        (
            "url".into(),
            json!(format!("/uploads/{}", derived.unwrap_or(id))),
        ),
        ("original".into(), json!(format!("/uploads/{id}"))),
        (
            "size".into(),
            json!(
                upload
                    .optimized
                    .as_ref()
                    .map_or(upload.bytes.len(), Vec::len)
            ),
        ),
        ("name".into(), json!(upload.name)),
        (
            "type".into(),
            json!(if derived.is_some() {
                "image/webp"
            } else {
                upload.media
            }),
        ),
    ])
}

fn make_webp(bytes: &[u8], width: u32, max: usize) -> std::result::Result<Vec<u8>, StatusCode> {
    use image::{ImageEncoder, ImageReader, Limits, imageops::FilterType};
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(32 * 1024 * 1024);
    let mut reader = ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| StatusCode::UNSUPPORTED_MEDIA_TYPE)?;
    reader.limits(limits);
    let decoded = reader
        .decode()
        .map_err(|_| StatusCode::UNSUPPORTED_MEDIA_TYPE)?;
    let pixels = decoded
        .resize(
            width.min(decoded.width()),
            width.min(decoded.height()),
            FilterType::Triangle,
        )
        .to_rgba8();
    let mut output = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut output)
        .write_image(
            pixels.as_raw(),
            pixels.width(),
            pixels.height(),
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?;
    if output.len() > max {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    Ok(output)
}

fn serve_file(mime: String, bytes: Vec<u8>) -> Result<Response> {
    let inline = file_type(&bytes) == Some(mime.as_str()) && mime.starts_with("image/");
    let mut response = bytes.into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(if inline {
            &mime
        } else {
            "application/octet-stream"
        })?,
    );
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static(if inline { "inline" } else { "attachment" }),
    );
    Ok(response)
}

fn file_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else if bytes.starts_with(b"%PDF-") {
        Some("application/pdf")
    } else {
        None
    }
}
