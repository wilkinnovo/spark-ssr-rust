//! Long-running application workers run in a process separate from the web server.
use crate::{NativeRegistry, Result};
use std::{
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
    time::Duration,
};

// Version-matched native libraries already included in Spark's compiler SDK.
// Modules can use them without a Cargo manifest or additional installation.
pub use base64;
pub use ring;
pub use rusqlite;
pub use rustls;
pub use serde_json;
pub use ureq;
pub use url;

pub type WorkerFn = fn(&WorkerContext) -> Result<()>;

#[derive(Default)]
struct Shutdown {
    stopping: Mutex<bool>,
    changed: Condvar,
}

impl Shutdown {
    fn request(&self) {
        let mut stopping = self.stopping.lock().unwrap_or_else(|e| e.into_inner());
        *stopping = true;
        self.changed.notify_all();
    }
}

/// An independent worker's application root, arguments and shutdown signal.
///
/// Workers open their own connections; they never hold Spark's web DB lock.
#[derive(Clone)]
pub struct WorkerContext {
    root: PathBuf,
    args: Vec<String>,
    shutdown: Arc<Shutdown>,
}

impl WorkerContext {
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Arguments following `--` in the worker command.
    pub fn args(&self) -> &[String] {
        &self.args
    }

    pub fn is_stopping(&self) -> bool {
        *self
            .shutdown
            .stopping
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Wait until the next iteration or a shutdown signal.
    /// Returns false when the worker should finish.
    pub fn wait(&self, duration: Duration) -> bool {
        let stopping = self
            .shutdown
            .stopping
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (stopping, _) = self
            .shutdown
            .changed
            .wait_timeout_while(stopping, duration, |stopping| !*stopping)
            .unwrap_or_else(|e| e.into_inner());
        !*stopping
    }
}

pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.as_bytes()[0].is_ascii_alphabetic()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

fn private_directory(path: &Path) -> Result<()> {
    match fs::create_dir(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    if !path.symlink_metadata()?.file_type().is_dir() {
        return Err(format!("not a regular worker directory: {}", path.display()).into());
    }
    Ok(())
}

fn lock_worker(root: &Path, name: &str) -> Result<File> {
    let spark = root.join(".spark");
    private_directory(&spark)?;
    let workers = spark.join("workers");
    private_directory(&workers)?;
    let path = workers.join(format!("{name}.lock"));
    if let Ok(meta) = path.symlink_metadata() {
        if !meta.file_type().is_file() {
            return Err("worker lock must be a regular file".into());
        }
    }
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let lock = options.open(path)?;
    lock.try_lock()
        .map_err(|e| format!("worker {name} is already running or cannot lock: {e}"))?;
    Ok(lock)
}

#[cfg(unix)]
fn shutdown_signal() -> Result<impl std::future::Future<Output = Result<()>>> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => (),
            _ = terminate.recv() => (),
        }
        Ok(())
    })
}

#[cfg(not(unix))]
fn shutdown_signal() -> Result<impl std::future::Future<Output = Result<()>>> {
    Ok(async { Ok(tokio::signal::ctrl_c().await?) })
}

/// Run exactly one registered worker. No HTTP listener or web jobs are started.
pub(crate) async fn run(
    root: PathBuf,
    registry: &NativeRegistry,
    name: &str,
    args: Vec<String>,
) -> Result<()> {
    if !valid_name(name) {
        return Err("invalid worker name".into());
    }
    let worker = registry
        .worker(name)
        .ok_or_else(|| format!("unknown Spark worker: {name}"))?;
    let root = root.canonicalize()?;
    let lock = lock_worker(&root, name)?;
    std::env::set_current_dir(&root)?;
    let shutdown = Arc::new(Shutdown::default());
    let context = WorkerContext {
        root,
        args,
        shutdown: Arc::clone(&shutdown),
    };

    // Install signal handlers before invoking app code, including fast-start workers.
    let signal = shutdown_signal()?;
    tokio::pin!(signal);
    let mut task = tokio::task::spawn_blocking(move || {
        let _lock = lock;
        worker(&context)
    });
    tokio::select! {
        result = &mut task => result?,
        signal_result = &mut signal => {
            shutdown.request();
            signal_result?;
            match tokio::time::timeout(Duration::from_secs(30), &mut task).await {
                Ok(result) => result?,
                Err(_) => {
                    eprintln!("Spark worker {name} did not stop within 30 seconds");
                    std::process::exit(1);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe_and_unique() {
        let mut registry = NativeRegistry::default();
        let worker = |_: &WorkerContext| Ok(());
        assert!(registry.add_worker("collector", worker).is_ok());
        assert!(registry.add_worker("collector", worker).is_err());
        for name in ["", "../x", "x/y", ".hidden", "1x", "a b", "a\\b"] {
            assert!(registry.add_worker(name, worker).is_err());
        }
    }

    #[test]
    fn shutdown_wakes_a_waiting_worker() {
        let shutdown = Arc::new(Shutdown::default());
        let context = WorkerContext {
            root: PathBuf::new(),
            args: vec![],
            shutdown: Arc::clone(&shutdown),
        };
        let waiter = std::thread::spawn(move || {
            assert!(!context.wait(Duration::from_secs(60)));
            assert!(context.is_stopping());
        });
        shutdown.request();
        waiter.join().unwrap();
    }
}
