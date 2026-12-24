// Framework-owned verification for a versioned JSON Ed25519 receipt chain.
// Also usable as a standalone Node 22+ verifier (no dependencies).
const prefix = [0x30,0x2a,0x30,0x05,0x06,0x03,0x2b,0x65,0x70,0x03,0x21,0x00];
const encoder = new TextEncoder();
function decode(value,length) {
  if(typeof value!=='string'||value.length>256||!/^[A-Za-z0-9+/]+={0,2}$/.test(value))
    throw Error('Invalid base64 encoding');
  let bytes;
  try {bytes=Uint8Array.from(atob(value),c=>c.charCodeAt(0))}
  catch {throw Error('Invalid base64 encoding')}
  if(bytes.length!==length||btoa(String.fromCharCode(...bytes))!==value)
    throw Error('Invalid base64 encoding');
  return bytes;
}
function validateHead(head) {
  if(!Number.isSafeInteger(head?.seq)||head.seq<1||head.seq>100000)
    throw Error('No signed receipts available, or chain exceeds the verification limit');
  decode(head.signature,64);
}
function validatePin(pin,publicKey,head) {
  if(pin===null)return;
  if(typeof pin!=='object'||Array.isArray(pin)||!Number.isSafeInteger(pin.seq)||pin.seq<1)
    throw Error('Invalid saved checkpoint');
  if(pin.publicKey!==publicKey)throw Error('Saved checkpoint key does not match this chain');
  if(pin.seq>head.seq)throw Error('History truncated before the saved checkpoint');
  decode(pin.signature,64);
}
async function verifier(publicKey,forceFallback) {
  const spki=decode(publicKey,44);
  if(!prefix.every((byte,i)=>byte===spki[i]))throw Error('Unsupported public key; expected Ed25519 SPKI');
  if(!forceFallback&&globalThis.crypto?.subtle) {
    try {
      const key=await crypto.subtle.importKey('spki',spki,'Ed25519',false,['verify']);
      return {method:'Web Crypto',verify:(signature,payload)=>crypto.subtle.verify('Ed25519',key,signature,payload)};
    }catch(error){
      if(error.name!=='NotSupportedError')throw Error('Invalid Ed25519 public key');
    }
  }
  // On plain HTTP LAN origins Web Crypto is unavailable. The strict audited
  // fallback is bundled in the engine; no remote script or app JS is needed.
  const {verify}=await import('/__spark/ed25519.mjs');
  return {method:'bundled Ed25519',verify:(signature,payload)=>verify(signature,payload,spki.slice(12))};
}

export async function verifyLedger(url='/api/ledger',pin=null,read=fetch,options={}) {
  if(pin!==null&&typeof pin!=='object')throw Error('Invalid saved checkpoint');
  let seq=0,previous=null,head,publicKey,check,imported=0,corrections=0;
  do {
    const target=url+(url.includes('?')?'&':'?')+'after='+seq;
    if(options.signal?.aborted)throw Error('Verification cancelled');
    const signal=options.signal
      ? AbortSignal.any([options.signal,AbortSignal.timeout(20000)])
      : AbortSignal.timeout(20000);
    const response=await read(target,{cache:'no-store',redirect:'error',signal});
    if(!response.ok)throw Error('Receipt download failed');
    const page=await response.json();
    if(page.error)throw Error('Receipt API rejected the request');
    if(!head){
      validateHead(page.head);
      head={seq:page.head.seq,signature:page.head.signature};
      publicKey=page.publicKey;
      validatePin(pin,publicKey,head);
      check=await verifier(publicKey,options.forceFallback);
    }
    if(page.publicKey!==publicKey)throw Error('Public key changed during verification');
    if(!Number.isSafeInteger(page.head?.seq)||page.head.seq<head.seq||
       (page.head.seq===head.seq&&page.head.signature!==head.signature))
      throw Error('History changed during verification');
    if(!Array.isArray(page.entries)||!page.entries.length||page.entries.length>100)
      throw Error('Missing or oversized receipt page');
    for(const entry of page.entries){
      if(options.signal?.aborted)throw Error('Verification cancelled');
      const {payload,signature}=entry??{};
      if(typeof payload!=='string'||payload.length>1048576)throw Error('Invalid receipt payload');
      let row;
      try {row=JSON.parse(payload)} catch {throw Error('Invalid receipt JSON')}
      if(row?.version!==1||row.seq!==seq+1||row.previous!==previous||
         !await check.verify(decode(signature,64),encoder.encode(payload)))
        throw Error('Broken receipt at #'+(seq+1));
      seq++;
      if(pin?.seq===seq&&pin.signature!==signature)throw Error('Saved checkpoint does not match');
      if(row.imported===true)imported++;
      if(row.kind==='Correction')corrections++;
      previous=signature;
      if(seq===head.seq)break;
    }
    options.progress?.(seq,head.seq,check.method);
    // Yield between pages for responsive UI, including the non-WebCrypto path.
    if(seq<head.seq)await new Promise(resolve=>setTimeout(resolve,0));
  }while(seq<head.seq);
  if(previous!==head.signature)throw Error('Head signature mismatch');
  return {checkpoint:{publicKey,seq,signature:previous},imported,corrections,method:check.method,pinned:pin!==null};
}
export default verifyLedger;

