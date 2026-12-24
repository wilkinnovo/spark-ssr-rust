"""Black-box adaptations of upstream SSR security and schema/seed tests."""
import json,sqlite3,tempfile,http.client,subprocess,os
from pathlib import Path
ns={"__file__":str(Path(__file__).with_name("smoke.py"))}
exec(Path(ns["__file__"]).read_text().split('if "--auth" in sys.argv:')[0],ns)
server,call,engine=ns["server"],ns["call"],ns["ENGINE"]
with tempfile.TemporaryDirectory() as d:
    root=Path(d);(root/"pages").mkdir();(root/"seed").mkdir();(root/"jobs").mkdir()
    (root/"spark.json").write_text(json.dumps({"db":"sqlite://./db.sqlite","auth":{"mode":"guarded","signup":True},"seed":{"users":"./seed/users.json"},"dataEndpoints":True}))
    (root/"seed/users.json").write_text('[{"email":"owner@example.invalid","password":"password-owner"},{"email":"other@example.invalid","password":"password-other"}]')
    (root/"seed/notes.json").write_text('[{"body":"First","user_id":1,"nullable":null},{"body":"Second","user_id":1,"later":"present","nullable":null},{"body":"Third","user_id":2}]')
    (root/"schema.sql").write_text("CREATE TABLE IF NOT EXISTS audit(id INTEGER PRIMARY KEY)")
    (root/"pages/index.html").write_text('<h1>{session.email}</h1><spark-ssr table="notes" seed="./seed/notes.json" /><template each="n in notes"><p>{n.body}</p></template><form method="post" action="/api/notes"><input name="body" required><button>Add</button></form>')
    (root/"pages/guarded.html").write_text('<spark-ssr guard="perm.ok === 1" status="403" /><h1>{private.data}</h1><spark-ssr>\nperm = SELECT CASE WHEN :session.id=1 THEN 1 ELSE 0 END AS ok LIMIT 1\nGET /api/private -> private = SELECT \'protected\' AS data LIMIT 1\nPOST /api/mark -> INSERT INTO audit DEFAULT VALUES\n</spark-ssr>')
    (root/"pages/local.css").write_text("body{color:red}")
    (root/"jobs/secret.sql").write_text("SELECT 'not-public'")
    with server(root) as host:
        def login(who,password=None):
            return call(host,"POST","/api/login",{"email":who+"@example.invalid","password":password or "password-"+who})
        def authenticated(who):
            return login(who)[1]["set-cookie"].split(";",1)[0]
        owner,other=authenticated("owner"),authenticated("other")
        assert "First" not in call(host,"GET","/")[2]
        assert "First" in call(host,"GET","/",cookie=owner)[2] and "Third" not in call(host,"GET","/",cookie=owner)[2]
        assert "Third" in call(host,"GET","/",cookie=other)[2] and "First" not in call(host,"GET","/",cookie=other)[2]
        for path in ["/guarded?perm=1","/__spark/data/guarded.json?perm=1","/api/private?perm=1"]:
            assert call(host,"GET",path,cookie=other)[0]==403,(path,call(host,"GET",path,cookie=other))
            assert call(host,"GET",path,cookie=owner)[0]==200
        assert call(host,"POST","/api/mark",{},cookie=other)[0]==403
        assert call(host,"POST","/api/mark",{},cookie=owner)[0]==303
        assert call(host,"POST","/api/notes",{"body":"cross-origin"},origin="https://evil.example.invalid",cookie=owner)[0]==403
        for target in ["//evil.example.invalid","https://evil.example.invalid","/\\\\evil.example.invalid","/ok\r\nLocation: https://evil.example.invalid"]:
            status,headers,_=call(host,"POST","/api/notes",{"body":"safe","_redirect":target},cookie=owner)
            assert status==303 and headers["location"].startswith("/") and not headers["location"].startswith("//"),headers
        offset=owner.rfind(".")+2; forged=owner[:offset]+("a" if owner[offset]!="a" else "b")+owner[offset+1:]
        assert call(host,"GET","/api/notes",cookie=forged)[0]==401
        assert call(host,"GET","/api/notes?sort=body:desc%3BDROP%20TABLE%20notes",cookie=owner)[0]==200
        for path in ["/spark.json","/schema.sql","/seed/users.json","/jobs/secret.sql","/pages/index.html","/%2e%2e/spark.json"]:
            assert call(host,"GET",path,cookie=owner)[0]==404,path
        assert "color:red" in call(host,"GET","/local.css")[2]
        with sqlite3.connect(root/"db.sqlite") as db:
            cols={row[1]:row[2] for row in db.execute("PRAGMA table_info(notes)")}
            assert cols["nullable"]=="TEXT" and cols["later"]=="TEXT"
            assert db.execute("SELECT count(*) FROM audit").fetchone()==(1,)
        assert call(host,"POST","/api/signup",{"email":"owner@example.invalid","password":"long-password"})[0]==409
        statuses=[login("other","bad-password")[0] for _ in range(11)]
        assert 429 in statuses,statuses
    # Missing runtime session secret must fail startup, and unknown guard
    # variables cannot be promoted from query-string input.
    env=dict(os.environ,PORT="0");env.pop("SESSION_SECRET",None)
    expect=subprocess.run([engine,root],env=env,capture_output=True,text=True,timeout=5)
    assert expect.returncode!=0 and "SESSION_SECRET" in expect.stderr,expect
    (root/"pages/guarded.html").write_text('<spark-ssr guard="unknown" /><h1>Protected</h1>')
    expect=subprocess.run([engine,root],env=dict(os.environ,PORT="0",SESSION_SECRET="fixture-secret-for-guard-check-123456"),capture_output=True,text=True,timeout=5)
    assert expect.returncode!=0 and "declared server binding" in expect.stderr,expect
print("Upstream-derived security and null/later-seed contracts passed")
