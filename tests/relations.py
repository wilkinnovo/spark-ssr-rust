"""Adapt the upstream relation fixture, adding exposure and owner isolation assertions."""
import sqlite3, tempfile, json
from pathlib import Path
ns={"__file__":str(Path(__file__).with_name("smoke.py"))}
exec(Path(ns["__file__"]).read_text().split('if "--auth" in sys.argv:')[0],ns)
server,call=ns["server"],ns["call"]
with tempfile.TemporaryDirectory() as directory:
    root=Path(directory)
    (root/"pages/post").mkdir(parents=True)
    (root/"spark.json").write_text(json.dumps({"db":"sqlite://./db.sqlite","dataEndpoints":True}))
    (root/"schema.sql").write_text("CREATE TABLE IF NOT EXISTS posts(id INTEGER PRIMARY KEY,title TEXT); INSERT OR IGNORE INTO posts VALUES(1,'Hello'),(2,'Second');")
    (root/"pages/index.html").write_text('<template each="p in posts"><h1>{p.title}</h1><template each="c in p.comments"><p>{c.body}</p></template></template><spark-ssr>posts = SELECT * FROM posts ORDER BY id</spark-ssr>')
    (root/"pages/post/[id].html").write_text('<h1 id="t">{post.title}</h1><template each="c in post.comments"><p class="c">{c.body}</p></template><spark-ssr>post = SELECT * FROM posts WHERE id=:id LIMIT 1</spark-ssr>')
    with server(root) as host:
        db=sqlite3.connect(root/"db.sqlite")
        assert {"id","post_id","body"} <= {row[1] for row in db.execute("PRAGMA table_info(comments)")}
        db.execute("INSERT INTO comments(post_id,body) VALUES(1,'first'),(1,'second'),(2,'other')")
        db.commit()
        output=call(host,"GET","/post/1")[2]
        assert "Hello" in output and ">first<" in output and ">second<" in output and ">other<" not in output,output
        output=call(host,"GET","/")[2]
        assert output.index(">first<") < output.index(">Second<") < output.index(">other<")
        assert call(host,"GET","/api/comments")[0]==404
        assert call(host,"POST","/api/comments",{"post_id":1,"body":"write"})[0]==404
        db.close()
print("SQLite inferred relation and no unintended CRUD route passed")
with tempfile.TemporaryDirectory() as directory:
    root=Path(directory)
    (root/"pages").mkdir()
    (root/"spark.json").write_text(json.dumps({"db":"sqlite://./db.sqlite","auth":{"mode":"guarded","signup":True},"dataEndpoints":True,"seed":{"users":"./users.json","comments":"./comments.json"}}))
    (root/"users.json").write_text('[{"email":"one@example.invalid","password":"password-one"},{"email":"two@example.invalid","password":"password-two"}]')
    (root/"comments.json").write_text('[{"post_id":1,"body":"first-private","user_id":1},{"post_id":1,"body":"second-private","user_id":2}]')
    (root/"schema.sql").write_text("CREATE TABLE IF NOT EXISTS posts(id INTEGER PRIMARY KEY,title TEXT); INSERT OR IGNORE INTO posts VALUES(1,'Hello');")
    (root/"pages/index.html").write_text('<h1>{post.title}</h1><template each="c in post.comments"><p>{c.body}</p></template><spark-ssr>post = SELECT * FROM posts WHERE id=1 LIMIT 1</spark-ssr>')
    with server(root) as host:
        assert "private" not in call(host,"GET","/")[2]
        for who,own,other in [("one","first-private","second-private"),("two","second-private","first-private")]:
            status,headers,_=call(host,"POST","/api/login",{"email":who+"@example.invalid","password":"password-"+who})
            assert status==303
            cookie=headers["set-cookie"].split(";",1)[0]
            page=call(host,"GET","/",cookie=cookie)[2]
            assert own in page and other not in page,page
            data=json.loads(call(host,"GET","/__spark/data/index.json",cookie=cookie)[2])
            assert [row["body"] for row in data["post"]["comments"]]==[own],data
print("Scoped relation data is isolated in both HTML and page JSON")
