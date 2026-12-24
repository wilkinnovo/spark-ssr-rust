#!/usr/bin/env node
import { chmodSync, cpSync, existsSync, mkdirSync, readdirSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { randomBytes } from 'node:crypto';
import { basename, dirname, resolve, join } from 'node:path';
import { createInterface } from 'node:readline/promises';
import { fileURLToPath } from 'node:url';
const root=resolve(dirname(fileURLToPath(import.meta.url)),'..');
const manifest=JSON.parse(readFileSync(join(root,'package.json'),'utf8'));
const args=process.argv.slice(2).filter(a=>a!=='--');
const CORE_VERSION="0.1.0-beta.1";
const help=`⚡ create-spark-ssr-rust-app v${manifest.version}\nSSR (Rust HTML mode) · database (SQLite)\n\nUsage: create-spark-ssr-rust-app [directory] [--yes] [--ssr] [--db] [--core <tarball>]\n`;
function fail(message){console.error('✘ '+message);process.exitCode=1;}
async function main(){
  if(args.includes('--help')||args.includes('-h')){console.log(help);return;}
  if(args.includes('--version')||args.includes('-V')){console.log(manifest.version);return;}
  let localCore;
  for(let i=0;i<args.length;i++){if(args[i]==='--core'){if(!args[i+1]||args[i+1].startsWith('-'))throw Error('--core requires a local core package tarball.');localCore=resolve(args[i+1]);args.splice(i,2);i--;}else if(args[i].startsWith('--core=')){localCore=resolve(args[i].slice(7));args.splice(i,1);i--;}}
  if(localCore&&!existsSync(localCore))throw Error('Local core tarball does not exist.');
  const flags=args.filter(a=>a.startsWith('-'));
  for(const flag of flags) if(!['--yes','-y','--ssr','--db'].includes(flag))throw Error('Unknown option '+flag);
  const positional=args.filter(a=>!a.startsWith('-'));
  if(positional.length>1)throw Error('Provide a single project directory.');
  let dir=positional[0];
  if(!dir&&process.stdin.isTTY&&!flags.some(f=>f==='--yes'||f==='-y')){
    const rl=createInterface({input:process.stdin,output:process.stdout});
    try{dir=(await rl.question('⚡ Project name (spark-blog): ')).trim()||'spark-blog';}finally{rl.close();}
  }
  const dest=resolve(dir||'spark-blog');
  const name=basename(dest).toLowerCase().replace(/[^a-z0-9_-]+/g,'-').replace(/^[._-]+|[-_]+$/g,'').slice(0,100)||'spark-blog';
  const existing=existsSync(dest);
  if(existing&&(!statSync(dest).isDirectory()||readdirSync(dest).some(f=>f!=='.git')))throw Error('Destination must be empty (except .git). Nothing was overwritten.');
  const core=localCore?'file:'+localCore:CORE_VERSION;
  const parent=dirname(dest);
  if(!existsSync(parent))mkdirSync(parent,{recursive:true});
  const stage=join(parent,'.spark-create-'+randomBytes(8).toString('hex'));
  try{
    mkdirSync(stage,{mode:0o700});
    for(const entry of readdirSync(join(root,'template-ssr'))) cpSync(join(root,'template-ssr',entry),join(stage,entry),{recursive:true,errorOnExist:true,force:false});
    renameSync(join(stage,'_gitignore'),join(stage,'.gitignore'));
    const p=join(stage,'package.json');const json=JSON.parse(readFileSync(p,'utf8'));json.name=name;json.dependencies={'spark-ssr-rust':core};writeFileSync(p,JSON.stringify(json,null,2)+'\n');
    chmodSync(join(stage,'spark-ssr'),0o755);
    const secrets=join(stage,'.spark');mkdirSync(secrets,{mode:0o700});
    const password=randomBytes(16).toString('hex');
    writeFileSync(join(secrets,'session-secret'),randomBytes(32).toString('hex')+'\n',{mode:0o600});
    writeFileSync(join(secrets,'admin-password'),password+'\n',{mode:0o600});
    if(existing){
      const moved=[];
      try{for(const entry of readdirSync(stage)){
        const target=join(dest,entry);
        if(existsSync(target))throw Error('Destination changed while scaffolding.');
        renameSync(join(stage,entry),target);moved.push(entry);
      }}catch(error){for(const entry of moved.reverse())renameSync(join(dest,entry),join(stage,entry));throw error;}
      rmSync(stage,{recursive:true,force:true});
    }else{if(existsSync(dest))throw Error('Destination appeared during scaffolding.');renameSync(stage,dest);}
    console.log('\n⚡ Spark SSR HTML · Rust · SQLite');
    console.log('\nCreated '+dest+'\n');
    console.log('Author login: author@example.invalid');
    console.log('Password: '+password+' (saved privately in .spark/admin-password)');
    console.log('\n  cd '+JSON.stringify(dest)+'\n  bun install\n  bun run dev\n\nOr: npm install && npm run dev. The spark-ssr-rust package supplies the native executable.');
  }finally{if(existsSync(stage))rmSync(stage,{recursive:true,force:true});}
}
main().catch(e=>fail(e.message));
