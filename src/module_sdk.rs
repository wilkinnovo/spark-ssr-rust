//! Private, version-matched compiler and libraries. The application never runs Cargo.
use crate::Result;
use flate2::read::GzDecoder;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};

const TARGET: &str = "x86_64-unknown-linux-gnu";
const MAX_ARCHIVE: u64 = 1024 * 1024 * 1024;
const MAX_EXPANDED: u64 = 2 * 1024 * 1024 * 1024;

pub(crate) struct Sdk {
    pub root: PathBuf,
    pub digest: String,
    pub spark: PathBuf,
    pub tokio: PathBuf,
}

fn safe_path(path: &Path) -> bool {
    !path.as_os_str().is_empty() && path.components().all(|c| matches!(c, Component::Normal(_)))
}

fn private_dir(path: &Path) -> Result<()> {
    fs::create_dir_all(path)?;
    if !path.symlink_metadata()?.file_type().is_dir() {
        return Err(format!("not a regular SDK directory: {}", path.display()).into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn cache_root(app: &Path) -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .unwrap_or_else(|| app.join(".spark"))
        .join("spark-ssr-rust")
}

fn digest_file(path: &Path) -> Result<(u64, String)> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut bytes = 0;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        hash.update(&buf[..n]);
    }
    Ok((bytes, format!("{:x}", hash.finalize())))
}

fn fetch(engine: &Path, name: &str, output: &Path, size: u64) -> Result<()> {
    // Maintainers verify the exact archive before publishing it. The override
    // is still subject to the release checksum; consumers need no configuration.
    let local = std::env::var_os("SPARK_MODULE_SDK_ARCHIVE")
        .map(PathBuf::from)
        .or_else(|| engine.join(name).is_file().then(|| engine.join(name)));
    if let Some(path) = local {
        fs::copy(path, output)?;
        return Ok(());
    }
    let version = env!("CARGO_PKG_VERSION");
    let url =
        format!("https://github.com/wilkinnovo/spark-ssr-rust/releases/download/v{version}/{name}");
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(900)))
        .max_redirects(5)
        .tls_config(tls)
        .build()
        .into();
    eprintln!("Preparing Spark's Rust compiler (first use only)...");
    let mut response = agent
        .get(&url)
        .header("User-Agent", "spark-ssr-rust")
        .call()?;
    let mut reader = response.body_mut().with_config().limit(size + 1).reader();
    let mut file = File::create(output)?;
    io::copy(&mut reader, &mut file)?;
    file.flush()?;
    file.sync_all()?;
    Ok(())
}

fn unpack(archive: &Path, output: &Path) -> Result<()> {
    let mut tar = tar::Archive::new(GzDecoder::new(File::open(archive)?));
    let mut expanded = 0u64;
    for entry in tar.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        expanded = expanded
            .checked_add(entry.size())
            .ok_or("SDK size overflow")?;
        if expanded > MAX_EXPANDED || !safe_path(&path) || !entry.header().entry_type().is_file() {
            return Err("invalid compiler SDK archive entry".into());
        }
        let target = output.join(&path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        if !entry.unpack_in(output)? {
            return Err("compiler SDK archive entry escaped its cache".into());
        }
    }
    Ok(())
}

#[cfg(unix)]
fn link_libraries(root: &Path, metadata: &Value) -> Result<()> {
    use std::os::unix::fs::symlink;
    let links = root.join("system");
    private_dir(&links)?;
    let libs = metadata["libraries"]
        .as_object()
        .ok_or("SDK libraries missing")?;
    for (name, value) in libs {
        let soname = value.as_str().ok_or("invalid SDK library")?;
        if !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            || !safe_path(Path::new(soname))
            || soname.contains('/')
        {
            return Err("invalid SDK shared library name".into());
        }
        let source = [
            "/lib/x86_64-linux-gnu",
            "/usr/lib/x86_64-linux-gnu",
            "/lib64",
            "/usr/lib64",
            "/usr/lib",
            "/lib",
        ]
        .iter()
        .map(|dir| Path::new(dir).join(soname))
        .find(|p| p.is_file())
        .ok_or_else(|| format!("Spark requires the system runtime library {soname}"))?;
        let dest = links.join(format!("lib{name}.so"));
        if let Ok(current) = fs::read_link(&dest) {
            if current == source {
                continue;
            }
            fs::remove_file(&dest)?;
        }
        symlink(source, dest)?;
    }
    Ok(())
}

