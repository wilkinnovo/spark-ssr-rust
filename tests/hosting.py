"""TLS termination contract: exact external Host, Secure cookie, HSTS, CSRF."""
from pathlib import Path
import tempfile,json,http.client
ns={"__file__":str(Path(__file__).with_name("smoke.py"))}
exec(Path(ns["__file__"]).read_text().split('if "--auth" in sys.argv:')[0],ns)
server=ns["server"]
with tempfile.TemporaryDirectory() as d:
    root=Path(d);(root/"pages").mkdir()
    (root/"spark.json").write_text(json.dumps({"db":"sqlite::memory:","auth":{"mode":"guarded"},"externalOrigin":"https://spark.example.invalid","seed":{"users":"./users.json"}}))
    (root/"users.json").write_text('[{"email":"fixture@example.invalid","password":"fixture-password"}]')
    (root/"pages/index.html").write_text('<spark-ssr guard="session"/><h1>Private</h1>')
    with server(root) as host:
        def request(method,path,headers,body=None):
            c=http.client.HTTPConnection(host,timeout=4);c.request(method,path,body,headers);r=c.getresponse();out=(r.status,dict(r.getheaders()),r.read());c.close();return out
        assert request("GET","/",{"Host":"wrong.example.invalid"})[0]==403
        headers={"Host":"spark.example.invalid","Origin":"https://spark.example.invalid","Content-Type":"application/x-www-form-urlencoded"}
        assert request("POST","/api/login",{**headers,"Origin":"https://evil.example.invalid"},"email=fixture%40example.invalid&password=fixture-password")[0]==403
        status,received,_=request("POST","/api/login",headers,"email=fixture%40example.invalid&password=fixture-password")
        assert status==303 and "Secure" in received["set-cookie"] and received["strict-transport-security"]=="max-age=31536000",received
        cookie=received["set-cookie"].split(";",1)[0]
        assert request("GET","/",{"Host":"spark.example.invalid","Cookie":cookie})[0]==200
print("Reverse-proxy HTTPS contract passed without exposing a public listener")
