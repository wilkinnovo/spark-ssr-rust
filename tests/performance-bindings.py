"""Ensure the faster HTML and JSON paths preserve the public contract."""
import json
import tempfile
from pathlib import Path

ns = {"__file__": str(Path(__file__).with_name("smoke.py"))}
exec(Path(ns["__file__"]).read_text().split('if "--auth" in sys.argv:')[0], ns)
server, call = ns["server"], ns["call"]

with tempfile.TemporaryDirectory() as folder:
    root = Path(folder)
    (root / "pages").mkdir()
    (root / "components").mkdir()
    (root / "spark.json").write_text(json.dumps({"db": "sqlite::memory:", "dataEndpoints": True}))
    (root / "schema.sql").write_text("""
CREATE TABLE items(id INTEGER PRIMARY KEY,title TEXT);
INSERT INTO items VALUES(1,'Alpha');
""")
    (root / "components" / "item.html").write_text("<p>{item.title}</p>")
    (root / "pages" / "index.html").write_text("""
<h1>{visible.title}</h1>
<template if="extra.title"><div import="/components/item" item="{extra}"></div></template>
<template each="entry in listings"><p>{entry.title}</p></template>
<spark-ssr cache="60">
  visible = SELECT title FROM items LIMIT 1
  GET /api/extra -> extra = SELECT title FROM items LIMIT 1
  GET /api/listings -> listings = SELECT title FROM items
  GET /api/unused -> hidden = SELECT id,title FROM items
  GET /api/typed -> typed = SELECT json_object('a',3) AS "detail:json", '<tag>' AS title, NULL AS extra LIMIT 1
  GET /api/duplicate -> duplicate = SELECT 1 AS x, 2 AS x LIMIT 1
  GET /api/empty -> empty = SELECT title FROM items WHERE 0 LIMIT 1
  POST /api/add -> INSERT INTO items(title) VALUES(:body.title)
</spark-ssr>
""")
    # Dynamic attributes and included markup remain dependencies.
    (root / "pages" / "attrs.html").write_text("""
<button :disabled="control.off">Button</button>
<spark-ssr>GET /api/control -> control = SELECT 1 AS off LIMIT 1</spark-ssr>
""")
    with server(root) as host:
        status, _, first = call(host, "GET", "/")
        assert status == 200 and first.count("Alpha") == 3
        assert call(host, "GET", "/")[2] == first
        data = json.loads(call(host, "GET", "/__spark/data/index.json")[2])
        assert data["hidden"] == [{"id": 1, "title": "Alpha"}]
        assert data["extra"] == {"title": "Alpha"}
        assert json.loads(call(host, "GET", "/api/unused")[2]) == data["hidden"]
        assert json.loads(call(host, "GET", "/api/typed")[2]) == {"detail": {"a": 3}, "title": "<tag>", "extra": None}
        assert json.loads(call(host, "GET", "/api/duplicate")[2]) == {"x": 2}
        assert json.loads(call(host, "GET", "/api/empty")[2]) is None
        assert "disabled" in call(host, "GET", "/attrs")[2]
        assert call(host, "POST", "/api/add", {"title": "Beta"})[0] == 303
        assert "Beta" in call(host, "GET", "/")[2]
        assert len(json.loads(call(host, "GET", "/__spark/data/index.json")[2])["hidden"]) == 2
print("PASS: compiled binding dependencies, HTML/JSON cache isolation, typed API JSON, duplicate columns, null, commit invalidation")