pub(crate) fn prepare(engine: &Path, app: &Path) -> Result<Sdk> {
    if !cfg!(all(
        target_os = "linux",
        target_arch = "x86_64",
        target_env = "gnu"
    )) {
        return Err("Native modules are currently supported on Linux x64 (glibc)".into());
    }
    let version = env!("CARGO_PKG_VERSION");
    let manifest: Value = serde_json::from_slice(
        &fs::read(engine.join("module-sdk.json"))
            .map_err(|_| "Spark's compiler SDK manifest is missing from this installation")?,
    )?;
    let digest = manifest["sha256"]
        .as_str()
        .ok_or("compiler SDK checksum missing")?;
    let name = format!("spark-module-sdk-{version}-linux-x64.tar.gz");
    let size = manifest["bytes"]
        .as_u64()
        .ok_or("compiler SDK size missing")?;
    if manifest["version"].as_str() != Some(version)
        || manifest["archive"].as_str() != Some(&name)
        || digest.len() != 64
        || !digest.bytes().all(|b| b.is_ascii_hexdigit())
        || size == 0
        || size > MAX_ARCHIVE
    {
        return Err("compiler SDK manifest does not match this Spark release".into());
    }
    let cache = cache_root(app);
    private_dir(&cache)?;
    let key = format!("{version}-{digest}");
    let root = cache.join(&key);
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(cache.join(format!("{key}.lock")))?;
    lock.lock()?;
    if !root.join("sdk.json").is_file() {
        let stage = cache.join(format!(".{key}-stage"));
        let archive = cache.join(format!(".{key}-download"));
        if stage.exists() {
            fs::remove_dir_all(&stage)?;
        }
        if archive.exists() {
            fs::remove_file(&archive)?;
        }
        private_dir(&stage)?;
        let result = (|| -> Result<()> {
            fetch(engine, &name, &archive, size)?;
            if digest_file(&archive)? != (size, digest.to_owned()) {
                return Err("Spark compiler SDK failed checksum verification".into());
            }
            unpack(&archive, &stage)?;
            if !stage.join("sdk.json").is_file() || !stage.join("toolchain/bin/rustc").is_file() {
                return Err("Spark compiler SDK is incomplete".into());
            }
            fs::rename(&stage, &root)?;
            Ok(())
        })();
        let _ = fs::remove_file(&archive);
        if result.is_err() {
            let _ = fs::remove_dir_all(&stage);
        }
        result?;
    }
    let metadata: Value = serde_json::from_slice(&fs::read(root.join("sdk.json"))?)?;
    if metadata["version"].as_str() != Some(version) || metadata["target"].as_str() != Some(TARGET)
    {
        return Err("cached Spark compiler SDK has an incompatible version".into());
    }
    let required = |name: &str| -> Result<PathBuf> {
        let path = Path::new(
            metadata["externs"][name]
                .as_str()
                .ok_or("SDK crate missing")?,
        );
        if !safe_path(path) || !root.join(path).is_file() {
            return Err("cached Spark compiler SDK is incomplete".into());
        }
        Ok(root.join(path))
    };
    #[cfg(unix)]
    link_libraries(&root, &metadata)?;
    Ok(Sdk {
        root: root.clone(),
        digest: digest.to_owned(),
        spark: required("spark_ssr_html_rust")?,
        tokio: required("tokio")?,
    })
}
