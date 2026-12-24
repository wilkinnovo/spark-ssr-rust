"""Metadata, safe dynamic route enumeration and default/custom 404."""
import tempfile
from pathlib import Path
ns={"__file__":str(Path(__file__).with_name("smoke.py"))}
exec(Path(ns["__file__"]).read_text().split('if "--auth" in sys.argv:')[0],ns)
server,call=ns["server"],ns["call"]
with tempfile.TemporaryDirectory() as directory:
    root=Path(directory);(root/"pages/blog").mkdir(parents=True);(root/"pages/draft").mkdir()
    (root/"spark.json").write_text('{"siteUrl":"https://spark.example.invalid","db":"sqlite::memory:"}')
    (root/"schema.sql").write_text("CREATE TABLE posts(slug TEXT,title TEXT,published INTEGER); INSERT INTO posts VALUES('hello','Hello',1),('quiet','Quiet',0);")
    (root/"pages/index.html").write_text('<title>Site</title><meta name="description" content="Description"><h1>Site</h1>')
    (root/"pages/blog/[slug].html").write_text('<title>{post.title} · Site</title><h1>{post.title}</h1><spark-ssr>post = SELECT slug,title FROM posts WHERE slug=:slug LIMIT 1</spark-ssr>')
    (root/"pages/draft/[slug].html").write_text('<h1>{post.title}</h1><spark-ssr>post = SELECT slug,title FROM posts WHERE slug=:slug AND published=1 LIMIT 1</spark-ssr>')
    (root/"pages/404.html").write_text('<title>Not found</title><h1>Custom missing {status}</h1>')
    with server(root) as host:
        body=call(host,"GET","/")[2]
        assert 'property="og:title" content="Site"' in body and 'property="og:description" content="Description"' in body,body
        assert call(host,"GET","/blog/hello")[0]==200
        for path in ["/nothing","/blog/unknown"]:
            status,headers,text=call(host,"GET",path);assert status==404 and "Custom missing 404" in text,(status,text)
        sitemap=call(host,"GET","/sitemap.xml")[2]
        assert "/blog/hello" in sitemap and "/blog/quiet" in sitemap and "/draft/" not in sitemap and "/404" not in sitemap,sitemap
print("Derived social metadata, conservative dynamic sitemap, missing lookup and custom error page passed")
