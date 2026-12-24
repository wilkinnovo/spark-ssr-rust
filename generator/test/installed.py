"""Install the packed generator and its published native core; exercise the generated app."""
from pathlib import Path
import tempfile,subprocess,os,signal,json,http.client,urllib.parse,tarfile,shutil,sys
generator=Path(sys.argv[1]).resolve()
with tarfile.open(generator) as tg:
    assert not any("runtime/" in f.name or f.size>1_000_000 for f in tg.getmembers())

def call(host,method,path,body=None,cookie=None):
    c=http.client.HTTPConnection(host,timeout=7)
    headers={}
    if body is not None:
        headers={"Content-Type":"application/x-www-form-urlencoded","Origin":"http://"+host,"Accept":"text/html"}
        body=urllib.parse.urlencode(body)
    if cookie:headers["Cookie"]=cookie
    c.request(method,path,body,headers);r=c.getresponse()
    out=(r.status,dict(r.getheaders()),r.read().decode());c.close();return out
from contextlib import contextmanager
@contextmanager
def server(root,cmd,env=None):
    with subprocess.Popen(cmd,cwd=root,env=dict(os.environ,PORT="0",**(env or {})),stdout=subprocess.PIPE,text=True,start_new_session=True) as p:
        try:
            for line in p.stdout:
                if "Spark SSR HTML: " in line:break
            else:raise RuntimeError("Starter failed to start")
            host=line.rsplit("/",1)[-1].strip()
            yield host
        finally:
            os.killpg(p.pid,signal.SIGINT)
            try:p.wait(timeout=5)
            except subprocess.TimeoutExpired:os.killpg(p.pid,signal.SIGKILL);p.wait()
with tempfile.TemporaryDirectory(prefix="spark-starter-") as directory:
    root=Path(directory);tools=root/"tools";tools.mkdir()
    (tools/"package.json").write_text('{"private":true}')
    subprocess.run(["npm","install","--offline","--ignore-scripts","--no-audit","--no-fund","--cache",str(root/"npm-cache"),str(generator)],cwd=tools,check=True,capture_output=True)
    cli=tools/"node_modules/.bin/create-spark-ssr-rust-app"
    project=root/"my-blog"
    r=subprocess.run([cli,project,"--template","demo","--yes"],capture_output=True,text=True); assert r.returncode==0,r.stderr
    config=json.loads((project/"package.json").read_text())
    assert config["dependencies"]["spark-ssr-rust"]=="0.1.0-beta.1"
    assert not (project/"bin/spark-ssr").exists()
    creds=(project/".spark/admin-password").read_text().strip()
    assert len(creds)>=32 and (project/".spark/admin-password").stat().st_mode&0o077==0
    assert not any(p.suffix==".js" for p in (project/"pages").rglob("*"))
    rejected=subprocess.run([cli,project],capture_output=True)
    assert rejected.returncode!=0
    # Install the exact released engine from npm. The generator contains no binary.
    result=subprocess.run(["npm","install","--ignore-scripts","--no-audit","--no-fund"],cwd=project,capture_output=True,text=True,timeout=30)
    assert result.returncode==0,result.stderr
    assert (project/"node_modules/.bin/spark-ssr-rust").is_file()
    with server(project,["npm","run","dev"]) as host:
        home=call(host,"GET","/");assert home[0]==200 and "Hello,&#32;Spark" in home[2],home[2]
        assert call(host,"GET","/about")[0]==200
        assert call(host,"GET","/blog/hello-spark")[0]==200
        assert call(host,"GET","/blog/drafts-are-private")[0]==404
        assert call(host,"GET","/admin")[0]==303
        status,headers,_=call(host,"POST","/api/login",{"email":"author@example.invalid","password":creds,"_redirect":"/admin"})
        assert status==303 and headers.get("location")=="/admin",headers
        cookie=headers["set-cookie"].split(";",1)[0]
        assert call(host,"GET","/admin",cookie=cookie)[0]==200
        assert call(host,"GET","/blog/drafts-are-private",cookie=cookie)[0]==200
        assert call(host,"POST","/api/posts",{"title":"My new post","slug":"my-new-post","excerpt":"Test excerpt","body":"Test body","published":"0","_redirect":"/admin"},cookie)[0]==303
        status,_,html=call(host,"GET","/admin",cookie=cookie)
        assert "My&#32;new&#32;post" in html and "Post&#32;created" in html,html
        assert call(host,"GET","/blog/my-new-post")[0]==404
        rows=json.loads(call(host,"GET","/api/posts",cookie=cookie)[2])
        post=next(p for p in rows if p["slug"]=="my-new-post")
        assert call(host,"POST",f"/api/posts/{post['id']}",{"_method":"PATCH","published":"1","_redirect":"/admin"},cookie)[0]==303
        assert call(host,"GET","/blog/my-new-post")[0]==200
        assert call(host,"POST","/api/todos",{"title":"New starter todo","done":"0","_redirect":"/admin"},cookie)[0]==303
        rows=json.loads(call(host,"GET","/api/todos",cookie=cookie)[2])
        todo=next(t for t in rows if t["title"]=="New starter todo")
        assert call(host,"POST",f"/api/todos/{todo['id']}",{"_method":"PATCH","done":"1","_redirect":"/admin"},cookie)[0]==303
        assert json.loads(call(host,"GET",f"/api/todos/{todo['id']}",cookie=cookie)[2])["done"]==1
    with server(project,["npm","run","start"]) as host:
        assert call(host,"GET","/blog/my-new-post")[0]==200
        assert call(host,"POST","/api/login",{"email":"author@example.invalid","password":creds})[0]==303
    built=subprocess.run(["npm","run","build"],cwd=project,capture_output=True,text=True,timeout=60)
    assert built.returncode==0,built.stderr
    deploy=root/"deploy";deploy.mkdir()
    bin=deploy/"spark-blog";shutil.copy2(project/"dist-spark-ssr",bin)
    env={"SESSION_SECRET":"fixture-deployment-secret-32-bytes-123456","SPARK_ADMIN_EMAIL":"deploy@example.invalid","SPARK_ADMIN_PASSWORD":"fixture-deployment-password","PATH":"/nonexistent"}
    with server(deploy,[bin],env) as host:
        assert call(host,"GET","/blog/hello-spark")[0]==200
        assert call(host,"GET","/blog/my-new-post")[0]==404
        assert call(host,"POST","/api/login",{"email":"deploy@example.invalid","password":"fixture-deployment-password"})[0]==303
    bare=root/"bare-app"
    r=subprocess.run([cli,bare,"--template","bare","--yes"],capture_output=True,text=True)
    assert r.returncode==0,r.stderr
    assert not (bare/".spark").exists()
    assert not (bare/"seed").exists()
    assert not (bare/"pages/admin").exists()
    installed=subprocess.run(["npm","install","--ignore-scripts","--no-audit","--no-fund"],cwd=bare,capture_output=True,text=True,timeout=30)
    assert installed.returncode==0,installed.stderr
    with server(bare,["npm","run","dev"]) as host:
        status,_,html=call(host,"GET","/")
        assert status==200 and "Hello, Spark!" in html,html
        assert call(host,"GET","/admin")[0]==404
    built=subprocess.run(["npm","run","build"],cwd=bare,capture_output=True,text=True,timeout=60)
    assert built.returncode==0,built.stderr
    assert (bare/"dist-spark-ssr").is_file()
print("PASS: packed generator, registry core, demo blog/admin/private drafts, CRUD/job/todo, restart, standalone build, bare HTML starter")
