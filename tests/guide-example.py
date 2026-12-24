"""Exercise the developer guide's actual sample through its public endpoints."""
import http.client
import json
import os
import shutil
import sqlite3
import tempfile
from pathlib import Path

ns = {"__file__": str(Path(__file__).with_name("smoke.py"))}
exec(Path(ns["__file__"]).read_text().split('if "--auth" in sys.argv:')[0], ns)
server, call = ns["server"], ns["call"]
source = Path(os.environ.get("SPARK_GUIDE_EXAMPLE", Path(__file__).resolve().parents[1] / "examples" / "html-mode-guide"))

with tempfile.TemporaryDirectory() as folder:
    root = Path(folder) / "app"
    shutil.copytree(source, root)
    with server(root) as host:
        status, headers, body = call(host, "GET", "/")
        assert status == 200 and "The&#32;Hobbit" in body
        assert '/__spark/navigation.js' in body and '/__spark/panels.js' in body
        assert call(host, "GET", "/books/2")[0] == 200
        assert call(host, "GET", "/books/999999")[0] == 404
        assert call(host, "GET", "/about")[0] == 200
        data = json.loads(call(host, "GET", "/api/shelf?q=hobbit")[2])
        assert len(data) == 1 and data[0]["title"] == "The Hobbit"
        stream = http.client.HTTPConnection(host, timeout=6)
        try:
            stream.request("GET", "/__spark/live")
            resp = stream.getresponse()
            assert resp.readline().strip() == b"event: ready"
            assert resp.readline().strip() == b"data: connected"
            assert resp.readline() == b"\n"
            assert call(host, "POST", "/api/books/add", {"title": "Test book", "author": "Test author", "_redirect": "/"})[0] == 303
            assert resp.readline().strip() == b"event: change"
            assert resp.readline().strip() == b"data: /api/books/add"
        finally:
            stream.close()
        assert "Test&#32;book" in call(host, "GET", "/")[2]
        assert call(host, "POST", "/api/books/toggle", {"id": 3})[0] == 303
        assert json.loads(call(host, "GET", "/api/shelf?q=Test")[2])[0]["finished"] == 1
        status = call(host, "POST", "/api/books/add", {"title": " ", "author": "Test"})[0]
        assert status == 422
        with sqlite3.connect(root / "shelf.db") as db:
            assert db.execute("SELECT count(*) FROM shelf_events").fetchone()[0] == 1
            assert db.execute("SELECT count(*) FROM books").fetchone()[0] == 3
print("PASS: guide sample routing, components, filtered SQL API, native forms, live SSE, transactional job and SQL validation")
