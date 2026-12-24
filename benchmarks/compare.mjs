// Isolated, reproducible Spark SSR comparison. No live application database is opened.
// Run with Node 22+; both production servers listen only on ephemeral loopback ports.
import assert from 'node:assert/strict';
import {spawn,execFileSync} from 'node:child_process';
import {once} from 'node:events';
import {createInterface} from 'node:readline';
import {mkdtemp,mkdir,writeFile,rm,readFile,cp} from 'node:fs/promises';
import {homedir,tmpdir,cpus,totalmem} from 'node:os';
import {join,resolve} from 'node:path';
import {pathToFileURL} from 'node:url';
import http from 'node:http';
import {performance} from 'node:perf_hooks';

const root=resolve(import.meta.dirname,'..');
const core=resolve(process.env.SPARK_NATIVE_BINARY||join(root,'target/release/spark-ssr-html-rust'));
assert.ok(process.env.SPARK_BUN_PACKAGE, 'Set SPARK_BUN_PACKAGE to an installed Bun Spark SSR package.');
const classic=resolve(process.env.SPARK_BUN_PACKAGE);
const bun=process.env.BUN_BINARY||'bun';
const affinity=process.env.SPARK_BENCH_SERVER_CPUS||'2,3,8,9';
const duration=Number(process.env.SPARK_BENCH_MS||2000);
const rounds=Number(process.env.SPARK_BENCH_ROUNDS||3);
const output=resolve(process.env.SPARK_BENCH_OUTPUT||join(root,'benchmarks/results.json'));
const dir=await mkdtemp(join(tmpdir(),'spark-bench-'));
const sleep=ms=>new Promise(r=>setTimeout(r,ms));
const percentile=(x,p)=>x[Math.min(x.length-1,Math.max(0,Math.ceil(x.length*p)-1))];
const quantiles=x=>{x=[...x].sort((a,b)=>a-b);return {p50:percentile(x,.5),p95:percentile(x,.95),p99:percentile(x,.99),max:x.at(-1)}};
const rss=async pid=>{try{return Number((await readFile('/proc/'+pid+'/status','utf8')).match(/^VmRSS:\s+(\d+)/m)[1])/1024}catch{return null}};
const pss=async pid=>{try{return Number((await readFile('/proc/'+pid+'/smaps_rollup','utf8')).match(/^Pss:\s+(\d+)/m)[1])/1024}catch{return null}};
const agent=(n)=>new http.Agent({keepAlive:true,maxSockets:n,maxFreeSockets:n,timeout:15000});
function call(origin,path,ag,method='GET',body){
  const start=performance.now();
  return new Promise((resolve,reject)=>{
    const headers=body?{'content-type':'application/json','content-length':Buffer.byteLength(body),'origin':origin}:{};
    const req=http.request(origin+path,{method,agent:ag,headers,timeout:15000},res=>{
      const chunks=[];res.on('data',b=>chunks.push(b));
      res.on('end',()=>resolve({status:res.statusCode,body:Buffer.concat(chunks),ms:performance.now()-start}));
      res.on('error',reject);
    });
    req.on('error',reject);req.on('timeout',()=>req.destroy(Error('HTTP timeout')));
    req.end(body);
  });
}
const tableMarkup=`<title>Market dashboard</title>
<h1>Market dashboard</h1>
<table><thead><tr><th>Symbol</th><th>Name</th><th>Price</th><th>Score</th><th>Cap</th></tr></thead>
<tbody><template each="asset in assets" key="asset.id">
<tr><td>{asset.symbol}</td><td>{asset.name}</td><td>{asset.price}</td><td>{asset.score}</td><td>{asset.cap}</td></tr>
</template></tbody></table>`;
const query=`SELECT id,symbol,name,price,score,cap FROM assets WHERE :kind IS NULL OR :kind='all' OR category=:kind ORDER BY score DESC,id LIMIT 50`;
const sql=`CREATE TABLE IF NOT EXISTS assets(id INTEGER PRIMARY KEY,symbol TEXT,name TEXT,price REAL,score INTEGER,cap INTEGER,category TEXT);
WITH RECURSIVE ids(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM ids WHERE n<500)
INSERT OR IGNORE INTO assets SELECT n,'TKN'||n,'Token '||n,round(n*.0123,4),(n*17)%101,n*12500000,CASE n%2 WHEN 0 THEN 'major' ELSE 'dex' END FROM ids;
CREATE INDEX IF NOT EXISTS assets_category_score ON assets(category,score DESC,id);
CREATE TABLE IF NOT EXISTS ticks(id INTEGER PRIMARY KEY AUTOINCREMENT,value INTEGER);
INSERT OR IGNORE INTO ticks(id,value) VALUES(1,0);`;
const classicRunner=join(dir,'classic.mjs');
await writeFile(classicRunner,`import {serve} from ${JSON.stringify(pathToFileURL(join(classic,'src/index.js')).href)};const original=Bun.serve;Bun.serve=(options)=>original({...options,hostname:'127.0.0.1'});const app=await serve({root:process.argv[2],port:0,watch:false,quiet:false,config:{responseCache:process.argv[3]==='true'?60:false}});console.log('BENCH http://127.0.0.1:'+app.port);process.on('SIGTERM',async()=>{await app.stop?.();process.exit(0)})`);

