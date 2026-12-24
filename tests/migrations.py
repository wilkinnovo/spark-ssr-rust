"""Schema preview is read-only; forced drift is explicit and checked."""
from pathlib import Path
import tempfile,sqlite3,subprocess,json,os
engine=Path(os.environ.get("SPARK_TEST_BINARY",Path(__file__).resolve().parents[1]/"target/debug/spark-ssr-html-rust"))
with tempfile.TemporaryDirectory() as directory:
    root=Path(directory);(root/"pages").mkdir()
    (root/"spark.json").write_text('{"db":"sqlite://./data.db"}')
    view=root/"pages/index.html"
    view.write_text('<spark-ssr table="things" /><template each="t in things"><p>{t.score} {t.obsolete}</p></template>')
    run=lambda *a:subprocess.run([engine,"db",*a,root],capture_output=True,text=True)
    assert run("push").returncode==0
    with sqlite3.connect(root/"data.db") as db:
        db.execute("INSERT INTO things(id,score,obsolete) VALUES(1,'12.5','remove')")
        db.execute("ALTER TABLE things ADD COLUMN user_id INTEGER")
        db.execute("UPDATE things SET user_id=7")
    view.write_text('<spark-ssr table="things" /><template each="t in things"><p>{t.score}</p></template><form action="/api/things" method="post"><input type="number" name="score"></form>')
    diff=run("diff")
    assert diff.returncode==0 and "~ things.score" in diff.stdout and "- things.obsolete" in diff.stdout,diff
    ordinary=run("push");assert ordinary.returncode==0,ordinary
    with sqlite3.connect(root/"data.db") as db:
        assert db.execute("SELECT score,obsolete,user_id FROM things").fetchone()==("12.5","remove",7)
    forced=run("push","--force")
    assert forced.returncode==0,forced
    with sqlite3.connect(root/"data.db") as db:
        cols={row[1]:row[2] for row in db.execute("PRAGMA table_info(things)")}
        assert cols["score"]=="REAL" and "obsolete" not in cols and "user_id" in cols,cols
        assert db.execute("SELECT id,score,user_id FROM things").fetchone()==(1,12.5,7)
    # A failed compile must not partially apply the new inferred table.
    view.write_text('<spark-ssr table="bad" /><script>bad()</script>')
    assert run("push").returncode!=0
    with sqlite3.connect(root/"data.db") as db:
        assert not db.execute("SELECT 1 FROM sqlite_schema WHERE name='bad'").fetchone()
print("SQLite preflight, preview, explicit force conversion/drop and owner preservation passed")
