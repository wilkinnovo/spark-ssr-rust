"""Custom module workflow: registration, rendering, reload and portable build."""
import json
import os
from pathlib import Path
import shutil
import signal
import socket
import subprocess
import tempfile
from time import monotonic, sleep

ns = {"__file__": str(Path(__file__).with_name("smoke.py"))}
exec(Path(ns["__file__"]).read_text().split('if "--auth" in sys.argv:')[0], ns)
call, engine, server = ns["call"], ns["ENGINE"], ns["server"]

def wait_page(host, expected, timeout=240):
    deadline = monotonic() + timeout
    while monotonic() < deadline:
        try:
            status, _, body = call(host, "GET", "/")
            if status == 200 and expected in body:
                return
        except (OSError, TimeoutError):
            pass
        sleep(0.25)
    raise AssertionError(f"Page did not render {expected}")

with tempfile.TemporaryDirectory(prefix="spark modules ") as folder:
    base = Path(folder)
    os.environ["HOME"] = str(base / "home")
    os.environ["XDG_CACHE_HOME"] = str(base / "cache")
    os.environ["PATH"] = "/nonexistent"
    for key in ("CARGO", "RUSTC", "RUSTUP_HOME", "CARGO_HOME", "CARGO_TARGET_DIR"):
        os.environ.pop(key, None)
    assert not shutil.which("cargo") and not shutil.which("rustc") and not shutil.which("cc")
    app = base / "app"
    (app / "pages").mkdir(parents=True)
    (app / "modules").mkdir()
    config = app / "spark.json"
    config.write_text(json.dumps({"db": "sqlite://./state.db", "modules": ["greeting"]}))
    module = app / "modules/greeting.rs"
    module.write_text('''use spark::{NativeRegistry, Result, json};

pub fn register(registry: &mut NativeRegistry) -> Result<()> {
    registry.add_source("greeting", |_| Ok(json!({"message":"Hello"})))?;
    registry.add_action("increment", |tx, _| {
        Ok(tx.execute("UPDATE counter SET total = total + 1", [])?)
    })?;
    Ok(())
}
''')
    (app / "modules/unused.rs").write_text("This file is not registered.")
    (app / "schema.sql").write_text(
        "CREATE TABLE IF NOT EXISTS counter(total INTEGER);"
        "INSERT INTO counter SELECT 0 WHERE NOT EXISTS (SELECT 1 FROM counter);"
    )
    (app / "pages/index.html").write_text('''<h1>{greeting.message}</h1>
<template each="row in counter"><p>{row.total}</p></template>
<spark-ssr>
  greeting = rust:greeting
  counter = SELECT total FROM counter
  POST /api/increment -> rust:increment
</spark-ssr>
''')
    corrupt = base / "wrong-sdk.tar.gz"
    corrupt.write_bytes(b"invalid compiler SDK")
    failed = subprocess.run([engine, "start", app],
                            env=dict(os.environ, SPARK_MODULE_SDK_ARCHIVE=str(corrupt)),
                            capture_output=True, text=True, timeout=10)
    assert failed.returncode and "checksum verification" in failed.stderr, failed
    assert not list((base / "cache").rglob("sdk.json"))
    with server(app) as host:
        assert "Hello" in call(host, "GET", "/")[2]
        assert call(host, "POST", "/api/increment", {})[0] == 303
        assert ">1<" in call(host, "GET", "/")[2]
    assert not (app / "Cargo.toml").exists()
    assert not (app / "src").exists()
    assert not (app / ".spark/native/Cargo.toml").exists()
    assert not (app / ".spark/native/Cargo.lock").exists()
    assert not list((base / "cache").rglob("cargo"))
    assert list((app / ".spark/native").glob("spark-app-*"))
    cached = list((app / ".spark/native").glob("spark-app-*"))[0]
    timestamp = cached.stat().st_mtime_ns
    # Unchanged modules are not recompiled by another ordinary command.
    subprocess.run([engine, "db", "diff", app], check=True)
    assert cached.stat().st_mtime_ns == timestamp

    # No module-specific commands: use normal CLI for schema and static export.
    subprocess.run([engine, "db", "diff", app], check=True)
    subprocess.run([engine, "build", app], check=True)
    assert "Hello" in (app / "dist-html/index.html").read_text()

    # The normal dev process restarts with the newly compiled module.
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    child = subprocess.Popen(
        [engine, "dev", app],
        env=dict(os.environ, PORT=str(port)),
        start_new_session=True,
    )
    try:
        host = f"127.0.0.1:{port}"
        wait_page(host, "Hello")
        module.write_text(module.read_text().replace('"Hello"', '"Updated"'))
        wait_page(host, "Updated")
    finally:
        os.killpg(child.pid, signal.SIGINT)
        child.wait(timeout=20)

    subprocess.run([engine, "build", "--bundle", app], check=True)
    deploy = base / "deploy"
    deploy.mkdir()
    artifact = deploy / "spark"
    shutil.move(app / "dist-spark-ssr", artifact)
    shutil.rmtree(app)
    with subprocess.Popen(
        [artifact], cwd=deploy, env=dict(os.environ, PORT="0", PATH="/nonexistent"),
        stdout=subprocess.PIPE, text=True,
    ) as child:
        try:
            line = child.stdout.readline()
            assert line.startswith("Spark SSR HTML: "), line
            host = line.rsplit("/", 1)[-1].strip()
            assert "Updated" in call(host, "GET", "/")[2]
        finally:
            child.terminate()
            child.wait(timeout=10)

    # Module-free projects do not touch Cargo.
    plain = base / "plain"
    (plain / "pages").mkdir(parents=True)
    (plain / "pages/index.html").write_text("<h1>Plain</h1>")
    subprocess.run([engine, "build", plain], env=dict(os.environ, PATH="/nonexistent"), check=True)
    assert "Plain" in (plain / "dist-html/index.html").read_text()
    assert not (plain / ".spark/native").exists()

    # Adding the file and its registration to a running plain dev project
    # must work without restarting Spark manually.
    live = base / "live"
    (live / "pages").mkdir(parents=True)
    (live / "modules").mkdir()
    (live / "pages/index.html").write_text("<h1>Before module</h1>")
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    child = subprocess.Popen([engine, "dev", live], env=dict(os.environ, PORT=str(port)),
                             start_new_session=True)
    try:
        host = f"127.0.0.1:{port}"
        wait_page(host, "Before module")
        assert not (live / ".spark/native").exists()
        (live / "modules/greeting.rs").write_text("""use spark::{NativeRegistry, Result, json};
pub fn register(registry: &mut NativeRegistry) -> Result<()> {
  registry.add_source("greeting", |_| Ok(json!({"message":"Added live"})))
}
""")
        (live / "spark.json").write_text(json.dumps({"modules": ["greeting"]}))
        (live / "pages/index.html").write_text("<h1>{greeting.message}</h1>\n<spark-ssr>\n greeting = rust:greeting\n</spark-ssr>")
        wait_page(host, "Added&#32;live")
        assert not (live / ".spark/native/Cargo.toml").exists()
    finally:
        os.killpg(child.pid, signal.SIGINT)
        child.wait(timeout=20)

    # Bad registration is rejected before running compiler or unregistered code.
    for entries in [["../bad"], ["missing"]]:
        (plain / "spark.json").write_text(json.dumps({"modules": entries}))
        (plain / "modules").mkdir(exist_ok=True)
        result = subprocess.run(
            [engine, "start", plain], env=dict(os.environ, PATH="/nonexistent"),
            capture_output=True, text=True, timeout=10,
        )
        assert result.returncode != 0 and "Cargo" not in result.stderr, result

print("PASS: fresh HOME and empty PATH; module SDK, registration, data/action, cached build, reload, schema, export, portable bundle, and plain apps")
