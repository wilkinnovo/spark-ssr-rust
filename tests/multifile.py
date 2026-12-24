"""Two distinct named file inputs through generated CRUD and custom SQL."""
import tempfile,json,http.client,sqlite3
from pathlib import Path
ns={"__file__":str(Path(__file__).with_name("smoke.py"))}
exec(Path(ns["__file__"]).read_text().split('if "--auth" in sys.argv:')[0],ns)
server,call=ns["server"],ns["call"]
with tempfile.TemporaryDirectory() as d:
    root=Path(d);(root/"pages").mkdir()
    (root/"spark.json").write_text('{"db":"sqlite://./data.db","uploads":{"public":true,"attachments":true}}')
    (root/"pages/index.html").write_text('<spark-ssr table="docs"/><form action="/api/docs" method="post" enctype="multipart/form-data"><input name="title" required><input name="cover" type="file" required><input name="attachment" type="file" required></form><spark-ssr>POST /api/custom -> INSERT INTO docs(title,cover,attachment) VALUES(:body.title,:file.cover,:body.attachment)</spark-ssr>')
    with server(root) as host:
        def upload(path,title,fields=("cover","attachment")):
            boundary="multi-fixture";parts=[f'--{boundary}\r\nContent-Disposition: form-data; name="title"\r\n\r\n{title}\r\n']
            for name in fields:parts.append(f'--{boundary}\r\nContent-Disposition: form-data; name="{name}"; filename="{name}.txt"\r\nContent-Type: text/plain\r\n\r\n{name} contents\r\n')
            parts.append(f'--{boundary}--\r\n')
            c=http.client.HTTPConnection(host,timeout=5)
            c.request("POST",path,"".join(parts).encode(),{"Content-Type":f"multipart/form-data; boundary={boundary}","Origin":"http://"+host})
            r=c.getresponse();status=r.status;r.read();c.close();return status
        assert upload("/api/docs","")==422
        with sqlite3.connect(root/"data.db") as db:assert db.execute("SELECT count(*) FROM __spark_uploads").fetchone()==(0,)
        assert upload("/api/docs","Generated")==303
        assert upload("/api/custom","Custom")==303
        rows=json.loads(call(host,"GET","/api/docs")[2]);assert len(rows)==2
        for row in rows:
            assert call(host,"GET",row["cover"])[2]=="cover contents"
            assert call(host,"GET",row["attachment"])[2]=="attachment contents"
        assert upload("/api/docs","Bad",("unknown","attachment"))==415
        with sqlite3.connect(root/"data.db") as db:assert db.execute("SELECT count(*) FROM __spark_uploads").fetchone()==(4,)
print("Atomic named multi-file generated CRUD and custom SQL passed")
