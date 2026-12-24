"""HTTP multipart compatibility test using the upstream Spark SSR cookbook page."""
import base64
import http.client
import json
import os
from pathlib import Path
import shutil
import tempfile

namespace = {"__file__": str(Path(__file__).with_name("smoke.py"))}
exec(Path(namespace["__file__"]).read_text().split('if "--auth" in sys.argv:')[0], namespace)
server = namespace["server"]
root = Path(__file__).resolve().parents[1]
source = root / "tests/fixtures/upload.html"
png = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aU1sAAAAASUVORK5CYII=")


def send(host, method, path, body=None, mime=None, cookie=None, origin=None):
    conn = http.client.HTTPConnection(host, timeout=5)
    try:
        headers = {}
        if mime:
            headers["Content-Type"] = mime
        if body is not None:
            headers["Origin"] = origin or "http://" + host
        if cookie:
            headers["Cookie"] = cookie
        conn.request(method, path, body, headers)
        response = conn.getresponse()
        return response.status, dict(response.getheaders()), response.read()
    finally:
        conn.close()


def upload(host, filename, data, cookie=None, origin=None):
    boundary = "spark-compat-test-boundary"
    frame = (f"--{boundary}\r\nContent-Disposition: form-data; name=\"caption\"\r\n\r\nPhoto\r\n"
             f"--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\n"
             "Content-Type: image/png\r\n\r\n").encode()
    frame += data + f"\r\n--{boundary}--\r\n".encode()
    return send(host,"POST","/api/photos",frame,"multipart/form-data; boundary="+boundary,cookie,origin)


def login(host, account):
    status, headers, _ = send(host, "POST", "/api/login",
                              f"email={account}%40example.invalid&password=testing-{account}",
                              "application/x-www-form-urlencoded")
    assert status == 303
    return headers["set-cookie"].split(";",1)[0]


with tempfile.TemporaryDirectory() as folder:
    app = Path(folder)
    (app / "pages").mkdir()
    shutil.copy2(source, app / "pages/index.html")
    (app / "spark.json").write_text(json.dumps({"db":"sqlite::memory:", "maxBodyMb":1, "uploads":{"public":True}}))
    with server(app) as host:
        assert upload(host,"fake.png",b"<html>not an image</html>")[0] == 415
        assert upload(host,"cross.png",png,origin="https://elsewhere.example")[0] == 403
        assert upload(host,"large.png",png+b"x"*1024*1024)[0] == 413
        assert upload(host,"../../test.html",png)[0] == 303
        status, _, raw = send(host,"GET","/api/photos")
        assert status == 200
        rows = json.loads(raw)
        assert len(rows) == 1
        url = rows[0]["url"]
        assert url.startswith("/uploads/") and ".." not in url and ".html" not in url
        status, headers, body = send(host,"GET",url)
        assert status == 200 and body == png
        assert headers["content-type"] == "image/png" and headers["x-content-type-options"] == "nosniff"
        assert headers["content-disposition"] == "inline"
        assert ('src="' + url + '"').encode() in send(host,"GET","/")[2]
    (app / "seed").mkdir()
    (app / "seed/users.json").write_text(json.dumps([
        {"email": f"{name}@example.invalid", "password": f"testing-{name}"}
        for name in ["first", "second"]
    ]))
    (app / "spark.json").write_text(json.dumps({
        "db":"sqlite::memory:", "uploads":{"public":False},
        "auth":{"mode":"guarded"}, "seed":{"users":"./seed/users.json"},
    }))
    with server(app) as host:
        first, second = login(host,"first"), login(host,"second")
        assert upload(host,"x.png",png)[0] == 401
        assert upload(host,"mine.png",png,first)[0] == 303
        url = json.loads(send(host,"GET","/api/photos",cookie=first)[2])[0]["url"]
        assert send(host,"GET",url,cookie=first)[0] == 200
        assert send(host,"GET",url,cookie=second)[0] == 404
        assert send(host,"GET",url)[0] == 404
print("PASS: unmodified upstream upload page, validated multipart, URL binding, body limits and owner-only downloads")
