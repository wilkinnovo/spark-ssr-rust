"""A missing source must defer only that key, not the entire SQL queue."""
import json, sqlite3
from pathlib import Path
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Thread
from tempfile import TemporaryDirectory
from time import sleep, monotonic
ns={"__file__":str(Path(__file__).with_name("smoke.py"))}
exec(Path(ns["__file__"]).read_text().split('if "--auth" in sys.argv:')[0],ns)
server=ns["server"]
class Origin(BaseHTTPRequestHandler):
    seen=[]
    def log_message(self,*_):pass
    def do_GET(self):
        self.seen.append(self.path)
        if self.path.endswith("missing"):
            self.send_response(404);self.end_headers();return
        if self.path.endswith("limited"):
            self.send_response(429);self.end_headers();return
        self.send_response(200); self.send_header("Content-Type","application/json")
        self.end_headers(); self.wfile.write(b'{"price":42}')
with TemporaryDirectory() as directory:
    origin=ThreadingHTTPServer(("127.0.0.1",0),Origin)
    Thread(target=origin.serve_forever,daemon=True).start()
    root=Path(directory)
    for name in ["pages","jobs","queries"]:(root/name).mkdir()
    url=f"http://127.0.0.1:{origin.server_port}"
    (root/"spark.json").write_text(json.dumps({"db":"sqlite://./test.db","httpSources":[url]}))
    (root/"schema.sql").write_text("""CREATE TABLE IF NOT EXISTS queue(key TEXT PRIMARY KEY, state TEXT);
    INSERT OR IGNORE INTO queue VALUES('missing','pending'),('valid','pending'),('limited','pending');
    CREATE TABLE IF NOT EXISTS results(key TEXT PRIMARY KEY,price INTEGER);""")
    (root/"queries/next.sql").write_text("""SELECT key FROM queue WHERE state='pending'
    ORDER BY CASE key WHEN 'missing' THEN 0 WHEN 'valid' THEN 1 ELSE 2 END LIMIT 1;""")
    (root/"jobs/refresh.sql").write_text("""INSERT INTO results SELECT json_extract(request,'$.key'),json_extract(body,'$.price') FROM temp.spark_job_response;
    UPDATE queue SET state='done' WHERE key=(SELECT json_extract(request,'$.key') FROM temp.spark_job_response);""")
    (root/"jobs/missing.sql").write_text("""UPDATE queue SET state='missing' WHERE key=(SELECT json_extract(request,'$.key') FROM temp.spark_job_response) AND (SELECT json_extract(body,'$.status') FROM temp.spark_job_response)=404;""")
    (root/"pages/index.html").write_text(f"""<h1>Quotes</h1>
      <spark-ssr job="refresh" every="2s" fetch="{url}/:params.key"
        request="./queries/next.sql" on-missing="./jobs/missing.sql" />""")
    with server(root):
        deadline=monotonic()+12
        while monotonic()<deadline and "/limited" not in Origin.seen:sleep(.1)
        assert Origin.seen[:3]==["/missing","/valid","/limited"],Origin.seen
        d=sqlite3.connect(root/"test.db")
        assert dict(d.execute("SELECT key,state FROM queue"))=={"missing":"missing","valid":"done","limited":"pending"}
        assert d.execute("SELECT * FROM results").fetchall()==[("valid",42)]
        sleep(2.5)
        assert Origin.seen.count("/limited")==1,"429 must back off"
    origin.shutdown();origin.server_close()
print("PASS: 404 defers only requested key; valid job advances; 429 retains global backoff.")
