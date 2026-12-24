"""Declarative scheduled HTTP ingestion: SQL writes, dynamic requests, no app JS."""
import json
from pathlib import Path
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Thread, Event
from tempfile import TemporaryDirectory
from time import sleep, monotonic
import sqlite3
import subprocess
import os

namespace={"__file__":str(Path(__file__).with_name("smoke.py"))}
exec(Path(namespace["__file__"]).read_text().split('if "--auth" in sys.argv:')[0],namespace)
server,call=namespace["server"],namespace["call"]
entered=Event()
class Origin(BaseHTTPRequestHandler):
    seen=[]
    fail=False
    def log_message(self,*_):pass
    def do_GET(self):
        self.seen.append(self.path)
        entered.set()
        sleep(.8)
        if self.fail:
            self.send_response(503)
            self.end_headers()
            return
        self.send_response(200)
        self.send_header("Content-Type","application/json")
        self.end_headers()
        self.wfile.write(json.dumps({"rows":[{"id":1,"price":42}]}).encode())

with TemporaryDirectory() as directory:
    origin=ThreadingHTTPServer(("127.0.0.1",0),Origin)
    Thread(target=origin.serve_forever,daemon=True).start()
    root=Path(directory)
    for name in ["pages","jobs","queries"]:(root/name).mkdir()
    url=f"http://127.0.0.1:{origin.server_port}"
    (root/"spark.json").write_text(json.dumps({"db":"sqlite://./test.db","httpSources":[url]}))
    (root/"schema.sql").write_text("CREATE TABLE IF NOT EXISTS quotes(id INTEGER PRIMARY KEY, price REAL);")
    (root/"queries/next.sql").write_text("SELECT 'solana' AS chain, 'a,b' AS pools;")
    (root/"jobs/refresh.sql").write_text("""INSERT INTO quotes
        SELECT json_extract(j.value,'$.id'),json_extract(j.value,'$.price')
        FROM temp.spark_job_response,json_each(body,'$.rows') j
        WHERE json_extract(request,'$.chain')='solana'
        ON CONFLICT(id) DO UPDATE SET price=excluded.price;""")
    (root/"pages/index.html").write_text(f"""<h1>{{{{data.price}}}}</h1>
      <spark-ssr>data = SELECT price FROM quotes LIMIT 1</spark-ssr>
      <spark-ssr job="refresh" every="2s"
        fetch="{url}/pools/:params.chain/:params.pools"
        request="./queries/next.sql" />""".replace("{{data.price}}","{data.price}"))
    with server(root) as host:
        assert entered.wait(5),"no HTTP job request"
        start=monotonic()
        assert call(host,"GET","/")[0]==200
        assert monotonic()-start<.7,"network held database lock"
        for _ in range(30):
            if sqlite3.connect(root/"test.db").execute("SELECT price FROM quotes").fetchone()==(42.0,):break
            sleep(.1)
        else:raise AssertionError("no SQL ingestion")
        assert Origin.seen[0]=="/pools/solana/a%2Cb",Origin.seen
        Origin.fail=True
        sleep(3)
        assert sqlite3.connect(root/"test.db").execute("SELECT price FROM quotes").fetchone()==(42.0,)
    origin.shutdown()
    origin.server_close()
print("HTTP job: dynamic encoded request, unlocked fetch, transactional SQL ingest, failure retention passed")
