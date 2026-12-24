"""Portable executable relocates without Bun/Node; excludes live DB."""
from pathlib import Path
import tempfile,subprocess,os,sqlite3,shutil
ns={"__file__":str(Path(__file__).with_name("smoke.py"))}
exec(Path(ns["__file__"]).read_text().split('if "--auth" in sys.argv:')[0],ns)
call=ns["call"];engine=ns["ENGINE"]
with tempfile.TemporaryDirectory() as d:
    root=Path(d)/"source";root.mkdir();(root/"pages").mkdir()
    (root/"spark.json").write_text('{"db":"sqlite://./state.db"}')
    (root/"schema.sql").write_text("CREATE TABLE IF NOT EXISTS messages(id INTEGER PRIMARY KEY,body TEXT)")
    (root/"pages/index.html").write_text('<h1>Portable</h1><template each="m in messages"><p>{m.body}</p></template><spark-ssr>\nmessages = SELECT * FROM messages\nPOST /api/add -> INSERT INTO messages(body) VALUES(:body.body)\n</spark-ssr>')
    with sqlite3.connect(root/"state.db") as db:
        db.execute("CREATE TABLE messages(id INTEGER PRIMARY KEY,body TEXT)")
        db.execute("INSERT INTO messages(body) VALUES('not bundled')")
    result=subprocess.run([engine,"bundle",root],capture_output=True,text=True)
    assert result.returncode==0,result
    deploy=Path(d)/"deploy";deploy.mkdir()
    artifact=deploy/"spark";shutil.move(root/"dist-spark-ssr",artifact)
    shutil.rmtree(root)
    for iteration in range(2):
        with subprocess.Popen([artifact],cwd=deploy,env=dict(os.environ,PORT="0",PATH="/nonexistent"),stdout=subprocess.PIPE,text=True) as child:
            try:
                line=child.stdout.readline();assert line.startswith("Spark SSR HTML: "),line
                host=line.rsplit("/",1)[-1].strip()
                assert "Portable" in call(host,"GET","/")[2]
                assert "not&#32;bundled" not in call(host,"GET","/")[2]
                if iteration==0:assert call(host,"POST","/api/add",{"body":"saved"})[0]==303
                assert ">saved<" in call(host,"GET","/")[2]
            finally:
                child.terminate();child.wait(timeout=10)
print("Relocated standalone executable runs without Bun/Node, excludes original database, persists across restarts")
