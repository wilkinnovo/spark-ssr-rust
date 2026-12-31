use crate::{NativeRegistry, Result, build_bundle, dev, mounted_root, serve, serve_with_mode};
use std::{env, ffi::OsString, path::PathBuf};

const HELP: &str = "Usage: spark-ssr [root] | start [root] | dev [root] | build [root] | bundle [root] | db [diff|push] [--force] [root]";

pub async fn run_cli(native: NativeRegistry, compile_modules: bool) -> Result<()> {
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
            if compile_modules {
                crate::modules::launch(&path)?;
            }
            serve_with_mode(path, native, api, html).await
        }
        Some("dev") => dev(root(args.next())?).await,
        Some("build") => {
            let arg = args.next();
            if arg.as_ref().is_some_and(|s| s == "--bundle") {
                let path = root(args.next())?;
                if compile_modules {
                    crate::modules::launch(&path)?;
                }
                let output = tokio::task::spawn_blocking(move || build_bundle(path)).await??;
                println!("Built {}", output.display());
                Ok(())
            } else {
                let path = root(arg)?;
                if compile_modules {
                    crate::modules::launch(&path)?;
                }
                tokio::task::spawn_blocking(move || crate::cli::static_build_native(path, &native))
                    .await?
            }
        }
        Some("bundle") => {
            let path = root(args.next())?;
            if compile_modules {
                crate::modules::launch(&path)?;
            }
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
            if compile_modules {
                crate::modules::launch(&path)?;
            }
            tokio::task::spawn_blocking(move || {
                crate::cli::schema_plan_native(path, apply, force, &native)
            })
            .await?
        }
        _ => {
            let path = match head {
                Some(p) => PathBuf::from(p),
                None => mounted_root()?.unwrap_or(env::current_dir()?),
            };
            if compile_modules {
                crate::modules::launch(&path)?;
            }
            serve(path, native).await
        }
    }
}
