// Optional framework-owned state, with a deliberately pure expression grammar.
// No eval, function calls, script hooks, remote code, or application JS.
(() => {
const values = new Map();
const keyPattern = /^[A-Za-z_][A-Za-z0-9_]*$/;
const persistent = new Set();
const persistWhen = new Map();
const tokenRE = /\s*(?:(state\.[A-Za-z_]\w*|true|false|null)|(\d+(?:\.\d+)?)|('(?:[^'\\]|\\.)*'|"(?:[^"\\]|\\.)*")|(===|!==|==|!=|<=|>=|&&|\|\||\?\?|[!?:()<>+*\/%-]))/gy;
function evaluate(source) {
  if (source.length>1024) return null;
  let tokens=[],pos=0;
  tokenRE.lastIndex=0;
  while(tokenRE.lastIndex<source.length){
    if(!source.slice(tokenRE.lastIndex).trim())break;
    const t=tokenRE.exec(source);if(!t||tokens.length>=128)return null;
    if(t[1])tokens.push({value:t[1].startsWith('state.')?()=>values.get(t[1].slice(6))??null:()=>t[1]==='true'?true:t[1]==='false'?false:null});
    else if(t[2])tokens.push({value:()=>Number(t[2])});
    else if(t[3])tokens.push({value:()=>t[3].slice(1,-1).replace(/\\(['"\\])/g,'$1')});
    else tokens.push({op:t[4]});
  }
  const at=op=>tokens[pos]?.op===op;
  const consume=op=>{if(at(op)){pos++;return true}return false};
  const need=op=>{if(!consume(op))throw Error('invalid state expression')};
  function primary(){
    if(consume('!')){const a=primary();return()=>!a()}
    if(consume('-')){const a=primary();return()=>-Number(a())}
    if(consume('(')){const a=parse(0);need(')');return a}
    const item=tokens[pos++];if(!item?.value)throw Error('expected data path');return item.value
  }
  const precedence={'??':1,'||':1,'&&':2,'==':3,'===':3,'!=':3,'!==':3,'<':4,'>':4,'<=':4,'>=':4,'+':5,'-':5,'*':6,'/':6,'%':6};
  function parse(min){
    let left=primary();
    while((precedence[tokens[pos]?.op]||0)>=Math.max(min,1)){
      const op=tokens[pos++].op;
      const right=parse(precedence[op]+1),a=left;
      left=()=>{
        const x=a();
        if(op==='||')return x||right();if(op==='&&')return x&&right();if(op==='??')return x??right();
        const y=right();
        switch(op){case'==':case'===':return x===y;case'!=':case'!==':return x!==y;case'<':return x<y;case'>':return x>y;case'<=':return x<=y;case'>=':return x>=y;case'+':return x+y;case'-':return x-y;case'*':return x*y;case'/':return x/y;case'%':return x%y;default:return null}
      }
    }
    if(min===0&&consume('?')){const c=left,y=parse(0);need(':');const n=parse(0);left=()=>c()?y():n()}
    return left
  }
  try{const fn=parse(0);return pos===tokens.length?fn():null}catch{return null}
}
function readObject(raw){try{const v=JSON.parse(raw);return v&&!Array.isArray(v)&&typeof v==='object'?v:{}}catch{return {}}}
function scalar(v){return v===null||['string','boolean','number'].includes(typeof v)}
function store(key,value){
  if(!keyPattern.test(key)||!scalar(value))return;
  values.set(key,value);

}
function keyFor(input,attr){
  const key=input.getAttribute(attr)?.replace(/^state\./,'');
  return keyPattern.test(key||'')?key:null
}
const controls='[bind\\:value],[bind\\:checked],[bind\\:group]';
const boolAttrs=new Set(['disabled','checked','selected','hidden','required','multiple','readonly','open']);
const allowed=new Set(['class','id','title','alt','value','placeholder','src','href','action','formaction','poster','name','type','width','height','role','tabindex',...boolAttrs]);
function safeUrl(value){
  try{const url=new URL(value,location.href);return ['http:','https:','mailto:','tel:'].includes(url.protocol)?value:'#'}catch{return '#'}
}
function sync(){
  for(const node of document.querySelectorAll(controls)){
    const attr=node.hasAttribute('bind:checked')?'bind:checked':node.hasAttribute('bind:group')?'bind:group':'bind:value';
    const key=keyFor(node,attr);if(!key)continue;
    if(!node.getAttribute('name'))node.name=key;
    if(!values.has(key) && (attr!=='bind:group'||node.checked))store(key,attr==='bind:checked'?node.checked:node.value);
    const value=values.get(key);
    if(attr==='bind:checked'){node.checked=!!value}
    else if(attr==='bind:group'){node.checked=String(value)===node.value}
    else if(node.type!=='file'&&String(value??'')!==node.value){node.value=String(value??'')}
  }
  for(const node of document.querySelectorAll('[data-spark-text]'))node.textContent=String(evaluate(node.dataset.sparkText)??'');
  for(const node of document.querySelectorAll('[data-spark-visible]'))node.hidden=!evaluate(node.dataset.sparkVisible);
  for(const node of document.querySelectorAll('[data-spark-reactive]'))for(const attr of [...node.attributes]){
    if(!attr.name.startsWith('data-spark-expr-'))continue;
    const name=attr.name.slice(16);
    if(!allowed.has(name)&&!name.startsWith('aria-')&&!name.startsWith('data-'))continue;
    const value=evaluate(attr.value);
    if(boolAttrs.has(name)){node.toggleAttribute(name,!!value);continue}
    const scalarValue=String(value??'');
    node.setAttribute(name,['src','href','action','formaction','poster'].includes(name)?safeUrl(scalarValue):scalarValue);
  }
}
// Conditional persistence is opt-in per field. A denied preference is
// removed from storage (not merely hidden), while its session value survives.
function allowedToPersist(key) {
  return !persistWhen.has(key) || !!evaluate(persistWhen.get(key));
}
function restore(key) {
  if(values.has(key)||!allowedToPersist(key))return;
  try {
    const raw=localStorage.getItem('spark-state:'+key);
    if(raw!==null){const v=JSON.parse(raw);if(scalar(v))values.set(key,v)}
  }catch{}
}
function syncPersistence() {
  for(const key of persistent)try {
    const storageKey='spark-state:'+key;
    if(!allowedToPersist(key)) {
      if(localStorage.getItem(storageKey)!==null)localStorage.removeItem(storageKey);
    }else if(values.has(key)){
      const raw=JSON.stringify(values.get(key));
      if(localStorage.getItem(storageKey)!==raw)localStorage.setItem(storageKey,raw);
    }
  }catch{}
}
function init(){
  for(const scope of document.querySelectorAll('[data-spark-persist]')) {
    for(const key of scope.dataset.sparkPersist.split(/\s+/))if(keyPattern.test(key))persistent.add(key);
  }
  for(const scope of document.querySelectorAll('[data-spark-persist-when]')) {
    for(const [key,expr] of Object.entries(readObject(scope.dataset.sparkPersistWhen))){
      if(persistent.has(key)&&typeof expr==='string')persistWhen.set(key,expr);
    }
  }
  const defaults=[...document.querySelectorAll('[data-spark-state]')]
    .flatMap(scope=>Object.entries(readObject(scope.dataset.sparkState)));
  for(const key of persistent)if(!persistWhen.has(key))restore(key);
  for(const [key,value] of defaults)if(!values.has(key)&&!persistWhen.has(key))store(key,value);
  for(const key of persistent)if(persistWhen.has(key))restore(key);
  for(const [key,value] of defaults)if(!values.has(key))store(key,value);
  sync();syncPersistence();
}
document.addEventListener('input',event=>{
  const node=event.target;
  if(!(node instanceof HTMLInputElement||node instanceof HTMLTextAreaElement||node instanceof HTMLSelectElement))return;
  const attr=node.hasAttribute('bind:checked')?'bind:checked':node.hasAttribute('bind:group')?'bind:group':node.hasAttribute('bind:value')?'bind:value':null;
  if(!attr)return;
  const k=keyFor(node,attr);if(!k||node.type==='file'||attr==='bind:group'&&!node.checked)return;
  store(k,attr==='bind:checked'?node.checked:node.value);sync();syncPersistence();
});
document.addEventListener('click',event=>{
  const node=event.target.closest?.('[data-spark-set],[data-spark-toggle]');if(!node)return;
  if(node.hasAttribute('data-spark-set'))for(const [key,value] of Object.entries(readObject(node.dataset.sparkSet)))store(key,value);
  if(node.hasAttribute('data-spark-toggle')){const key=node.dataset.sparkToggle;store(key,!values.get(key))}
  sync();syncPersistence();
});
window.addEventListener('spark:navigation',init);
window.addEventListener('spark:live',init);
// A root state declaration can be initialized synchronously in <head>,
// before styles and body are parsed. Hydrate remaining controls once the DOM
// exists, without resetting values already restored from local storage.
if(document.readyState==='loading'){
  init();
  document.addEventListener('DOMContentLoaded',init,{once:true});
}else init();
})();
