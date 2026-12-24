import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtempSync,rmSync,readFileSync,existsSync,statSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join,resolve} from 'node:path';
import {spawnSync} from 'node:child_process';
import {fileURLToPath} from 'node:url';
const cli=fileURLToPath(new URL('../bin/index.mjs',import.meta.url));
test('scaffold depends on core, generates private credentials, refuses overwrite',()=>{
 const dir=mkdtempSync(join(tmpdir(),'spark-create-test-'));
 try{
  const target=join(dir,'my-app');
  const args=[cli,target,'--yes'];
  const r=spawnSync(process.execPath,args,{encoding:'utf8'});
  assert.equal(r.status,0,r.stderr);
  const pkg=JSON.parse(readFileSync(join(target,'package.json'),'utf8'));
  assert.equal(pkg.name,'my-app');
  assert.equal(pkg.dependencies['spark-ssr-rust'], '0.1.0-beta.1');
  assert.equal(pkg.dependencies['spark-ssr'], undefined);
  assert.ok(!existsSync(join(target,'bin/spark-ssr')));
  assert.equal(statSync(join(target,'.spark/admin-password')).mode&0o077,0);
  const secret=readFileSync(join(target,'.spark/admin-password'),'utf8');
  const retry=spawnSync(process.execPath,args,{encoding:'utf8'});
  assert.notEqual(retry.status,0);
  assert.equal(readFileSync(join(target,'.spark/admin-password'),'utf8'),secret);
 }finally{rmSync(dir,{recursive:true,force:true});}
});

test('bare starter has no auth, sample data or private credentials', () => {
 const dir = mkdtempSync(join(tmpdir(), 'spark-bare-test-'));
 try {
  const target = join(dir, 'bare');
  const r = spawnSync(process.execPath, [cli, target, '--template', 'bare', '--yes'], {encoding:'utf8'});
  assert.equal(r.status, 0, r.stderr);
  const pkg = JSON.parse(readFileSync(join(target, 'package.json'), 'utf8'));
  assert.equal(pkg.dependencies['spark-ssr-rust'], '0.1.0-beta.1');
  assert.match(readFileSync(join(target, 'pages/index.html'), 'utf8'), /Hello, Spark!/);
  assert.ok(!existsSync(join(target, '.spark')));
  assert.ok(!existsSync(join(target, 'seed')));
  assert.ok(!existsSync(join(target, 'pages/admin')));
  assert.equal(JSON.parse(readFileSync(join(target, 'spark.json'))).auth, undefined);
  assert.notEqual(spawnSync(process.execPath, [cli, join(dir,'wrong'), '--template', 'wrong'], {encoding:'utf8'}).status, 0);
  assert.ok(!existsSync(join(dir, 'wrong')));
 } finally {
  rmSync(dir, {recursive:true,force:true});
 }
});
