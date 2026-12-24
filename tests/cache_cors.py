"""Cache invalidation and explicit noncredentialed CORS policy."""
import http.client,json,tempfile
from pathlib import Path
ns={"__file__":str(Path(__file__).with_name("smoke.py"))}
exec(Path(ns["__file__"]).read_text().split('if "--auth" in sys.argv:')[0],ns)
server,call=ns["server"],ns["call"]
with tempfile.TemporaryDirectory() as directory:
    root=Path(directory);(root/"pages").mkdir()
    (root/"spark.json").write_text(json.dumps({"db":"sqlite::memory:","cors":["https://app.example.invalid"]}))
    (root/"schema.sql").write_text("CREATE TABLE items(id INTEGER PRIMARY KEY,title TEXT)")
    (root/"pages/index.html").write_text('<h1>{random.n}</h1><template each="t in list"><p>{t.title}</p></template><spark-ssr cache="60">\nrandom = SELECT random() AS n LIMIT 1\nlist = SELECT title FROM items\nPOST /api/add -> INSERT INTO items(title) VALUES(:body.title)\n</spark-ssr>')
    with server(root) as host:
        first=call(host,"GET","/")[2]
        assert call(host,"GET","/")[2]==first
        # A new URL filter not referenced in SQL must reuse the same bindings.
        assert call(host,"GET","/?unrelated=major")[2]==first
        assert call(host,"GET","/?unrelated=dex")[2]==first
        assert call(host,"POST","/api/add",{"title":"Changed"})[0]==303
        next=call(host,"GET","/")[2]
        assert next!=first and "Changed" in next and call(host,"GET","/")[2]==next
        assert call(host,"GET","/?unrelated=major")[2]==next
        def req(method,path,origin,cookie=None,body=None):
            c=http.client.HTTPConnection(host,timeout=4)
            headers={"Origin":origin}
            if cookie:headers["Cookie"]=cookie
            if body is not None:headers["Content-Type"]="application/json"
            c.request(method,path,body,headers);r=c.getresponse()
            s,h,b=r.status,dict(r.getheaders()),r.read();c.close()
            return s,h,b
        status,headers,_=req("OPTIONS","/api/add","https://app.example.invalid")
        assert status==204 and headers["access-control-allow-origin"]=="https://app.example.invalid" and "POST" in headers["access-control-allow-methods"]
        allowed=req("POST","/api/add","https://app.example.invalid",body='{"title":"Allowed"}'); assert allowed[0] in (200,201),allowed
        assert req("POST","/api/add","https://other.example.invalid",body='{"title":"Blocked"}')[0]==403
        assert req("POST","/api/add","https://app.example.invalid",cookie="session=unverified",body='{"title":"Blocked"}')[0]==403
        assert "Allowed" in call(host,"GET","/")[2] and "Blocked" not in call(host,"GET","/")[2]
print("Public binding cache invalidates on commit; explicit CORS preflight/JSON succeeds without credential bypass")
