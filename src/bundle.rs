//! Portable executable with a bounded app archive. No Bun/Node at runtime.
//! Application files are extracted once into a private, content-addressed
//! directory; runtime SQLite files remain there across restarts.
use crate::Result;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
};
const MAGIC: &[u8; 16] = b"SPARKHTMLBUNDLE1";
const MAX: usize = 32 * 1024 * 1024;
fn valid(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 512
        && !name.contains('\\')
        && Path::new(name)
            .components()
            .all(|c| matches!(c,Component::Normal(s) if !s.to_string_lossy().starts_with('.')))
}
fn archive(file: &Path) -> Result<Option<Vec<u8>>> {
    let mut f = File::open(file)?;
    let len = f.metadata()?.len();
    if len < 24 {
        return Ok(None);
    }
    f.seek(SeekFrom::End(-16))?;
    let mut magic = [0; 16];
    f.read_exact(&mut magic)?;
    if &magic != MAGIC {
        return Ok(None);
    }
    f.seek(SeekFrom::End(-24))?;
    let mut size = [0; 8];
    f.read_exact(&mut size)?;
    let size = u64::from_le_bytes(size);
    if size == 0 || size > MAX as u64 || size > len - 24 {
        return Err("invalid Spark executable archive".into());
    }
    f.seek(SeekFrom::Start(len - 24 - size))?;
    let mut data = vec![0; size as usize];
    f.read_exact(&mut data)?;
    Ok(Some(data))
}
fn collect(root: &Path, path: &Path, paths: &mut BTreeSet<String>) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let md = path.symlink_metadata()?;
    if md.file_type().is_symlink() {
        return Err("portable builds refuse symlinks".into());
    }
    if md.is_dir() {
        for e in fs::read_dir(path)? {
            let p = e?.path();
            if !p.file_name().unwrap().to_string_lossy().starts_with('.') {
                collect(root, &p, paths)?;
            }
        }
    } else if md.is_file() {
        let name = path
            .strip_prefix(root)?
            .to_str()
            .ok_or("non-UTF-8 bundle path")?
            .replace('\\', "/");
        if !valid(&name) {
            return Err("unsafe archive pathname".into());
        }
        let allowed = matches!(
            path.extension().and_then(|v| v.to_str()),
            Some(
                "html"
                    | "css"
                    | "sql"
                    | "json"
                    | "md"
                    | "png"
                    | "jpg"
                    | "jpeg"
                    | "gif"
                    | "webp"
                    | "svg"
                    | "ico"
                    | "woff"
                    | "woff2"
                    | "ttf"
                    | "otf"
                    | "txt"
                    | "xml"
                    | "mp4"
                    | "webm"
                    | "mp3"
                    | "wav"
                    | "avif"
            )
        );
        if allowed {
            paths.insert(name);
        }
    }
    Ok(())
}
pub fn build_bundle(root: PathBuf) -> Result<PathBuf> {
    let root = root.canonicalize()?;
    let exe = std::env::current_exe()?;
    if archive(&exe)?.is_some() {
        return Err("use the unbundled Spark compiler to create a bundle".into());
    }
    let config = crate::load_config(&root)?;
    if config["db"]
        .as_str()
        .and_then(|raw| url::Url::parse(raw).ok())
        .is_some_and(|u| u.password().is_some())
    {
        return Err("portable DB credentials must be supplied via ENV.DATABASE_URL".into());
    }
    if config["mail"]["password"]
        .as_str()
        .is_some_and(|v| !v.starts_with("ENV."))
    {
        return Err("portable SMTP credentials must come from the environment".into());
    }
    // Don't package a plaintext identity store in a distributable app binary.
    if config["auth"].is_object()
        && config["seed"]
            .as_object()
            .is_some_and(|v| v.contains_key(config["auth"]["table"].as_str().unwrap_or("users")))
    {
        return Err("portable auth apps must provision accounts separately; remove configured identity seed".into());
    }
    let mut paths = BTreeSet::new();
    for name in [
        "pages",
        "components",
        "public",
        "api",
        "jobs",
        "queries",
        "content",
        "schema.sql",
        "schema",
        "spark.json",
    ] {
        collect(&root, &root.join(name), &mut paths)?;
    }
    if !root.join("pages").exists() {
        let mut files = Vec::new();
        crate::page_files(&root, &mut files)?;
        for file in files {
            if matches!(
                file.extension().and_then(|s| s.to_str()),
                Some("html" | "css" | "png" | "jpg" | "jpeg" | "webp" | "svg" | "woff2")
            ) {
                collect(&root, &file, &mut paths)?;
            }
        }
    }
    for status in [400, 401, 403, 404, 410, 422, 429, 500, 503] {
        collect(&root, &root.join(format!("{status}.html")), &mut paths)?;
    }
    if let Some(seeds) = config["seed"].as_object() {
        for v in seeds.values() {
            let path = crate::local(&root, v.as_str().ok_or("invalid seed path")?)?;
            collect(&root, &path, &mut paths)?;
        }
    }
    let auth_table = config["auth"]
        .as_object()
        .map(|_| config["auth"]["table"].as_str().unwrap_or("users"));
    let pages: Vec<_> = paths
        .iter()
        .filter(|p| {
            p.ends_with(".html") && (p.starts_with("pages/") || !root.join("pages").exists())
        })
        .cloned()
        .collect();
    for p in pages {
        let source = crate::text_file(&root.join(p))?;
        let (_, decl) = crate::table_declarations::read(&source)?;
        for (table, seed) in decl.tables {
            if let Some(seed) = seed {
                if auth_table.is_some_and(|name| name.eq_ignore_ascii_case(&table)) {
                    return Err("portable auth apps cannot include an identity seed".into());
                }
                collect(&root, &crate::local(&root, &seed)?, &mut paths)?;
            }
        }
    }
    if !paths.contains("pages/index.html") && !paths.contains("index.html") {
        return Err("bundle requires pages/index.html".into());
    }
    let mut entries = Vec::new();
    let mut bytes = 0usize;
    for name in paths {
        let raw = fs::read(root.join(&name))?;
        bytes = bytes.checked_add(raw.len()).ok_or("bundle too large")?;
        if bytes > MAX * 3 / 4 {
            return Err("app archive exceeds size limit".into());
        }
        entries.push(json!([name, STANDARD.encode(raw)]));
    }
    let data = serde_json::to_vec(&entries)?;
    if data.len() > MAX {
        return Err("app archive exceeds size limit".into());
    }
    let output = root.join("dist-spark-ssr");
    if output.exists() {
        return Err("dist-spark-ssr already exists; will not overwrite".into());
    }
    let mut f = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&output)?;
    let result = (|| -> Result<()> {
        let mut source = File::open(&exe)?;
        std::io::copy(&mut source, &mut f)?;
        f.write_all(&data)?;
        f.write_all(&(data.len() as u64).to_le_bytes())?;
        f.write_all(MAGIC)?;
        f.sync_all()?;
        fs::set_permissions(&output, fs::metadata(exe)?.permissions())?;
        Ok(())
    })();
    if result.is_err() {
        drop(f);
        let _ = fs::remove_file(&output);
    }
    result?;
    Ok(output)
}
pub fn mounted_root() -> Result<Option<PathBuf>> {
    let exe = std::env::current_exe()?;
    let Some(data) = archive(&exe)? else {
        return Ok(None);
    };
    let digest = format!("{:x}", Sha256::digest(&data));
    let root = std::env::current_dir()?.join(format!(".spark-app-{}", &digest[..16]));
    if root.exists() {
        if !root.symlink_metadata()?.file_type().is_dir()
            || fs::read_to_string(root.join(".bundle-id"))? != digest
        {
            return Err("existing app directory does not match this executable".into());
        }
        return Ok(Some(root));
    }
    let staging = root.with_extension(format!("extract-{}", std::process::id()));
    fs::create_dir(&staging)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&staging, fs::Permissions::from_mode(0o700))?;
    }
    let result = (|| -> Result<()> {
        let entries: Vec<Vec<Value>> = serde_json::from_slice(&data)?;
        if entries.len() > 10000 {
            return Err("too many app archive files".into());
        }
        for item in entries {
            if item.len() != 2 {
                return Err("invalid app archive entry".into());
            }
            let name = item[0]
                .as_str()
                .filter(|s| valid(s))
                .ok_or("invalid archive path")?;
            let raw = STANDARD.decode(item[1].as_str().ok_or("invalid archive bytes")?)?;
            let file = staging.join(name);
            fs::create_dir_all(file.parent().ok_or("missing archive parent")?)?;
            let mut f = OpenOptions::new().create_new(true).write(true).open(file)?;
            f.write_all(&raw)?;
        }
        fs::write(staging.join(".bundle-id"), &digest)?;
        if let Err(error) = fs::rename(&staging, &root) {
            // Web and worker commands can start the same portable executable
            // concurrently. Accept only the already verified identical mount.
            if root
                .symlink_metadata()
                .is_ok_and(|meta| meta.file_type().is_dir())
                && fs::read_to_string(root.join(".bundle-id")).is_ok_and(|id| id == digest)
            {
                fs::remove_dir_all(&staging)?;
            } else {
                return Err(error.into());
            }
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(staging);
    }
    result?;
    Ok(Some(root))
}
