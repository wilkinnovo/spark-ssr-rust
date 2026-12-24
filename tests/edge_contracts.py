"""Zero-config root routing, typed component props, API modes and URL data."""
from pathlib import Path
from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
import tempfile,threading,json,http.client,subprocess,os
ns={"__file__":str(Path(__file__).with_name("smoke.py"))}
exec(Path(ns["__file__"]).read_text().split('if "--auth" in sys.argv:')[0],ns)
server,call,engine=ns["server"],ns["call"],ns["ENGINE"]
with tempfile.TemporaryDirectory() as d:
    root=Path(d);(root/"components").mkdir();(root/"item").mkdir()
    (root/"index.html").write_text('<title>Root</title><div import="/components/card" item="{thing}"></div><spark-ssr>thing = SELECT \'Object title\' AS title LIMIT 1</spark-ssr>')
    (root/"components/card.html").write_text('<style>:host {display:block} h2 {color:green}</style><h2>{item.title}</h2>')
    (root/"item/[id].html").write_text('<h1>{path}</h1><p>{id}</p>')
    (root/"404.html").write_text('<h1>Root not found</h1>')
    (root/"item/style.css").write_text("h1{color:red}")
    with server(root) as host:
        body=call(host,"GET","/")[2];assert "Object&#32;title" in body and "components.css" in body,body
        assert '@scope ([data-spark-component="card"])' in call(host,"GET","/__spark/components.css")[2]
        assert call(host,"GET","/item/hello%2Dworld")[0]==200
        assert "hello-world" in call(host,"GET","/item/hello%2Dworld")[2]
        assert call(host,"GET","/item/%2E%2E")[0]==404
        assert call(host,"GET","/404")[0]==404
        assert "Root not found" in call(host,"GET","/missing")[2]
        assert "color:red" in call(host,"GET","/item/style.css")[2]
    assert (root/"dev.db").exists()
with tempfile.TemporaryDirectory() as d:
    root=Path(d);(root/"api").mkdir()
    (root/"spark.json").write_text('{"api":true}')
    (root/"api/stats.html").write_text('<spark-ssr>GET → SELECT 7 AS n LIMIT 1</spark-ssr>')
    with server(root) as host:
        assert json.loads(call(host,"GET","/api/stats")[2])=={"n":7}
        assert json.loads(call(host,"GET","/api/health")[2])=={"ok":True}
        assert "/api/stats" in json.loads(call(host,"GET","/")[2])["api"]
with tempfile.TemporaryDirectory() as d:
    root=Path(d);(root/"pages").mkdir()
    (root/"spark.json").write_text('{"api":"hybrid"}')
    (root/"pages/index.html").write_text('<h1>{n.value}</h1><spark-ssr>n = SELECT 7 AS value LIMIT 1</spark-ssr>')
    with server(root) as host:
        assert "<h1>7</h1>" in call(host,"GET","/")[2]
        c=http.client.HTTPConnection(host);c.request("GET","/",headers={"Accept":"application/json"});r=c.getresponse();assert r.status==200 and json.loads(r.read())["n"]=={"value":7};c.close()
seen=[]
class Origin(BaseHTTPRequestHandler):
    def log_message(self,*_):pass
    def do_GET(self):
        seen.append(self.path);self.send_response(200);self.send_header("Content-Type","application/json");self.end_headers();self.wfile.write(json.dumps({"path":self.path}).encode())
origin=ThreadingHTTPServer(("127.0.0.1",0),Origin);thread=threading.Thread(target=origin.serve_forever,daemon=True);thread.start()
try:
    with tempfile.TemporaryDirectory() as d:
        root=Path(d);(root/"pages/search").mkdir(parents=True)
        base=f"http://127.0.0.1:{origin.server_port}"
        (root/"spark.json").write_text(json.dumps({"httpSources":[base]}))
        (root/"pages/index.html").write_text("<h1>Search</h1>")
        (root/"pages/search/[slug].html").write_text(f'<h1>{{remote.path}}</h1><spark-ssr>remote = {base}/items/:slug?q=:query.term</spark-ssr>')
        with server(root) as host:
            assert call(host,"GET","/search/alpha?term=one%26two")[0]==200
            assert seen[-1]=="/items/alpha?q=one%26two",seen
            assert call(host,"GET","/search/beta?term=other")[0]==200
            assert seen[-1]=="/items/beta?q=other",seen
            assert call(host,"GET","/search/alpha?term=..%2Fadmin")[0]==500
            assert len(seen)==2
finally:origin.shutdown();origin.server_close();thread.join(2)
print("Root pages, object props/scoped CSS, API-only/hybrid and bounded URL params passed")
