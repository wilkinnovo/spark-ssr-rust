"""Keep the framework's generic display and document actions usable."""
import json
import tempfile
from pathlib import Path

ns = {"__file__": str(Path(__file__).with_name("smoke.py"))}
exec(Path(ns["__file__"]).read_text().split('if "--auth" in sys.argv:')[0], ns)
server, call = ns["server"], ns["call"]

with tempfile.TemporaryDirectory() as directory:
    root = Path(directory)
    (root / "pages").mkdir()
    (root / "spark.json").write_text(json.dumps({"db": "sqlite::memory:", "browserActions": True}))
    (root / "pages/index.html").write_text('''
<h1>{display.label}</h1>
<time data-spark-local-time="2027-01-01T00:00:00Z"></time>
<button data-spark-copy-text="Hello">Copy</button>
<button data-spark-download-gif="card" data-spark-filename="card.gif">Download</button>
<svg id="card" width="300" height="100" data-spark-gif-start="0" data-spark-gif-end="300">
  <path data-spark-gif-trace d="M0 50 L300 10" stroke="green"/>
  <text data-spark-gif-result x="100" y="20">Done</text>
</svg>
<spark-ssr>display = SELECT spark_price(0.00003939) AS label LIMIT 1</spark-ssr>
''')
    with server(root) as host:
        status, _, html = call(host, "GET", "/")
        assert status == 200 and "$0.0₄3939" in html, html
        assert "countdown.js" in html and "actions.js" in html, html
        assert call(host, "GET", "/__spark/gif-export.js")[0] == 200
        assert call(host, "GET", "/__spark/gifenc.mjs")[0] == 200
    (root / "spark.json").write_text(json.dumps({"db": "sqlite::memory:"}))
    with server(root) as host:
        assert call(host, "GET", "/__spark/gif-export.js")[0] == 404
        assert call(host, "GET", "/__spark/gifenc.mjs")[0] == 404
print("PASS: compact price, local time, opt-in document action and GIF routes")