export async function verifyPanel(panel) {
  const button=panel.querySelector('[data-spark-chain-verify]');
  const status=panel.querySelector('[data-spark-chain-status]');
  const output=panel.querySelector('[data-spark-chain-checkpoint]');
  const result=panel.querySelector('[data-spark-chain-result]');
  const pin=panel.querySelector('[data-spark-chain-pin]');
  const choice=panel.querySelector('[data-spark-chain-source]');
  if(!button||!status||!output||!result||button.disabled)return;
  button.disabled=true;
  if(choice)choice.disabled=true;
  result.hidden=true;output.value='';
  status.textContent='Checking signatures…';
  const controller=new AbortController();
  try {
    const url=new URL(choice?.value||panel.dataset.sparkVerifyChain,location.href);
    if(url.origin!==location.origin||url.username||url.password||url.hash||
       url.searchParams.has('after')||url.searchParams.has('receipt'))
      throw Error('Invalid verification endpoint');
    const raw=pin?.value.trim()||'';
    if(raw.length>4096)throw Error('Saved checkpoint is too large');
    let checkpoint=null;
    if(raw){
      try {checkpoint=JSON.parse(raw)}
      catch {throw Error('Saved checkpoint must be valid JSON')}
      if(!checkpoint||typeof checkpoint!=='object'||Array.isArray(checkpoint))
        throw Error('Invalid saved checkpoint');
    }
    const verified=await verifyLedger(url.href,checkpoint,fetch,{
      signal:controller.signal,
      progress:(current,total,method)=>{
        if(!panel.isConnected)controller.abort();
        status.textContent='Checking signatures: '+current+' / '+total+' ('+method+')…';
      }
    });
    if(!panel.isConnected)return;
    output.value=JSON.stringify(verified.checkpoint);
    result.hidden=false;
    status.textContent=verified.checkpoint.seq+' signatures verified · '+verified.imported+
      ' imported · '+verified.corrections+' correction'+(verified.corrections===1?'':'s')+
      ' · '+(verified.pinned?'Saved checkpoint matched.':'No prior checkpoint; internal consistency only.');
  }catch(error) {
    status.textContent='Verification failed. '+(error?.message||'Unknown error');
  }finally {
    button.disabled=false;
    if(choice)choice.disabled=false;
  }
}

export function downloadCheckpoint(panel) {
  const output=panel.querySelector('[data-spark-chain-checkpoint]');
  if(!output?.value)return;
  const blob=new Blob([output.value+'\n'],{type:'application/json'});
  const url=URL.createObjectURL(blob);
  const link=document.createElement('a');
  link.href=url;link.download='signed-chain-checkpoint.json';
  document.body.append(link);link.click();link.remove();
  setTimeout(()=>URL.revokeObjectURL(url),1000);
}
