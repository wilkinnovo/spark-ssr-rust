//! Build an application's explicitly registered Rust files into one native server.
use crate::Result;
use serde_json::Value;
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn names(config: &Value) -> Result<Vec<String>> {
    let Some(list) = config.get("modules") else {
        return Ok(vec![]);
    };
    let list = list
        .as_array()
        .ok_or("modules must be an array of Rust file names")?;
    let mut seen = BTreeSet::new();
    let mut names = Vec::new();
    for name in list {
        let name = name.as_str().ok_or("module name must be a string")?;
        if name.is_empty()
            || name.len() > 64
            || !name.as_bytes()[0].is_ascii_alphabetic()
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || !seen.insert(name)
        {
            return Err(format!("invalid or duplicate module: {name}").into());
        }
        names.push(name.to_owned());
    }
    Ok(names)
}

fn dir(path: &Path) -> Result<()> {
    if !path.exists() {
        fs::create_dir(path)?;
    }
    if !path.symlink_metadata()?.file_type().is_dir() {
        return Err(format!("expected a regular directory: {}", path.display()).into());
    }
    Ok(())
}

fn write_changed(path: &Path, content: &[u8]) -> Result<()> {
    if let Ok(meta) = path.symlink_metadata() {
        if !meta.file_type().is_file() {
            return Err(format!("not a regular file: {}", path.display()).into());
        }
        if fs::read(path)? == content {
            return Ok(());
        }
    }
    fs::write(path, content)?;
    Ok(())
}

fn engine(root: &Path) -> Result<PathBuf> {
    // npm installs the matching source alongside bin/. Source builds use target/.
    let exe = std::env::current_exe()?;
    for path in exe.ancestors().skip(1) {
        if path == root && !path.join("src/lib.rs").is_file() {
            continue;
        }
        if path.join("Cargo.toml").is_file()
            && path.join("Cargo.lock").is_file()
            && path.join("src/modules.rs").is_file()
            && path.join("runtime/navigation.js").is_file()
        {
            return Ok(path.to_owned());
        }
    }
    Err("Spark engine source is missing; use the matching Spark SSR Rust package".into())
}

pub(crate) fn launch(root: &Path) -> Result<()> {
    let root = root.canonicalize()?;
    let names = names(&crate::load_config(&root)?)?;
    if names.is_empty() {
        return Ok(());
    }
    let folder = root.join("modules");
    if !folder.symlink_metadata()?.file_type().is_dir() {
        return Err("modules must be a regular directory".into());
    }
    let mut source = String::new();
    for (index, name) in names.iter().enumerate() {
        let file = folder.join(format!("{name}.rs"));
        if !file
            .symlink_metadata()
            .map(|m| m.file_type().is_file())
            .unwrap_or(false)
        {
            return Err(format!("registered Rust module missing: modules/{name}.rs").into());
        }
        let file = file.to_str().ok_or("module path must be UTF-8")?;
        source.push_str(&format!("#[path = {file:?}]\nmod module_{index};\n"));
    }
    source.push_str("\n#[tokio::main]\nasync fn main() -> spark::Result<()> {\n");
    source.push_str("    let mut registry = spark::NativeRegistry::default();\n");
    for index in 0..names.len() {
        source.push_str(&format!("    module_{index}::register(&mut registry)?;\n"));
    }
    source.push_str("    spark::run_cli(registry, false).await\n}\n");

    let engine = engine(&root)?;
    let engine_path = engine.to_str().ok_or("engine path must be UTF-8")?;
    let cache = root.join(".spark");
    dir(&cache)?;
    let project = cache.join("native");
    dir(&project)?;
    let src = project.join("src");
    dir(&src)?;
    let hash = format!("{:x}", Sha256::digest(root.as_os_str().as_encoded_bytes()));
    let binary = format!("spark-app-{}", &hash[..16]);
    let manifest = format!(
        "[package]\nname = {binary:?}\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
        [dependencies]\nspark = {{ package = \"spark-ssr-html-rust\", path = {engine_path:?} }}\n\
        tokio = {{ version = \"1\", features = [\"macros\", \"rt-multi-thread\"] }}\n"
    );
    write_changed(&project.join("Cargo.toml"), manifest.as_bytes())?;
    write_changed(&src.join("main.rs"), source.as_bytes())?;
    let mut lock = fs::read_to_string(engine.join("Cargo.lock"))?;
    let entry = lock
        .find("[[package]]\nname = \"spark-ssr-html-rust\"")
        .ok_or("Spark engine lockfile is missing its package entry")?;
    lock.insert_str(
        entry,
        &format!(
            "[[package]]\nname = {binary:?}\nversion = \"0.1.0\"\n\
            dependencies = [\n \"spark-ssr-html-rust\",\n \"tokio\",\n]\n\n"
        ),
    );
    write_changed(&project.join("Cargo.lock"), lock.as_bytes())?;
    let target = project.join("target");
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or(target);
    let target = if target.is_absolute() {
        target
    } else {
        std::env::current_dir()?.join(target)
    };
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let status = Command::new(cargo)
        .arg("build")
        .arg("--release")
        .arg("--locked")
        .arg("--manifest-path")
        .arg(project.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&target)
        .status()
        .map_err(|err| format!("Rust modules require Cargo at build time: {err}"))?;
    if !status.success() {
        return Err("Spark Rust module build failed; see compiler output above".into());
    }
    // Replace the base process so signals, ports and the dev watcher work normally.
    let executable = target
        .join("release")
        .join(format!("{binary}{}", std::env::consts::EXE_SUFFIX));
    let mut command = Command::new(executable);
    command.args(std::env::args_os().skip(1));
    #[cfg(unix)]
    return Err(command.exec().into());
    #[cfg(not(unix))]
    {
        let status = command.status()?;
        std::process::exit(status.code().unwrap_or(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn module_registration_is_explicit_and_path_safe() {
        assert_eq!(names(&json!({})).unwrap(), Vec::<String>::new());
        assert_eq!(
            names(&json!({"modules":["hello","my_module"]})).unwrap(),
            ["hello", "my_module"]
        );
        for invalid in [
            json!({"modules":"hello"}),
            json!({"modules":["../hello"]}),
            json!({"modules":["hello.rs"]}),
            json!({"modules":["hello","hello"]}),
            json!({"modules":["a-b"]}),
            json!({"modules":[false]}),
        ] {
            assert!(names(&invalid).is_err());
        }
    }
}
