"""Native navigation and action contract, including SSE and no-script fallback."""
import http.client
import tempfile
from pathlib import Path

ns = {"__file__": str(Path(__file__).with_name("smoke.py"))}
exec(Path(ns["__file__"]).read_text().split('if "--auth" in sys.argv:')[0], ns)
server, call = ns["server"], ns["call"]

with tempfile.TemporaryDirectory() as directory:
    root = Path(directory)
    (root / "pages").mkdir()
    (root / "spark.json").write_text('{"db":"sqlite::memory:"}')
    (root / "schema.sql").write_text("CREATE TABLE likes (id INTEGER PRIMARY KEY, count INTEGER NOT NULL); INSERT INTO likes VALUES (1,0);")
    (root / "pages/_layout.html").write_text('<!doctype html><html><head><title>Test</title></head><body><header id="shell">Persistent shell</header><slot navigate></slot></body></html>')
    (root / "pages/index.html").write_text('''
<h1>Like button</h1>
<p id="count" data-spark-live data-spark-on="/api/like">{likes.count}</p>
<form method="post" action="/api/like" redirect="/">
 <button name="id" value="1">Like</button>
</form>
<form method="get" action="/"><button name="mode" value="top">Top</button></form>
<p id="mode">{mode}</p>
<spark-ssr live />
<spark-ssr>
 likes = SELECT count FROM likes WHERE id = 1 LIMIT 1
 POST /api/like -> UPDATE likes SET count = count + 1 WHERE id = :body.id
</spark-ssr>
''')
    (root / "pages/standalone.html").write_text('''<!doctype html><html><head><title>Standalone</title></head><body>
<form navigate method="post" action="/api/like" redirect="/standalone"><button name="id" value="1">Like</button></form>
</body></html>''')
    (root / "pages/plain.html").write_text('<!doctype html><html><head><title>Plain</title></head><body><p>Plain HTML</p></body></html>')
    with server(root) as host:
        status, _, html = call(host, "GET", "/")
        assert status == 200 and 'id="count"' in html and '>0</p>' in html
        assert 'data-spark-outlet' in html and '/__spark/navigation.js' in html
        assert 'name="_redirect" value="/"' in html
        status, _, html = call(host, "GET", "/?mode=top")
        assert status == 200 and 'id="mode">top</p>' in html
        stream = http.client.HTTPConnection(host, timeout=6)
        try:
            stream.request("GET", "/__spark/live")
            events = stream.getresponse()
            assert events.readline().strip() == b"event: ready"
            assert events.readline().strip() == b"data: connected"
            assert events.readline() == b"\n"
            status, headers, _ = call(host, "POST", "/api/like", {"id": "1", "_redirect": "/"})
            assert status == 303 and headers["location"] == "/", headers
            assert events.readline().strip() == b"event: change"
            assert events.readline().strip() == b"data: /api/like"
            assert '>1</p>' in call(host, "GET", "/")[2]
        finally:
            stream.close()
        status, _, html = call(host, "GET", "/standalone")
        assert status == 200 and 'data-spark-outlet' in html and '/__spark/navigation.js' in html
        assert 'data-spark-outlet' not in call(host, "GET", "/plain")[2]
        assert '/__spark/navigation.js' not in call(host, "GET", "/plain")[2]
print("PASS: native form GET/POST, SSE invalidation, standalone navigation and normal HTML fallback")
