use spark_ssr_html_rust::{
    NativeRegistry, Result, build_bundle, dev, mounted_root, schema_plan_force, serve,
    serve_with_mode, static_build,
};
use std::{env, ffi::OsString, path::PathBuf};

const HELP: &str = "Usage: spark-ssr [root] | start [root] | dev [root] | build [root] | bundle [root] | db [diff|push] [--force] [root]";

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let head = args.next();
    let root =
        |path: Option<OsString>| path.map_or_else(env::current_dir, |p| Ok(PathBuf::from(p)));
    match head.as_ref().and_then(|s| s.to_str()) {
        Some("--help" | "help" | "-h") => {
            println!("{HELP}");
            Ok(())
        }
        Some("--version" | "-V") => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("start") => {
            let mut api = false;
            let mut html = false;
            let mut path = None;
            for arg in args {
                if arg == "--api" {
                    api = true;
                } else if arg == "--html" {
                    html = true;
                } else if path.replace(PathBuf::from(arg)).is_some() {
                    return Err("expected one app root".into());
                }
            }
            let path = match path {
                Some(p) => p,
                None => mounted_root()?.unwrap_or(env::current_dir()?),
            };
            serve_with_mode(path, NativeRegistry::default(), api, html).await
        }
        Some("dev") => dev(root(args.next())?).await,
        Some("build") => {
            let arg = args.next();
            if arg.as_ref().is_some_and(|s| s == "--bundle") {
                let path = root(args.next())?;
                let output = tokio::task::spawn_blocking(move || build_bundle(path)).await??;
                println!("Built {}", output.display());
                Ok(())
            } else {
                let path = root(arg)?;
                tokio::task::spawn_blocking(move || static_build(path)).await?
            }
        }
        Some("bundle") => {
            let path = root(args.next())?;
            let output = tokio::task::spawn_blocking(move || build_bundle(path)).await??;
            println!("Built {}", output.display());
            Ok(())
        }
        Some("db") => {
            let action = args.next();
            let apply = action.as_ref().is_some_and(|s| s == "push");
            let mut force = false;
            let mut path = None;
            for arg in action
                .into_iter()
                .filter(|a| a != "push" && a != "diff")
                .chain(args)
            {
                if arg == "--force" {
                    force = true;
                } else if path.replace(arg).is_some() {
                    return Err("expected a single application root".into());
                }
            }
            let path = root(path)?;
            tokio::task::spawn_blocking(move || schema_plan_force(path, apply, force)).await?
        }
        _ => {
            let path = match head {
                Some(p) => PathBuf::from(p),
                None => mounted_root()?.unwrap_or(env::current_dir()?),
            };
            serve(path, NativeRegistry::default()).await
        }
    }
}
