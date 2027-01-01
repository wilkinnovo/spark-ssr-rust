// Opt-in declarative copy/download/share actions. The app supplies
// an HTML/SVG document; the framework handles the browser APIs.
async function copyLink(button) {
  const literal=button.hasAttribute('data-spark-copy-text');
  let value;
  if(literal) {
    value=button.getAttribute('data-spark-copy-text');
    if(!value)return;
  }else{
    const url=new URL(button.dataset.sparkCopy||location.href,location.href);
    if(!['http:','https:'].includes(url.protocol))return;
    value=url.href;
  }
  try{
    if(navigator.clipboard&&isSecureContext)await navigator.clipboard.writeText(value);
    else{
      const input=document.createElement('textarea');
      input.value=value;input.setAttribute('readonly','');
      input.className='spark-copy-fallback';
      button.after(input);input.select();
      const copied=document.execCommand('copy');input.remove();
      if(!copied)throw Error('Clipboard unavailable');
    }
    if(literal){
      // Preserve icon markup and emit a transient, styleable success state.
      const label=button.getAttribute('aria-label');
      button.setAttribute('data-spark-copied','true');
      button.setAttribute('aria-label','Copied');
      setTimeout(()=>{
        if(!button.isConnected)return;
        button.removeAttribute('data-spark-copied');
        if(label===null)button.removeAttribute('aria-label');
        else button.setAttribute('aria-label',label);
      },2000);
    }else{
      const original=button.textContent;
      button.textContent='Copied ✓';
      setTimeout(()=>{if(button.isConnected)button.textContent=original},2000);
    }
  }catch{prompt(literal?'Copy this text':'Copy this link',value)}
}
const svgNamespace='http://www.w3.org/2000/svg';
// Optional declarative QR marker. Generate only on export; the page and
// its public data never depend on the encoder or another service.
async function populateQr(clone) {
  const markers=[...clone.querySelectorAll('[data-spark-qr-url]')].slice(0,4);
  if(!markers.length)return;
  const {default:qrcode}=await import('/__spark/qrcode.mjs');
  for(const marker of markers){
    const url=new URL(marker.dataset.sparkQrUrl,location.href);
    if(!['http:','https:'].includes(url.protocol)||url.username||url.password||url.href.length>1024)continue;
    const x=Number(marker.dataset.sparkQrX);
    const y=Number(marker.dataset.sparkQrY);
    const size=Number(marker.dataset.sparkQrSize);
    if(![x,y,size].every(Number.isFinite)||size<32||size>1000)continue;
    const code=qrcode(0,'M'); code.addData(url.href,'Byte'); code.make();
    const n=code.getModuleCount(),scale=Math.floor(size/(n+8)),width=scale*(n+8);
    if(scale<1)continue;
    let path='';
    for(let row=0;row<n;row++)for(let col=0;col<n;col++)
      if(code.isDark(row,col))path+='M'+(col+4)+' '+(row+4)+'h1v1h-1z';
    const rect=document.createElementNS(svgNamespace,'rect');
    rect.setAttribute('width',n+8);rect.setAttribute('height',n+8);rect.setAttribute('fill','white');
    const modules=document.createElementNS(svgNamespace,'path');
    modules.setAttribute('d',path);modules.setAttribute('fill','black');
    marker.setAttribute('transform','translate('+Math.floor(x-width/2)+' '+Math.floor(y-width/2)+') scale('+scale+')');
    marker.replaceChildren(rect,modules);
  }
}
// Draw opt-in raster logos over the self-contained SVG, using anonymous
// CORS and the page's existing exact image-origin CSP. No remote SVG
// markup is inserted, no credentials are sent, and failed logos retain
// the exported initials. The clone remains free of external resources.
async function logoForExport(node,width,height) {
  const url=new URL(node.dataset.sparkExportImage,location.href);
  if(url.username||url.password||!(url.origin===location.origin||url.protocol==='https:'))return null;
  const [x,y,w,h]=['x','y','width','height'].map(a=>Number(node.getAttribute(a)));
  if(![x,y,w,h].every(Number.isFinite)||x<0||y<0||w<=0||h<=0||x+w>width||y+h>height)return null;
  const img=new Image();
  img.crossOrigin='anonymous';img.referrerPolicy='no-referrer';img.src=url.href;
  let timeout;
  try{
    await Promise.race([img.decode(),new Promise((_,reject)=>{timeout=setTimeout(()=>reject(Error('Logo unavailable')),2500)})]);
    if(!img.naturalWidth||!img.naturalHeight||img.naturalWidth>4096||img.naturalHeight>4096)return null;
    return {img,x,y,w,h,circle:node.dataset.sparkExportShape==='circle'};
  }catch{img.src='';return null}
  finally{clearTimeout(timeout)}
}
async function svgFile(button){
  const id=button.dataset.sparkDownloadSvg||button.dataset.sparkShareSvg||button.dataset.sparkDownloadGif;
  const source=document.getElementById(id);
  if(!(source instanceof SVGSVGElement))return null;
  const clone=source.cloneNode(true);
  const width=Math.min(2000,Math.max(1,Number(clone.getAttribute('width'))||1200));
  const height=Math.min(2000,Math.max(1,Number(clone.getAttribute('height'))||630));
  const logos=Promise.all([...clone.querySelectorAll('image[data-spark-export-image]')].slice(0,4)
    .map(node=>logoForExport(node,width,height).catch(()=>null)));
  await populateQr(clone);
  // A self-contained card never loads remote resources or executable markup.
  for(const node of clone.querySelectorAll('script,foreignObject,image,iframe,use,animate,set'))node.remove();
  for(const node of [clone,...clone.querySelectorAll('*')])for(const attr of [...node.attributes]){
    if(attr.name.startsWith('on')||attr.name==='href'||attr.name==='xlink:href')node.removeAttribute(attr.name);
  }
  clone.setAttribute('xmlns','http://www.w3.org/2000/svg');
  clone.removeAttribute('hidden');
  if(button.hasAttribute('data-spark-download-gif')){
    const {renderGif}=await import('/__spark/gif-export.js');
    const blob=await renderGif(clone,width,height,await logos);
    const filename=(button.dataset.sparkFilename||'replay.gif').replace(/[^a-zA-Z0-9._-]/g,'_');
    return new File([blob],filename,{type:'image/gif'});
  }
  const svg=new Blob([new XMLSerializer().serializeToString(clone)],{type:'image/svg+xml'});
  const object=URL.createObjectURL(svg);
  try{
    const img=new Image();img.src=object;await img.decode();
    const canvas=document.createElement('canvas');canvas.width=width;canvas.height=height;
    const context=canvas.getContext('2d');
    context.drawImage(img,0,0,width,height);
    for(const logo of await logos){
      if(!logo)continue;
      const {img,x,y,w,h,circle}=logo;
      context.save();
      if(circle){context.beginPath();context.ellipse(x+w/2,y+h/2,w/2,h/2,0,0,Math.PI*2);context.clip();}
      context.fillStyle='#000';context.fillRect(x,y,w,h);
      context.drawImage(img,x,y,w,h);context.restore();
    }
    const blob=await new Promise(resolve=>canvas.toBlob(resolve,'image/png'));
    if(!blob)throw Error('Card conversion failed');
    const filename=(button.dataset.sparkFilename||'card.png').replace(/[^a-zA-Z0-9._-]/g,'_');
    return new File([blob],filename,{type:'image/png'});
  }finally{URL.revokeObjectURL(object)}
}
function update(){
  for(const button of document.querySelectorAll('[data-spark-share-svg]'))button.hidden=!navigator.share;
  for(const button of document.querySelectorAll('[data-spark-download-gif]'))button.hidden=false;
}
document.addEventListener('click',async event=>{
  const button=event.target.closest?.('[data-spark-copy],[data-spark-copy-text],[data-spark-download-svg],[data-spark-share-svg],[data-spark-download-gif]');
  if(!button)return;
  event.preventDefault();
  if(button.hasAttribute('data-spark-copy')||button.hasAttribute('data-spark-copy-text'))return copyLink(button);
  const gif=button.hasAttribute('data-spark-download-gif');
  const label=button.textContent;
  if(gif){button.disabled=true;button.textContent='Rendering…';}
  try{
    const file=await svgFile(button);
    if(!file)return;
    if(button.hasAttribute('data-spark-share-svg')&&navigator.share){
      const payload={title:button.dataset.sparkShareTitle||document.title,url:location.href};
      if(navigator.canShare?.({...payload,files:[file]}))payload.files=[file];
      await navigator.share(payload);return;
    }
    const object=URL.createObjectURL(file),link=document.createElement('a');
    link.href=object;link.download=file.name;document.body.append(link);link.click();link.remove();
    setTimeout(()=>URL.revokeObjectURL(object),1000);
  }catch(error){
    if(error.name!=='AbortError'){
      if(gif){button.textContent='Retry GIF';return;}
      await copyLink(button);
    }
  }finally{
    if(gif){
      button.disabled=false;
      if(button.textContent==='Rendering…')button.textContent=label;
    }
  }
});
window.addEventListener('spark:navigation',update);
window.addEventListener('spark:live',update);
update();