async function fixture(engine,cached,round){
 const folder=join(dir,engine+'-'+cached+'-'+round);
 await mkdir(join(folder,'pages'),{recursive:true});
 // Classic's full-page cache is explicitly disabled in the uncached case.
 // Native's per-binding cache is opt-in; warm-cache cases use each documented production mechanism.
 await writeFile(join(folder,'spark.json'),JSON.stringify({db:'sqlite://./bench.db',...(engine==='classic'?{responseCache:cached?60:false}:{})}));
 await writeFile(join(folder,'schema.sql'),sql);
 execFileSync('python3',['-c','import sqlite3,sys; c=sqlite3.connect(sys.argv[1]);c.executescript(sys.argv[2]);c.close()',join(folder,'bench.db'),sql]);
 await writeFile(join(folder,'pages/index.html'),tableMarkup+`\n<spark-ssr${cached&&engine==='native'?' cache="60"':''}>
 assets = ${query}
 GET /api/assets -> rows = ${query}
</spark-ssr>`);
 await writeFile(join(folder,'pages/probe.html'),`<title>Cache probe</title><h1>{nonce.n}</h1><spark-ssr${cached&&engine==='native'?' cache="60"':''}>nonce = SELECT random() AS n LIMIT 1</spark-ssr>`);
 await writeFile(join(folder,'pages/live.html'),`<title>Live tick</title><h1>Live tick</h1><spark-ssr table="ticks" live /><template each="tick in ticks"><p>{tick.value}</p></template>`);
 return folder;
}
async function start(engine,folder,cached){
 const command=engine==='native'?[core,'start',folder]:[bun,classicRunner,folder,String(cached)];
 const child=spawn('taskset',['-c',affinity,...command],{cwd:folder,env:{...process.env,PORT:'0'},stdio:['ignore','pipe','pipe']});
 const closed=once(child,'exit');let errors='';
 child.stderr.on('data',v=>{errors+=v.toString();if(errors.length>8192)errors=errors.slice(-8192)});
 const lines=createInterface({input:child.stdout});
 const origin=await new Promise((resolve,reject)=>{
   const timer=setTimeout(()=>reject(Error('Startup timeout '+engine+' '+errors)),15000);
   lines.on('line',line=>{const m=line.match(/(?:BENCH|Spark SSR HTML:) (http:\/\/127\.0\.0\.1:\d+)/);if(m){clearTimeout(timer);resolve(m[1])}});
   closed.then(([code])=>{clearTimeout(timer);reject(Error(engine+' exited '+code+' '+errors))});
 }).catch(async e=>{child.kill();await closed;throw e});
 return {child,origin,async stop(){child.kill('SIGTERM');await closed;if(errors)console.error(engine+' server diagnostics: '+errors)}};
}
function parseRows(body){
 const parsed=JSON.parse(body);
 return Array.isArray(parsed)?parsed:parsed.rows??parsed.assets??[];
}
async function verifyFixture(s,cached){
 const ag=agent(2);
 try{
   const probeA=await call(s.origin,'/probe',ag),probeB=await call(s.origin,'/probe',ag);
   assert.equal(probeA.status,200);assert.equal(probeB.status,200);
   assert.equal(probeA.body.equals(probeB.body),cached,'cache policy probe');
   const first=await call(s.origin,'/?kind=all',ag);
   assert.equal(first.status,200,first.body.toString().slice(0,1000));
   const markup=first.body.toString().replaceAll('&#32;',' ');
   assert.equal((markup.match(/<tr(?:\s|>)/g)||[]).length,51,'rendered row count');
   const all=await call(s.origin,'/api/assets?kind=all',ag);
   assert.equal(all.status,200,all.body.toString().slice(0,1000));
   const rows=parseRows(all.body);
   assert.equal(rows.length,50);
   const filtered=await call(s.origin,'/api/assets?kind=dex',ag);
   assert.equal(filtered.status,200);
   const dex=parseRows(filtered.body);
   assert.equal(dex.length,50);assert(dex.every(x=>x.id%2===1));
   return {htmlBytes:first.body.length,apiBytes:all.body.length,rows,dex};
 }finally{ag.destroy()}
}
async function load(s,path,concurrency,ms){
 const ag=agent(concurrency);
 let samples=[],errors=0,bytes=0,peak=await rss(s.child.pid);
 const warmEnd=performance.now()+500;
 await Promise.all(Array.from({length:concurrency},async()=>{while(performance.now()<warmEnd){const r=await call(s.origin,path,ag);assert.equal(r.status,200)}}));
 const start=performance.now(),until=start+ms;
 const timer=setInterval(async()=>{const m=await rss(s.child.pid);if(m!==null)peak=Math.max(peak??0,m)},200);
 try{
  await Promise.all(Array.from({length:concurrency},async()=>{
   while(performance.now()<until){
    try{const r=await call(s.origin,path,ag);if(r.status!==200){errors++;continue}samples.push(r.ms);bytes+=r.body.length}
    catch{errors++}
   }
  }));
 }finally{clearInterval(timer);ag.destroy()}
 const elapsed=(performance.now()-start)/1000;
 const endRss=await rss(s.child.pid);peak=Math.max(peak??0,endRss??0);
 return {path,concurrency,seconds:elapsed,total:samples.length,errors,rps:samples.length/elapsed,bytesPerResponse:bytes/samples.length,
  ...quantiles(samples),rssMiB:endRss,peakRssMiB:peak};
}
async function sse(s,n){
 const baseline=await rss(s.child.pid),basePss=await pss(s.child.pid);
 const clients=[];let signal=null;
 const started=performance.now();
 // A browser page registers the table as live before clients connect.
 const setup=agent(1);assert.equal((await call(s.origin,'/live',setup)).status,200);
 try {
  for(let start=0;start<n;start+=50){
   await Promise.all(Array.from({length:Math.min(50,n-start)},()=>new Promise((resolve,reject)=>{
    let opened=false,buffer='';
    const req=http.get(s.origin+'/__spark/live',{agent:false,timeout:15000},res=>{
     if(res.statusCode!==200){reject(Error('SSE status '+res.statusCode));res.destroy();return}
     const client={req,res};clients.push(client);
     res.setEncoding('utf8');
     res.on('data',chunk=>{
      buffer+=chunk;
      let index;
      while((index=buffer.indexOf('\n\n'))!==-1){
       const frame=buffer.slice(0,index);buffer=buffer.slice(index+2);
       if(!opened){opened=true;req.setTimeout(0);resolve()}
       if(signal&&frame.split('\n').some(l=>l==='data: ticks'||l==='data:ticks')){
        if(!signal.seen.has(client)){signal.seen.set(client,performance.now()-signal.start);if(signal.seen.size===n)signal.finish()}
       }
      }
     });
     res.on('error',e=>{if(!opened)reject(e)});
    });
    req.on('error',e=>{if(!opened)reject(e)});
    req.on('timeout',()=>{if(!opened)req.destroy(Error('SSE open timeout'))});
   })));
  }
  const connectedMs=performance.now()-started,withClients=await rss(s.child.pid),clientPss=await pss(s.child.pid);
  let events=[],missed=0;
  for(let i=0;i<5;i++){
   let finish;const done=new Promise(r=>finish=r);
   signal={seen:new Map(),start:performance.now(),finish};
   const write=await call(s.origin,'/api/ticks',setup,'POST',JSON.stringify({value:i+1}));
   assert([200,201,303].includes(write.status),'SSE write status '+write.status+' '+write.body.toString().slice(0,150));
   let timer;await Promise.race([done,new Promise(r=>timer=setTimeout(r,2500))]);clearTimeout(timer);
   missed+=n-signal.seen.size;
   events.push(...signal.seen.values());signal=null;
   await sleep(50);
  }
  const results={clients:n,connectedMs,baselineRssMiB:baseline,rssMiB:withClients,baselinePssMiB:basePss,pssMiB:clientPss,
   expected:n*5,received:events.length,missed,...(events.length?quantiles(events):{})};
  // Measure mixed dashboard traffic while all SSE subscriptions are held open.
  results.activeHttp=await load(s,'/?kind=all',16,duration);
  return results;
 }finally{signal=null;setup.destroy();for(const c of clients){c.res.destroy();c.req.destroy()}}
}
const report={started:new Date().toISOString(),machine:{cpu:cpus()[0].model,logicalCpus:cpus().length,memoryMiB:Math.round(totalmem()/1048576)},
 serverAffinity:affinity,cacheProbe:'random SQL response equality checked for both modes',classicCacheOverride:'serve({config:{responseCache:false or 60}})',durationMs:duration,rounds,bunVersion:process.env.BUN_VERSION||'1.4.5',
 classicVersion:JSON.parse(await readFile(join(classic,'package.json'),'utf8')).version,
 nativeVersion:JSON.parse(await readFile(join(root,'packages/spark-ssr/package.json'),'utf8')).version,
 nativeBinaryBytes:(await import('node:fs/promises')).stat(core).then(x=>x.size),runs:[],sse:[]};
