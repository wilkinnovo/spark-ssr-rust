// Optional public WebSocket projections. All subscription and JSON mapping
// comes from a validated public config. Remote bytes never become HTML or code.
const loadStarted=Date.now();
async function streamConfig() {
  // A first-load outage must not permanently disable a configured stream.
  for(let attempt=0; ; attempt++) {
    if(navigator.onLine) {
      const response=await fetch('/__spark/streams.json',{
        cache:'no-store',signal:AbortSignal.timeout(8000)
      }).catch(()=>null);
      if(response?.ok || response?.status===404) return response;
    }
    await new Promise(resolve=>{
      const resume=()=>{clearTimeout(timer);window.removeEventListener('online',resume);resolve();};
      const timer=setTimeout(resume,Math.min(30000,1000*2**Math.min(attempt,5)));
      window.addEventListener('online',resume,{once:true});
    });
  }
}
const configResponse = await streamConfig();
if (configResponse?.ok) {
  const configs = await configResponse.json();
  const pattern = /^[A-Z0-9]{2,20}$/;
  const maxAge = 30000;
  let keys=[], signature='', feeds=[], suspended=false, frame=0, initialSettled=false;
  let baselines=new Map();
  const usd = new Intl.NumberFormat('en-US',{style:'currency',currency:'USD',minimumFractionDigits:2,maximumFractionDigits:2});
  const small = new Intl.NumberFormat('en-US',{style:'currency',currency:'USD',maximumSignificantDigits:6});
  function at(value,path) {
    for(const field of path.split('.')){
      if(value===null || typeof value!=='object' || !Object.hasOwn(value,field)) return undefined;
      value=value[field];
    }
    return value;
  }
  function subscription(value, symbols) {
    if(Array.isArray(value)) return value.map(v=>subscription(v,symbols));
    if(value && typeof value==='object'){
      if(Object.keys(value).length===1 && Object.hasOwn(value,'$symbols')){
        const options=value.$symbols;
        const prefix=typeof options?.prefix==='string'?options.prefix.slice(0,32):'';
        const suffix=typeof options?.suffix==='string'?options.suffix.slice(0,32):'';
        return symbols.map(key=>prefix+(options?.case==='lower'?key.toLowerCase():key)+suffix);
      }
      return Object.fromEntries(Object.entries(value).map(([key,val])=>[key, subscription(val,symbols)]));
    }
    return value;
  }
  const compactPrice=n=>{
    const rounded=Number(n.toPrecision(4));
    if(rounded>0&&rounded<.0001){
      const [mantissa,exponent]=rounded.toExponential().split('e');
      const zeros=String(-Number(exponent)-1).replace(/\d/g,d=>String.fromCharCode(0x2080+Number(d)));
      return '$0.0'+zeros+mantissa.replace('.','');
    }
    return '$'+String(rounded);
  };
  function money(n) {
    if(document.documentElement.hasAttribute('data-spark-compact-prices')&&n<10)return compactPrice(n);
    return n>=10?usd.format(n):small.format(n);
  }
  function setText(node,text){if(node && node.textContent!==text) node.textContent=text;}
  function fresh(tick,now){return tick && tick.time<=now+5000 && now-tick.time<maxAge;}
  function paint() {
    frame=0;
    const now=Date.now();
    const rows=[...document.querySelectorAll('[data-spark-stream-key]')];
    const streaming=new Set(),visible=new Set();
    for(const row of rows){
      const key=row.dataset.sparkStreamKey;
      if(!pattern.test(key))continue;
      visible.add(key);
      const baseline=Number(row.dataset.sparkStreamBaseline);
      let tick=null;
      for (const feed of feeds) {
        const candidate=feed.ticks.get(key);
        if(!navigator.onLine||feed.socket?.readyState!==WebSocket.OPEN||!fresh(candidate,now)||!(baseline>0))continue;
        let projected=candidate;
        if(feed.config.convertWith && candidate.quote==='USDT'){
          const reference=feed.config.convertWith;
          const fx=feeds.map(f=>f.ticks.get(reference)).find(t=>fresh(t,now)&&t.quote==='USD'&&Math.abs(t.price-1)<.05&&Math.abs(t.open-1)<.05);
          if(fx)projected={...candidate,price:candidate.price*fx.price,open:candidate.open*fx.open,quote:'USD'};
        }
        if(Math.abs(projected.price/baseline-1)<.15){
          if(!tick||tick.quote!=='USD'&&projected.quote==='USD')tick=projected;
          if(tick.quote==='USD')break;
        }
      }
      const price=row.querySelector('[data-spark-stream-price]');
      const change=row.querySelector('[data-spark-stream-change]');
      if(tick){
        streaming.add(key);
        const percent=100*(tick.price/tick.open-1);
        setText(price,(tick.quote==='USDT'?'≈':'')+money(tick.price));
        setText(change,(percent>0?'+':'')+percent.toFixed(2)+'%');
        change?.classList.toggle('up',percent>0);
        change?.classList.toggle('down',percent<0);
        row.dataset.sparkStreamLive='true';
        row.dataset.sparkStreamState='live';
      }else{
        setText(price,row.dataset.sparkStreamFallbackPrice??'');
        setText(change,row.dataset.sparkStreamFallbackChange??'');
        const percent=Number.parseFloat(row.dataset.sparkStreamFallbackChange);
        change?.classList.toggle('up',percent>0);
        change?.classList.toggle('down',percent<0);
        delete row.dataset.sparkStreamLive;
        const stamp=Number(row.dataset.sparkStreamSnapshotTime);
        row.dataset.sparkStreamState=stamp>0&&now-stamp>120000?'delayed':'snapshot';
      }
    }
    // Give the first actual quote a brief chance to arrive. If a collector
    // snapshot already exists, reveal it after 3s; an empty feed gets 8s.
    // Never restart the placeholder on a live-panel refresh or navigation.
    if(streaming.size>0||now-loadStarted>=(visible.size?3000:8000))initialSettled=true;
    const waiting=navigator.onLine&&!initialSettled&&configs.length>0&&!!document.querySelector('[data-spark-stream-loading]');
    for(const node of document.querySelectorAll('[data-spark-stream-loading]'))node.hidden=!waiting;
    for(const node of document.querySelectorAll('[data-spark-stream-empty]'))node.hidden=waiting||visible.size>0;
    for(const node of document.querySelectorAll('[data-spark-stream-status]')) {
      const stamp=Number(node.dataset.sparkStreamSnapshotTime);
      const state=!navigator.onLine?'offline':waiting?'loading':streaming.size===0?(visible.size===0?'offline':stamp>0&&now-stamp>120000?'delayed':'snapshot'):streaming.size===visible.size?'live':'mixed';
      node.dataset.sparkStreamState=state;
      const compact=node.dataset.sparkStreamStatus==='compact';
      setText(node,state==='loading'?'Loading':state==='offline'?'Offline':state==='delayed'?'Delayed':state==='snapshot'?(compact?'Snapshot':'Collector snapshot'):state==='live'?(compact?'Live':'Live exchange'):(compact?'Mixed':'Mixed · '+streaming.size+'/'+visible.size+' live'));
      node.title=streaming.size+'/'+visible.size+' symbols receiving fresh exchange quotes';
    }
  }
  function queue(){if(!frame)frame=requestAnimationFrame(paint);}
  function close(feed){
    clearTimeout(feed.retry);
    feed.retry=0;
    const old=feed.socket;feed.socket=null;
    feed.ticks.clear();
    old?.close();
    queue();
  }
  function reconnect(feed) {
    close(feed);
    if(navigator.onLine&&!suspended && feeds.includes(feed) && keys.length){
      feed.retry=setTimeout(()=>connect(feed),Math.min(30000,1000*2**Math.min(feed.attempt++,5)));
    }
  }
  function feedKeys(feed){return [...new Set([...keys,...Object.keys(feed.config.referenceRates||{})])];}
  function connect(feed){
    if(!navigator.onLine || suspended || !feeds.includes(feed) || !keys.length || feed.socket || (feed.config.channel&&!keys.includes(feed.config.channel.symbol)))return;
    let ws;
    try{ws=new WebSocket(feed.config.url);feed.socket=ws;feed.channel=null;}
    catch{reconnect(feed);return;}
    feed.last=Date.now();
    ws.onopen=()=>{
      if(feed.socket!==ws)return;
      try{ws.send(JSON.stringify(subscription(feed.config.subscribe,feedKeys(feed))));}
      catch{reconnect(feed);}
    };
    ws.onmessage=({data})=>{
      if(feed.socket!==ws || typeof data!=='string' || data.length>65536)return;
      let message;
      try{message=JSON.parse(data);}catch{return;}
      const cfg=feed.config;
      const now=Date.now();
      let key;
      if(cfg.channel){
        const c=cfg.channel;
        if(Object.entries(c.ackMatch).every(([path,value])=>at(message,path)===value)){
          const channel=at(message,c.ackId);
          if(Number.isInteger(channel)||typeof channel==='string')feed.channel=channel;
          return;
        }
        if(feed.channel===null||at(message,c.messageId)!==feed.channel)return;
        key=c.symbol;
        if(c.heartbeatPath&&at(message,c.heartbeatPath)===c.heartbeatValue){
          feed.last=now;
          return;
        }
      }else{
        if(Object.entries(cfg.match||{}).some(([path,value])=>at(message,path)!==value))return;
        const raw=at(message,cfg.key);
        if(typeof raw!=='string'||!raw.endsWith(cfg.stripSuffix))return;
        key=(cfg.stripSuffix?raw.slice(0,-cfg.stripSuffix.length):raw).toUpperCase();
      }
      if(!feedKeys(feed).includes(key))return;
      const price=Number(at(message,cfg.price));
      const open=cfg.absoluteChange?price-Number(at(message,cfg.absoluteChange)):Number(at(message,cfg.open));
      const stamp=cfg.timeFormat==='received'?now:at(message,cfg.time);
      const time=cfg.timeFormat==='iso'?Date.parse(stamp):Number(stamp);
      const tick={price,open,time,quote:cfg.quote};
      if(!(price>0&&open>0&&Number.isFinite(price+open)&&Number.isFinite(time)&&fresh(tick,now)))return;
      const baseline=baselines.get(key)??cfg.referenceRates?.[key];
      if(!(baseline>0&&Math.abs(price/baseline-1)<.15))return;
      if((feed.ticks.get(key)?.time??0)>time)return;
      feed.ticks.set(key,tick);feed.last=now;feed.attempt=0;
      queue();
    };
    ws.onerror=()=>{if(feed.socket===ws)reconnect(feed);};
    ws.onclose=()=>{if(feed.socket===ws)reconnect(feed);};
  }
  function restart(){
    for(const feed of feeds)close(feed);
    feeds=configs.map(config=>({config,ticks:new Map(),socket:null,last:0,retry:0,attempt:0}));
    for(const feed of feeds)connect(feed);
  }
  function refresh(){
    const rows=[...document.querySelectorAll('[data-spark-stream-key]')];
    baselines=new Map(rows.filter(row=>pattern.test(row.dataset.sparkStreamKey)).map(row=>[row.dataset.sparkStreamKey,Number(row.dataset.sparkStreamBaseline)]));
    const next=[...baselines.keys()].sort().slice(0,64);
    const sig=next.join(',');
    if(sig!==signature){signature=sig;keys=next;restart();}
    queue();
  }
  refresh();
  window.addEventListener('spark:live',refresh);
  window.addEventListener('spark:navigation',refresh);
  window.addEventListener('pagehide',()=>{suspended=true;for(const feed of feeds)close(feed);});
  window.addEventListener('pageshow',event=>{if(event.persisted){suspended=false;restart();refresh();}});
  window.addEventListener('offline',()=>{
    for(const feed of feeds)close(feed);
    paint();
  });
  window.addEventListener('online',()=>{
    for(const feed of feeds){clearTimeout(feed.retry);feed.retry=0;feed.attempt=0;if(!feed.socket)connect(feed);}
    queue();
  });
  function checkFreshness(){
    if(suspended)return;
    for(const feed of feeds)if(feed.socket&&Date.now()-feed.last>maxAge)reconnect(feed);
    queue();
  }
  document.addEventListener('visibilitychange',()=>{if(!document.hidden)checkFreshness();});
  setInterval(checkFreshness,1000);
}
