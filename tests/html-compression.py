"""Public HTML gzip negotiation leaves SSE and credentialed requests intact."""
import gzip
import http.client
import json
import tempfile
from pathlib import Path

ns = {"__file__": str(Path(__file__).with_name("smoke.py"))}
exec(Path(ns["__file__"]).read_text().split('if "--auth" in sys.argv:')[0], ns)
server = ns["server"]

def read(host, headers=None, path="/"):
    connection = http.client.HTTPConnection(host, timeout=5)
    try:
        connection.request("GET", path, headers=headers or {})
        response = connection.getresponse()
        return response.status, dict(response.getheaders()), response.read()
    finally:
        connection.close()

with tempfile.TemporaryDirectory() as directory:
    root = Path(directory)
    (root / "pages").mkdir()
    (root / "spark.json").write_text(json.dumps({"compressHtml": True}))
    (root / "pages/index.html").write_text(
        "<html><head><title>Public</title></head><body>"
        + "<p>Readable public market data</p>" * 1000
        + "</body></html>"
    )
    with server(root) as host:
        status, headers, original = read(host)
        assert status == 200 and "content-encoding" not in headers
        assert "Accept-Encoding" in headers["vary"]
        status, headers, compressed = read(host, {"Accept-Encoding": "br, gzip"})
        assert status == 200 and headers["content-encoding"] == "gzip"
        assert gzip.decompress(compressed) == original
        assert len(compressed) < len(original) / 5
        for encoding in ("identity", "gzip;q=0, *;q=1", "br", "gzip;q=invalid"):
            status, headers, body = read(host, {"Accept-Encoding": encoding})
            assert status == 200 and "content-encoding" not in headers and body == original
        for credentials in ({"Cookie": "session=abc"}, {"Authorization": "Bearer test"}):
            status, headers, body = read(host, {"Accept-Encoding": "gzip", **credentials})
            assert status == 200 and "content-encoding" not in headers
        c = http.client.HTTPConnection(host, timeout=5)
        try:
            c.request("GET", "/__spark/live", headers={"Accept-Encoding": "gzip"})
            response = c.getresponse()
            assert response.status == 200
            assert response.getheader("content-type") == "text/event-stream"
            assert not response.getheader("content-encoding")
            assert response.readline().strip() == b"event: ready"
        finally:
            c.close()
    (root / "spark.json").write_text("{}")
    with server(root) as host:
        status, headers, body = read(host, {"Accept-Encoding": "gzip"})
        assert status == 200 and "content-encoding" not in headers

print("PASS: public gzip is opt-in, negotiates correctly, and leaves SSE and credentials alone")
