"""Exercise the actual Bun dev entrypoint without any system compiler."""
from pathlib import Path
import json,os,shutil,socket,subprocess,tempfile,time,urllib.request,signal,sys
archive=Path(sys.argv[1]).resolve()
sdk=Path(os.environ["SPARK_MODULE_SDK_ARCHIVE"]).resolve()
bun=shutil.which("bun")
assert bun
with tempfile.TemporaryDirectory(prefix="spark-bun-no-compiler-") as d:
 root=Path(d); app=root/"app"; app.mkdir(); (app/"modules").mkdir(); (app/"pages").mkdir()
 (app/"package.json").write_text(json.dumps({"name":"spark-test","version":"1.0.0","scripts":{"dev":"spark-ssr-rust dev"}}))
 subprocess.run(["npm","install","--offline","--ignore-scripts","--no-audit","--no-fund",str(archive)],cwd=app,check=True,stdout=subprocess.DEVNULL)
 (app/"pages/index.html").write_text("<h1>Before</h1>")
 with socket.socket() as s:
  s.bind(("127.0.0.1",0)); port=s.getsockname()[1]
 bin=root/"bin";bin.mkdir();(bin/"bun").symlink_to(bun)
 env=dict(os.environ, HOME=str(root/"home"),XDG_CACHE_HOME=str(root/"cache"),PATH=str(bin),PORT=str(port),SPARK_MODULE_SDK_ARCHIVE=str(sdk))
 for k in ['CARGO','RUSTC','CARGO_HOME','RUSTUP_HOME','RUSTUP_TOOLCHAIN','CARGO_TARGET_DIR']:env.pop(k,None)
 assert all(shutil.which(x,path=env["PATH"]) is None for x in ["cargo","rustc","cc"])
 proc=subprocess.Popen([str(bin/"bun"),"dev"],cwd=app,env=env,start_new_session=True)
 def wait(want,limit=180):
  start=time.monotonic()
  while time.monotonic()-start<limit:
   try:
    with urllib.request.urlopen(f"http://127.0.0.1:{port}",timeout=1) as f:
     if want in f.read(): return round(time.monotonic()-start,2)
   except OSError: pass
   time.sleep(.2)
  raise AssertionError(want)
 try:
  print("plain launch",wait(b"Before"),flush=True); assert not (root/"cache").exists()
  (app/"modules/greeting.rs").write_text('use spark::{NativeRegistry, Result, json};\npub fn register(r: &mut NativeRegistry) -> Result<()> { r.add_source("greeting", |_| Ok(json!({"message":"Hello"}))) }\n')
  (app/"spark.json").write_text('{"modules":["greeting"]}')
  (app/"pages/index.html").write_text("<h1>{greeting.message}</h1>\n<spark-ssr>\n greeting = rust:greeting\n</spark-ssr>")
  print("first registered module",wait(b">Hello<"),flush=True)
  f=app/"modules/greeting.rs";f.write_text(f.read_text().replace("Hello","Updated"))
  print("save module reload",wait(b">Updated<"),flush=True)
  assert not (app/".spark/native/Cargo.toml").exists() and not (app/"Cargo.toml").exists()
  print("PASS: bun dev, fresh HOME, no cargo/rustc/cc, new registration and save reload",flush=True)
 finally:
  os.killpg(proc.pid,signal.SIGINT);proc.wait(timeout=20)