report.nativeBinaryBytes=await report.nativeBinaryBytes;
let reference;
try{
 for(let round=0;round<rounds;round++){
  const engines=process.env.SPARK_BENCH_ENGINES?process.env.SPARK_BENCH_ENGINES.split(','):(round%2===0?['native','classic']:['classic','native']);
  for(const engine of engines){
   for(const cached of [false,true]){
    const folder=await fixture(engine,cached,round),server=await start(engine,folder,cached);
    try{
     const checked=await verifyFixture(server,cached);
     if(!reference)reference={rows:checked.rows,dex:checked.dex};
     assert.deepEqual(checked.rows,reference.rows);assert.deepEqual(checked.dex,reference.dex);
     const idle={rssMiB:await rss(server.child.pid),pssMiB:await pss(server.child.pid)};
     const scenarios=cached?[['/?kind=all',64]]:[['/?kind=all',1],['/?kind=all',16],['/?kind=all',64],['/api/assets?kind=all',64]];
     for(const [path,c] of scenarios){
       const result=await load(server,path,c,duration);
       const row={engine,round:round+1,cached,idle,htmlBytes:checked.htmlBytes,apiBytes:checked.apiBytes,...result};
       report.runs.push(row);console.log(JSON.stringify(row));
       await sleep(250);
     }
     if(!cached&&round===0&&process.env.SPARK_BENCH_SKIP_SSE!=='1'){
      for(const n of [100,500]){
       const result={engine,...await sse(server,n)};
       report.sse.push(result);console.log('SSE '+JSON.stringify(result));await sleep(250);
      }
     }
    }finally{await server.stop()}
    await sleep(500);
   }
  }
  await writeFile(output,JSON.stringify(report,null,2)+'\n');
 }
 report.completed=new Date().toISOString();
 await writeFile(output,JSON.stringify(report,null,2)+'\n');
}finally{await rm(dir,{recursive:true,force:true})}
