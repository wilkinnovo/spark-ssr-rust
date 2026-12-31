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

def wait_page(host, expected, timeout=120):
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
    with server(app) as host:
        assert "Hello" in call(host, "GET", "/")[2]
        assert call(host, "POST", "/api/increment", {})[0] == 303
        assert ">1<" in call(host, "GET", "/")[2]
    assert not (app / "Cargo.toml").exists()
    assert not (app / "src").exists()
    assert (app / ".spark/native/Cargo.toml").is_file()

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

    # Bad registration is rejected before running compiler or unregistered code.
    for entries in [["../bad"], ["missing"]]:
        (plain / "spark.json").write_text(json.dumps({"modules": entries}))
        (plain / "modules").mkdir(exist_ok=True)
        result = subprocess.run(
            [engine, "start", plain], env=dict(os.environ, PATH="/nonexistent"),
            capture_output=True, text=True, timeout=10,
        )
        assert result.returncode != 0 and "Cargo" not in result.stderr, result

print("PASS: module registration, data/action, reload, schema, export, bundle without compiler, and plain apps")
