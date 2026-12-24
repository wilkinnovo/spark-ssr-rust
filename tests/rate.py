"""Upstream fixed-window precedence, no trusted proxy headers, safe retry."""
import tempfile,json
from pathlib import Path
ns={"__file__":str(Path(__file__).with_name("smoke.py"))}
exec(Path(ns["__file__"]).read_text().split('if "--auth" in sys.argv:')[0],ns)
server,call=ns["server"],ns["call"]
with tempfile.TemporaryDirectory() as directory:
    root=Path(directory);(root/"pages").mkdir()
    (root/"spark.json").write_text(json.dumps({"rateLimit":{"max":100,"window":"1m","methods":{"POST":5},"routes":{"GET /exact":1,"GET /release/*":2,"GET /always":False}}}))
    (root/"pages/index.html").write_text("<h1>Home</h1>")
    (root/"pages/exact.html").write_text("<h1>Exact</h1>")
    (root/"pages/always.html").write_text("<h1>Unlimited</h1><spark-ssr rate=\"1/1m\" />")
    (root/"pages/inline.html").write_text("<h1>Inline</h1><spark-ssr rate=\"2/1m\" />")
    (root/"pages/release").mkdir()
    (root/"pages/release/[id].html").write_text("<h1>Release</h1>")
    with server(root) as host:
        assert call(host,"GET","/exact")[0]==200
        status,headers,_=call(host,"GET","/exact")
        assert status==429 and int(headers["retry-after"])>0 and headers["x-content-type-options"]=="nosniff"
        assert [call(host,"GET","/inline")[0] for _ in range(3)]==[200,200,429]
        assert [call(host,"GET","/always")[0] for _ in range(4)]==[200]*4
        assert [call(host,"GET",f"/release/{n}")[0] for n in range(3)]==[200,200,429]
print("Rate limit routes, inline limits, glob bucket and opt-out passed")
