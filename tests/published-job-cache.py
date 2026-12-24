"""Staged background processing must not invalidate public snapshots until published."""
import json
import sqlite3
import tempfile
import time
from pathlib import Path

ns = {"__file__": str(Path(__file__).with_name("smoke.py"))}
exec(Path(ns["__file__"]).read_text().split('if "--auth" in sys.argv:')[0], ns)
server, call = ns["server"], ns["call"]

with tempfile.TemporaryDirectory() as directory:
    root = Path(directory)
    for name in ("pages", "jobs"):
        (root / name).mkdir()
    (root / "spark.json").write_text(json.dumps({"db": "sqlite://./dev.db"}))
    (root / "schema.sql").write_text("""
        CREATE TABLE staging(n INTEGER);
        INSERT INTO staging VALUES (0);
        CREATE TABLE publication(revision INTEGER);
        INSERT INTO publication VALUES (0);
    """)
    (root / "jobs/prepare.sql").write_text("""
        UPDATE staging SET n=n+1;
        UPDATE publication SET revision=revision+1 WHERE (SELECT n FROM staging)%10=0;
    """)
    (root / "pages/index.html").write_text("""
        <h1>{publication.revision}</h1><p>{random.n}</p>
        <spark-ssr job="prepare" every="200ms" notify="SELECT revision FROM publication" />
        <spark-ssr cache="60">
          publication = SELECT revision FROM publication LIMIT 1
          random = SELECT random() AS n LIMIT 1
        </spark-ssr>
    """)
    with server(root) as host:
        first = call(host, "GET", "/")[2]
        assert "<h1>0</h1>" in first
        for _ in range(5):
            time.sleep(0.2)
            assert call(host, "GET", "/")[2] == first, "Staging invalidated the cached HTML"
        with sqlite3.connect(root / "dev.db") as db:
            assert db.execute("SELECT n FROM staging").fetchone()[0] >= 3
        deadline = time.monotonic() + 3
        while time.monotonic() < deadline:
            response = call(host, "GET", "/")[2]
            if "<h1>1</h1>" in response:
                assert response != first
                assert call(host, "GET", "/")[2] == response
                break
            time.sleep(0.08)
        else:
            raise AssertionError("Publication did not invalidate the cached HTML")

print("PASS: repeated staging transactions retain the snapshot, published revision invalidates it")
