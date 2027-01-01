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

fn engine() -> Result<PathBuf> {
    // npm puts the versioned SDK manifest beside bin/. The maintainer's
    // source build has the same manifest after building the release SDK.
    let exe = std::env::current_exe()?;
    for path in exe.ancestors().skip(1) {
        if path.join("module-sdk.json").is_file() {
            return Ok(path.to_owned());
        }
    }
    Err("Spark's compiler SDK manifest is missing; use the matching Spark SSR Rust package".into())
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
    source.push_str("\nfn main() -> spark::Result<()> {\n");
    source.push_str("    let mut registry = spark::NativeRegistry::default();\n");
    for index in 0..names.len() {
        source.push_str(&format!("    module_{index}::register(&mut registry)?;\n"));
    }
    source.push_str("    tokio::runtime::Builder::new_multi_thread().enable_all().build()?.block_on(spark::run_cli(registry, false))\n}\n");

    let engine = engine()?;
    let cache = root.join(".spark");
    dir(&cache)?;
    let project = cache.join("native");
    dir(&project)?;
    let sdk = crate::module_sdk::prepare(&engine, &root)?;
    let mut digest = Sha256::new();
    digest.update(sdk.digest.as_bytes());
    digest.update(source.as_bytes());
    // Hash the module tree, including nested files brought in with Rust's mod
    // and include directives. Ordinary page edits can reuse the native binary.
    let mut files = Vec::new();
    crate::files(&folder, &mut files)?;
    files.sort();
    for path in files {
        if path.symlink_metadata()?.file_type().is_file() {
            let name = path.as_os_str().as_encoded_bytes();
            let bytes = fs::read(&path)?;
            digest.update(name.len().to_le_bytes());
            digest.update(name);
            digest.update(bytes.len().to_le_bytes());
            digest.update(bytes);
        }
    }
    let hash = format!("{:x}", digest.finalize());
    let executable = project.join(format!("spark-app-{hash}"));
    if !executable.is_file() {
        use std::fs::OpenOptions;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(project.join("compile.lock"))?;
        lock.lock()?;
        if !executable.is_file() {
            let main = project.join(format!("main-{hash}.rs"));
            write_changed(&main, source.as_bytes())?;
            let output = project.join(format!(".spark-app-{hash}-{}", std::process::id()));
            let linker = sdk
                .root
                .join("toolchain/lib/rustlib/x86_64-unknown-linux-gnu/bin/gcc-ld/ld.lld");
            let status = Command::new(sdk.root.join("toolchain/bin/rustc"))
                .args(["--edition=2024", "--crate-name", "spark_app"])
                .args([
                    "-C",
                    "opt-level=2",
                    "-C",
                    "strip=symbols",
                    "-C",
                    "linker-flavor=ld",
                ])
                .arg("-C")
                .arg(format!("linker={}", linker.display()))
                .arg("-C")
                .arg(format!(
                    "link-arg={}",
                    sdk.root.join("native/Scrt1.o").display()
                ))
                .args([
                    "-C",
                    "link-arg=--dynamic-linker=/lib64/ld-linux-x86-64.so.2",
                ])
                .arg("-L")
                .arg(format!("dependency={}", sdk.root.join("deps").display()))
                .arg("-L")
                .arg(format!("native={}", sdk.root.join("native").display()))
                .arg("-L")
                .arg(format!("native={}", sdk.root.join("system").display()))
                .arg("--extern")
                .arg(format!("spark={}", sdk.spark.display()))
                .arg("--extern")
                .arg(format!("tokio={}", sdk.tokio.display()))
                .arg(&main)
                .arg("-o")
                .arg(&output)
                .status()?;
            if !status.success() {
                let _ = fs::remove_file(&output);
                return Err("Spark Rust module build failed; see compiler output above".into());
            }
            fs::rename(&output, &executable)?;
        }
    }
    // Replace the base process so signals, ports and the dev watcher work normally.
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