// Signed receipt chains are opt-in HTML actions. The verifier and its crypto
// fallback are lazy-loaded; other routes never pay the verification cost.
document.addEventListener('click',async event=>{
  const button=event.target.closest?.('[data-spark-chain-verify],[data-spark-chain-download]');
  if(!button)return;
  const panel=button.closest('[data-spark-verify-chain]');
  if(!panel)return;
  event.preventDefault();
  try {
    const mod=await import('/__spark/verify-chain.js');
    if(button.hasAttribute('data-spark-chain-download'))return mod.downloadCheckpoint(panel);
    await mod.verifyPanel(panel);
  }catch {
    const status=panel.querySelector('[data-spark-chain-status]');
    if(status)status.textContent='Verification could not start. Use the standalone verifier.';
  }
});
document.addEventListener('change',event=>{
  if(!event.target.matches?.('[data-spark-chain-source]'))return;
  const panel=event.target.closest('[data-spark-verify-chain]');
  const result=panel?.querySelector('[data-spark-chain-result]');
  const output=panel?.querySelector('[data-spark-chain-checkpoint]');
  const status=panel?.querySelector('[data-spark-chain-status]');
  if(result)result.hidden=true;
  if(output)output.value='';
  if(status)status.textContent='Choose Verify history to check this chain.';
});
