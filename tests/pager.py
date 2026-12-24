"""Search and pager controls should be usable without browser JavaScript."""
from pathlib import Path
import tempfile
ns={"__file__":str(Path(__file__).with_name("smoke.py"))}
exec(Path(ns["__file__"]).read_text().split('if "--auth" in sys.argv:')[0],ns)
server,call=ns["server"],ns["call"]
with tempfile.TemporaryDirectory() as directory:
    root=Path(directory);(root/"pages").mkdir()
    (root/"spark.json").write_text('{"db":"sqlite::memory:"}')
    (root/"seed.json").write_text('[{"title":"Alpha"},{"title":"Beta"},{"title":"Alpine"}]')
    (root/"pages/index.html").write_text('<spark-ssr table="things" seed="./seed.json" limit="1" search="title" /><spark-search for="things"/><template each="t in things"><p>{t.title}</p></template><spark-pager for="things"/>')
    with server(root) as host:
        first=call(host,"GET","/?q=Al")[2]
        assert 'name="q" value="Al"' in first and 'Page 1 of 2' in first and "Next" in first and ">Alpha<" in first and ">Beta<" not in first,first
        second=call(host,"GET","/?q=Al&page=2")[2]
        assert 'Page 2 of 2' in second and "Previous" in second and ">Alpine<" in second and ">Alpha<" not in second,second
        no=call(host,"GET","/?q=Nope")[2]
        assert "Page 1 of 1" in no and "Next" not in no,no
print("Native search and pagination controls passed")
