// Optional declarative, server-rendered search suggestions. Fetch only the
// app's own HTML fragment and preserve ordinary GET form submissions.
const formSelector='form[data-spark-suggest]';
const states=new WeakMap();
const watching=new Set();

function state(form) {
  if(states.has(form))return states.get(form);
  const input=form.querySelector('[data-spark-suggest-input]');
  const menu=form.querySelector('[data-spark-suggest-menu]');
  if(!input||!menu)return null;
  const s={form,input,menu,timer:0,request:null,version:0,index:-1,choices:[]};
  states.set(form,s);watching.add(s);
  return s;
}
function cancel(s){
  clearTimeout(s.timer);s.timer=0;
  s.request?.abort();s.request=null;s.version++;
  s.menu.setAttribute('aria-busy','false');
}
function select(s,index){
  s.index=index;
  for(const [i,option] of s.choices.entries())option.setAttribute('aria-selected',String(i===index));
  const choice=s.choices[index];
  if(choice){
    s.input.setAttribute('aria-activedescendant',choice.id);
    choice.scrollIntoView({block:'nearest'});
  }else s.input.removeAttribute('aria-activedescendant');
}
function show(s){
  s.menu.hidden=false;s.input.setAttribute('aria-expanded','true');
}
function hide(s){
  cancel(s);s.menu.hidden=true;s.input.setAttribute('aria-expanded','false');select(s,-1);
}
function message(s,text){
  const p=document.createElement('p');p.setAttribute('role','status');p.textContent=text;
  s.menu.replaceChildren(p);s.choices=[];select(s,-1);
}
function loading(s){
  const div=document.createElement('div');div.className='search-loading';div.setAttribute('role','status');div.setAttribute('aria-label','Searching');
  for(let i=0;i<2;i++){const shim=document.createElement('i');shim.className='loading-shim';div.append(shim);}
  s.menu.replaceChildren(div);s.choices=[];select(s,-1);
  s.menu.setAttribute('aria-busy','true');show(s);
}
async function lookup(s,term,version){
  if(s.version!==version||!s.form.isConnected)return;
  let endpoint;
  try{endpoint=new URL(s.form.dataset.sparkSuggest,location.href);if(endpoint.origin!==location.origin)throw Error();}catch{message(s,'Search unavailable.');return;}
  endpoint.searchParams.set(s.input.name||'q',term);
  const request=new AbortController();s.request=request;
  const timer=setTimeout(()=>request.abort(),8000);
  try{
    const response=await fetch(endpoint,{headers:{'X-Spark-Suggest':'1'},cache:'no-store',redirect:'error',signal:request.signal});
    if(!response.ok||!response.headers.get('content-type')?.includes('text/html'))throw Error();
    const rendered=new DOMParser().parseFromString(await response.text(),'text/html');
    const fragment=rendered.querySelector('[data-spark-suggestions]');
    if(!fragment)throw Error();
    if(s.version!==version||!s.form.isConnected)return;
    // The server is the template author. Only same-origin result links are
    // imported; scripts, inline handlers and embedded active content are not.
    for(const node of fragment.querySelectorAll('script,style,iframe,object,embed,link,form,meta,base'))node.remove();
    for(const node of fragment.querySelectorAll('*')){
      for(const attr of [...node.attributes])if(attr.name.toLowerCase().startsWith('on')||attr.name==='srcdoc')node.removeAttribute(attr.name);
    }
    for(const link of fragment.querySelectorAll('a[href]')){
      let url;
      try{url=new URL(link.getAttribute('href'),location.href);}catch{}
      if(!url||url.origin!==location.origin||!['http:','https:'].includes(url.protocol))link.remove();
    }
    s.menu.replaceChildren(...Array.from(fragment.childNodes,node=>document.importNode(node,true)));
    s.choices=[...s.menu.querySelectorAll('a[data-spark-suggest-option][href]')];
    s.choices.forEach((link,i)=>{
      link.id=(s.menu.id||'spark-suggest')+'-option-'+i;
      link.setAttribute('role','option');link.setAttribute('tabindex','-1');
    });
    select(s,-1);show(s);
  }catch{
    if(s.version===version&&s.form.isConnected){message(s,'Search unavailable. You can still submit your query.');show(s);}
  }finally{
    clearTimeout(timer);
    if(s.request===request){s.request=null;s.menu.setAttribute('aria-busy','false');}
  }
}
function schedule(s){
  cancel(s);
  const term=s.input.value.trim().slice(0,Math.min(180,s.input.maxLength>0?s.input.maxLength:180));
  if(!term){hide(s);s.menu.replaceChildren();s.choices=[];return;}
  loading(s);const version=s.version;
  s.timer=setTimeout(()=>lookup(s,term,version),160);
}
document.addEventListener('input',event=>{
  const form=event.target.closest?.(formSelector);if(!form)return;
  const s=state(form);if(s&&event.target===s.input)schedule(s);
});
document.addEventListener('focusin',event=>{
  const form=event.target.closest?.(formSelector);if(!form)return;
  const s=state(form);if(s&&event.target===s.input&&s.input.value.trim())schedule(s);
});
document.addEventListener('focusout',event=>{
  const form=event.target.closest?.(formSelector);if(!form)return;
  const s=state(form);if(s&&!form.contains(event.relatedTarget))hide(s);
});
document.addEventListener('mousedown',event=>{
  if(event.target.closest?.(formSelector+' [data-spark-suggest-option]'))event.preventDefault();
});
document.addEventListener('keydown',event=>{
  const form=event.target.closest?.(formSelector);if(!form)return;
  const s=state(form);if(!s||event.target!==s.input)return;
  if(event.key==='Escape'){event.preventDefault();hide(s);return;}
  if(!s.choices.length||!['ArrowUp','ArrowDown'].includes(event.key))return;
  event.preventDefault();show(s);
  select(s,event.key==='ArrowDown'?(s.index+1)%s.choices.length:s.index<=0?s.choices.length-1:s.index-1);
});
document.addEventListener('submit',event=>{
  const form=event.target.closest?.(formSelector);if(!form)return;
  const s=state(form);if(!s)return;
  const selected=s.choices[s.index]||(!s.menu.hidden&&form.hasAttribute('data-spark-suggest-select-first')?s.choices[0]:null);
  if(selected){event.preventDefault();selected.click();hide(s);}
},true);
document.addEventListener('click',event=>{
  const option=event.target.closest?.(formSelector+' [data-spark-suggest-option]');
  if(option){const s=state(option.closest(formSelector));if(s)hide(s);}
});
function cleanup(){for(const s of watching)if(!s.form.isConnected){cancel(s);watching.delete(s);}}
window.addEventListener('spark:navigation',cleanup);
window.addEventListener('pagehide',()=>{for(const s of watching)cancel(s);});
