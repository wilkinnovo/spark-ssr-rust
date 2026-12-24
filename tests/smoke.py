"""Functional protocol checks. The test, app, and server require no JS tooling."""
from contextlib import contextmanager
import http.client
import os
from pathlib import Path
import shutil
import secrets
import subprocess
import sys
import tempfile
from urllib.parse import urlencode
from time import monotonic, sleep

ROOT = Path(__file__).resolve().parents[1]
ENGINE = Path(os.environ.get("SPARK_TEST_BINARY", ROOT / "target/debug/spark-ssr-html-rust"))


@contextmanager
def server(app):
    with subprocess.Popen([ENGINE, app], env=dict(os.environ, PORT="0", SESSION_SECRET=secrets.token_hex(32)),
                          stdout=subprocess.PIPE, text=True) as process:
        try:
            started = process.stdout.readline()
            assert started.startswith("Spark SSR HTML: "), started
            host = started.rsplit("/", 1)[-1].strip()
            try:
                yield host
            finally:
                process.terminate()
        finally:
            process.wait(timeout=10)


def call(host, method, path, values=None, origin=None, cookie=None):
    c = http.client.HTTPConnection(host, timeout=5)
    try:
        headers = {}
        if values is not None:
            headers = {"Content-Type": "application/x-www-form-urlencoded",
                       "Origin": origin or "http://" + host}
        if cookie is not None:
            headers["Cookie"] = cookie
        c.request(method, path, urlencode(values) if values is not None else None, headers)
        response = c.getresponse()
        return response.status, dict(response.getheaders()), response.read().decode()
    finally:
        c.close()


def integration(app):
    with server(app) as host:
        status, headers, home = call(host, "GET", "/")
        assert status == 200 and '<iframe src="/board"' in home
        assert "script-src 'none'" in headers["content-security-policy"]
        assert "<script" not in home
        assert call(host, "GET", "/task/999999")[0] == 404
        assert call(host, "GET", "/app.js")[0] == 404
        assert call(host, "GET", "/seed/todos.json")[0] == 404
        assert call(host, "POST", "/api/todos/add", {"title": "foreign"}, "https://elsewhere.test")[0] == 403
        assert call(host, "POST", "/api/todos/add", {"title": " "})[0] == 422
        sse = http.client.HTTPConnection(host, timeout=6)
        try:
            sse.request("GET", "/__spark/live")
            stream = sse.getresponse()
            assert stream.getheader("content-type") == "text/event-stream"
            assert stream.readline().strip() == b"event: ready"
            assert stream.readline().strip() == b"data: connected"
            assert stream.readline() == b"\n"
            s, h, _ = call(host, "POST", "/api/todos/add", {"title": "<b>Smoke test</b>"})
            assert s == 303 and h["location"] == "/"
            assert stream.readline().strip() == b"event: change"
            assert stream.readline().strip() == b"data: /api/todos/add"
        finally:
            sse.close()
        status, _, board = call(host, "GET", "/board")
        assert status == 200 and 'content="3"' in board
        assert "&lt;b&gt;Smoke&#32;test&lt;/b&gt;" in board and "<b>Smoke test</b>" not in board
        assert "http-equiv" not in call(host, "GET", "/board?static=1")[2]
        assert "Task&#32;added" in call(host, "GET", "/activity")[2]
        s, h, _ = call(host, "POST", "/api/todos/toggle", {"id": 3, "_redirect": "/board?static=1"})
        assert s == 303 and h["location"] == "/board?static=1"
        assert "Complete" in call(host, "GET", "/task/3")[2]
    with server(app) as host:
        assert "Complete" in call(host, "GET", "/task/3")[2]
        assert call(host, "POST", "/api/todos/delete", {"id": 3})[0] == 303
        assert call(host, "GET", "/task/3")[0] == 404


if "--auth" in sys.argv:
    with server(ROOT / "examples/private") as host:
        assert call(host, "GET", "/")[:2][1]["location"] == "/login"
        assert call(host, "GET", "/__spark/live")[0] == 401
        assert call(host, "GET", "/?_auth=1&session.id=1")[0] == 303
        assert call(host, "POST", "/api/login", {"email": "demo@example.invalid", "password": "wrong"})[0] == 401
        status, headers, _ = call(host, "POST", "/api/login", {"email": "demo@example.invalid", "password": "local-spark-demo"})
        assert status == 303 and headers["location"] == "/"
        assert "HttpOnly" in headers["set-cookie"] and "SameSite=Lax" in headers["set-cookie"]
        cookie = headers["set-cookie"].split(";", 1)[0]
        assert call(host, "GET", "/", cookie=cookie + "x")[0] == 303
        page_status, _, page = call(host, "GET", "/", cookie=cookie)
        assert page_status == 200 and "Local&#32;Demo" in page and "Your account ID: 1" in page
        assert "local-spark-demo" not in page
        assert call(host, "POST", "/api/signup", {"email": "x@example.invalid", "password": "12345678"})[0] == 404
        assert "Max-Age=0" in call(host, "POST", "/api/logout", {}, cookie=cookie)[1]["set-cookie"]
    print("PASS: optional password auth, protected HTML/forms/SSE, and signed session checks")
elif "--native" in sys.argv:
    with server(ROOT / "examples/native") as host:
        assert "optional&#32;native&#32;Rust" in call(host, "GET", "/")[2]
        assert call(host, "POST", "/api/poke", {})[0] == 303
        text = call(host, "GET", "/")[2]
        assert "Recorded clicks: 1" in text and "Native job: 1" in text
        assert call(host, "GET", "/blocked")[0] == 403
    with tempfile.TemporaryDirectory() as path:
        app = Path(path)
        shutil.copytree(ROOT / "examples/native", app, dirs_exist_ok=True)
        (app/"spark.json").write_text('{"auth":{"mode":"guarded","provider":"rust:fixture"},"seed":{"users":"./users.json"}}')
        (app/"users.json").write_text('[{"email":"local-test@example.invalid","password":"test-fixture-only"}]')
        with server(app) as host:
            assert call(host,"POST","/api/auth/provider",{"assertion":"unverified"})[0]==401
            code,headers,_=call(host,"POST","/api/auth/provider",{"assertion":"fixture-verified"})
            assert code==303 and "HttpOnly" in headers["set-cookie"]
    print("PASS: opt-in compiled Rust data, form action, middleware, job and authentication provider")
else:
    with tempfile.TemporaryDirectory() as folder:
        app = Path(folder)
        for name in ["pages", "components", "public", "jobs", "seed"]:
            shutil.copytree(ROOT / name, app / name)
        for name in ["schema.sql", "spark.json"]:
            shutil.copy2(ROOT / name, app / name)
        integration(app)
        index = app / "pages/index.html"
        index.write_text(index.read_text().replace('every="1h"', 'every="1s"'))
        (app / "jobs/trim-audit.sql").write_text("INSERT INTO audit (event) VALUES ('Scheduled smoke');")
        with server(app) as host:
            deadline = monotonic() + 5
            while "Scheduled&#32;smoke" not in call(host, "GET", "/activity")[2]:
                assert monotonic() < deadline, "scheduled SQL job did not run"
                sleep(.1)
    print("PASS: HTML rendering, routes, scoped form origin checks, SQL, seeds, job hooks and timer, SSE, restart, and no JS serving")
