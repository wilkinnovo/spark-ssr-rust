// Optional Spark SSR market order-flow enhancement. An exact contract or
// explicitly verified venue asset identity selects a public exchange product.
// The app declares HTML attributes; this framework module owns the sockets.
// Match identities before subscribing. Exchange tickers alone are not identities.
const chains={bnb:'bsc','polygon-ecosystem-token':'polygon','bnb-smart-chain-bep20':'bsc','binance-smart-chain':'bsc','polygon-ecosystem':'polygon',
  'arbitrum-one-network':'arbitrum','optimism-ethereum':'optimism','avalanche-c-chain-network':'avalanche',
  'base-network':'base','solana-network':'solana','ethereum-erc20':'ethereum','tron-trc20':'tron',
  SOL:'solana',ETH:'ethereum',BSC:'bsc',BASE:'base',ARB:'arbitrum',MATIC:'polygon',
  AVAXC:'avalanche',OP:'optimism',SUI:'sui',APT:'aptos',TON:'ton',TRX:'tron','hyperliquid-evm':'hyperevm','hyperliquid':'hyperevm',
  'arbitrum-one':'arbitrum','avalanche-c-chain':'avalanche','polygon-pos':'polygon'};
export const contractKey=(chain,address)=>(Object.hasOwn(chains,chain)?chains[chain]:chain)+':'+
  (/^0x/i.test(address)?address.toLowerCase():address);

// Native coins have no contract address. A venue-qualified symbol AND asset
// name may be declared by a trusted app after independently verifying the
// identity. Never construct this key from a user-supplied ticker or DEX name.
export function spotKey(venue,symbol,name) {
  if(!['usd','usdt','bitfinex'].includes(venue)||!/^([A-Z0-9]{1,20})$/.test(symbol)||
    typeof name!=='string') return null;
  const normalized=name.toLowerCase().replace(/[^a-z0-9]/g,'');
  return normalized&&normalized.length<=80?`spot:${venue}:${symbol}:${normalized}`:null;
}

export function contracts(currencies,products,venue) {
  const map=new Map();
  for(const c of currencies) {
    const symbol=c.id??c.coin;
    if(!products.has(symbol)||!/^([A-Z0-9]{1,20})$/.test(symbol)) continue;
    const spot=spotKey(venue,symbol,c.name);
    if(spot)map.set(spot,{symbol,venue});
    for(const n of c.supported_networks??c.networkList??[]) {
      const address=n.contract_address??n.contractAddress;
      if(!address||n.denomination>1) continue;
      const id=contractKey(n.id??n.network,address);
      map.set(id,{symbol,venue});
    }
  }
  return map;
}

async function json(url) {
  const res=await fetch(url,{
    signal:AbortSignal.timeout(5000),
    credentials:'omit',referrerPolicy:'no-referrer'
  });
  if(!res.ok) throw Error('Listing HTTP '+res.status);
  return res.json();
}
// Only exchange pairs from the spot directory are eligible, never derivatives.
export function bitfinexDirectory(labels,pairs) {
  const products=new Set(pairs.filter(p=>/^(?:[A-Z0-9]{3}USD|[A-Z0-9]{1,20}:USD)$/.test(p))
    .map(p=>p.replace(/:?USD$/,'')));
  return contracts(labels.map(([id,name])=>({id,name})),products,'bitfinex');
}
// Hyperliquid is permissionless: match token IDs or exact EVM contracts,
 // never freely chosen names. Only real USDC spot pairs are eligible.
export function hyperliquidDirectory(meta) {
  const map=new Map(),tokens=new Map(meta.tokens.map(t=>[t.index,t]));
  const quote=tokens.get(0);
  if(quote?.tokenId!=='0x6d1e7cde53ba9467b783cb7c530ce054')return map;
  for(const p of meta.universe) {
    if(p.tokens?.[1]!==0||!(/^@\d+$/.test(p.name)||p.name==='PURR/USDC'))continue;
    const t=tokens.get(p.tokens[0]);
    if(!t||!/^0x[0-9a-f]{32}$/i.test(t.tokenId))continue;
    const product={symbol:p.name,venue:'hyperliquid'};
    map.set(contractKey('hypercore',t.tokenId),product);
    const address=t.evmContract?.address;
    if(typeof address==='string'&&/^0x[0-9a-f]{40}$/i.test(address))
      map.set(contractKey('hyperevm',address),product);
  }
  return map;
}
const venueNames=['usd','usdt','bitfinex','hyperliquid'];
async function listings(venue) {
  if(venue==='hyperliquid') {
    const res=await fetch('https://api.hyperliquid.xyz/info',{
      method:'POST',headers:{'Content-Type':'application/json'},
      body:JSON.stringify({type:'spotMeta'}),signal:AbortSignal.timeout(5000),
      credentials:'omit',referrerPolicy:'no-referrer'
    });
    if(!res.ok)throw Error('Spot directory HTTP '+res.status);
    return hyperliquidDirectory(await res.json());
  }
  if(venue==='bitfinex') {
    const [labels,pairs]=await json('/__spark/orderflow/bitfinex');
    return bitfinexDirectory(labels,pairs);
  }
  if(venue==='usd') {
    const [coins,pairs]=await Promise.all(['currencies','products'].map(p=>json('https://api.exchange.coinbase.com/'+p)));
    return contracts(coins,new Set(pairs.filter(p=>p.status==='online'&&!p.trading_disabled&&p.quote_currency==='USD').map(p=>p.base_currency)),venue);
  }
  const [coins,pairs]=await Promise.all([json('https://www.binance.com/bapi/capital/v1/public/capital/getNetworkCoinAll'),
    json('https://data-api.binance.vision/api/v3/ticker/bookTicker')]);
  return contracts(coins.data,new Set(pairs.filter(p=>p.symbol.endsWith('USDT')&&+p.bidPrice>0&&+p.askPrice>0).map(p=>p.symbol.slice(0,-4))),venue);
}


const hour=3600000, stale=15000, bucket=5000;
const compact=new Intl.NumberFormat('en-US',{notation:'compact',maximumSignificantDigits:4});
const valid=x=>Number.isFinite(+x)&&+x>0;
const close=(a,b)=>valid(a)&&valid(b)&&Math.abs(a/b-1)<.05;
const split=(a,b)=>{
  const share=Math.round(a/(a+b)*1000);
  return {left:compact.format(a),right:compact.format(b),pct:share/10,other:(1000-share)/10};
};

function levels(rows) {
  if(!Array.isArray(rows)||rows.length>50000)return new Map();
  return new Map(rows.filter(row=>Array.isArray(row)&&valid(row[0])&&valid(row[1])).map(([p,q])=>[+p,+q]));
}
function best(side,sign) {
  const top=[];
  for(const price of side.keys()) {
    if(top.length===5 && sign*price<=sign*top[4]) continue;
    top.push(price);
    top.sort((a,b)=>sign*(b-a));
    if(top.length>5) top.pop();
  }
  return {price:top[0],value:top.reduce((sum,p)=>sum+p*side.get(p),0)};
}

export class Venue {
  buckets=new Map();
  last=0;
  id=-1;
  snapshot(bids,asks,now) {
    this.bids=levels(bids);
    this.asks=levels(asks);
    this.last=now;
    this.book=null;
  }
  update(changes,now) {
    if(!this.bids||!Array.isArray(changes)||changes.length>50000) return;
    for(const change of changes) {
      if(!Array.isArray(change))continue;
      const [side,p,q]=change;
      const levels=side==='buy'?this.bids:side==='sell'?this.asks:null;
      if(!levels||!valid(p)) continue;
      if(+q===0) levels.delete(+p);
      else if(valid(q)) levels.set(+p,+q);
    }
    this.book=null;
    this.last=now;
  }
  trade(id,buy,price,size,time,now,history=false) {
    if(!Number.isSafeInteger(id)||id<=this.id||!valid(price)||!valid(size)||
      typeof buy!=='boolean'||!Number.isFinite(time)||time>now+stale||now-time>(history?hour:stale)) return;
    this.id=id;
    if(!this.tradePrice||time>=this.tradePrice.at)this.tradePrice={at:time,price:+price};
    const t=Math.floor(time/bucket)*bucket;
    const amounts=this.buckets.get(t)||[0,0];
    amounts[buy?0:1]+=price*size;
    this.buckets.set(t,amounts);
    this.start=Math.min(this.start??time,time);
  }
  read(now) {
    let buy=0,sell=0;
    for(const [t,amounts] of this.buckets) {
      if(t<=now-hour) this.buckets.delete(t);
      else {buy+=amounts[0];sell+=amounts[1];}
    }
    if(!this.bids?.size||!this.asks.size||now-this.last>stale) return;
    if(!this.book) {
      const bid=best(this.bids,1),ask=best(this.asks,-1);
      if(!(bid.price<ask.price)) return;
      this.book={mid:(bid.price+ask.price)/2,bids:bid.value,asks:ask.value};
    }
    return {...this.book,buy,sell,start:this.start,trade:this.tradePrice,buckets:this.buckets};
  }
}

export function aggregate(market,fx,now) {
  const allowed=v=>!market.venues||market.venues.includes(v);
  const book=allowed('usdt')&&market.usdt.read(now);
  const a=book&&(!market.venues||close(book.mid,market.price))?book:null;
  const b=allowed('usd')&&market.usd.read(now);
  const rate=fx&&now-fx.at<60000&&valid(fx.price)?fx.price:null;
  const parts=[];
  if(a) parts.push([a,1]);
  // Guard against unrelated assets reusing the same symbol. If conversion
  // goes stale, keep the USDT feed independent until the next FX tick.
  if(b&&rate&&close(b.mid, a?a.mid*rate:market.price)) parts.push([b,1/rate]);
  const c=allowed('bitfinex')&&market.bitfinex?.read(now);
  if(c&&rate&&close(c.mid,a?a.mid*rate:market.price)) parts.push([c,1/rate]);
  const h=allowed('hyperliquid')&&market.hyperliquid?.read(now);
  const usdc=fx.usdc&&now-fx.usdc.at<60000&&valid(fx.usdc.price)?fx.usdc.price:null;
  if(h&&usdc&&rate&&close(h.mid*usdc,a?a.mid:market.price/rate)) parts.push([h,usdc]);
  if(!parts.length) return;
  // Compare the same observed interval across venues. Recent history from
  // one exchange must not outweigh another simply because it connected later.
  const flow=parts.filter(([v])=>v.buckets.size&&Number.isFinite(v.start));
  const start=flow.length?Math.max(now-hour,...flow.map(([v])=>v.start)):now;
  const firstBucket=Math.floor(start/bucket)*bucket;
  let bids=0,asks=0,buy=0,sell=0;
  for(const [v,k] of parts) {
    bids+=v.bids*k;
    asks+=v.asks*k;
    for(const [t,amounts] of v.buckets)if(t>=firstBucket) {
      buy+=amounts[0]*k;sell+=amounts[1]*k;
    }
  }
  // Use the latest actual fill, converted to dollars only with a fresh FX tick.
  const tick=parts.filter(([v])=>v.trade && now-v.trade.at<stale && rate)
    .map(([v,k])=>({at:v.trade.at,usd:v.trade.price*k*rate}))
    .sort((a,b)=>b.at-a.at)[0];
  const seconds=Math.min(3600,Math.floor((now-start)/1000));
  const duration=seconds>=3600?'1h':seconds>=60?Math.floor(seconds/60)+'m':Math.max(1,seconds)+'s';
  const previous=market.previous;
  const arrow=(key,n)=>!previous||previous[key]===n?'':previous[key]<n?'▲':'▼';
  const depth=split(bids,asks),pressure=buy+sell>0?split(buy,sell):null;
  const result={tick,venues:parts.length,depth,pressure,duration,bidArrow:arrow('bids',bids),askArrow:arrow('asks',asks),
    buyArrow:pressure&&previous?.pct!=null?arrow('pct',pressure.pct):''};
  market.previous={bids,asks,pct:pressure?.pct};
  return result;
}

export function receive(markets,fx,venue,msg,now) {
  if(venue==='usdt') {
    const [pair,type]=String(msg.stream).split('@');
    const d=msg.data;
    if(pair==='usdcusdt'&&type==='bookTicker'&&valid(d?.b)&&valid(d?.a)&&+d.b<=+d.a) {
      fx.usdc={at:now,price:(+d.b + +d.a)/2};return;
    }
    const v=markets.get(pair.toUpperCase().replace(/USDT$/,''))?.usdt;
    if(!v||!d||!markets.get(pair.toUpperCase().replace(/USDT$/,''))?.allowed.has(venue)) return;
    if(type==='depth5') v.snapshot(d.bids,d.asks,now);
    if(type==='aggTrade'&&typeof d.m==='boolean') v.trade(d.a,!d.m,d.p,d.q,d.T,now);
    return;
  }
  if(msg.type==='ticker'&&msg.product_id==='USDT-USD'&&valid(msg.price)) {
    fx.price=+msg.price;fx.at=now;
    return;
  }
  const v=markets.get(msg.product_id?.replace(/-USD$/,''))?.usd;
  if(!v||!markets.get(msg.product_id?.replace(/-USD$/,''))?.allowed.has(venue)) return;
  if(msg.type==='snapshot') v.snapshot(msg.bids,msg.asks,now);
  if(msg.type==='l2update') v.update(msg.changes,now);
  // A heartbeat confirms transport, not a fresh order-book update.
  // Both feeds describe the resting maker. The taker is on the other side.
  if(msg.type==='match'&&['buy','sell'].includes(msg.side))
    v.trade(msg.trade_id,msg.side==='sell',msg.price,msg.size,Date.parse(msg.time),now);
}

export function connection(venue,markets,fx,Socket=WebSocket) {
  let socket,received=0,attempts=0,retry=0,id=0;
  const subscribed=new Set();
  const dollar=venue==='usd';
  function reset() {
    const old=socket;
    socket=null;
    old?.close();
    subscribed.clear();
    for(const market of markets.values()) market[venue]=new Venue();
    if(dollar) fx.price=null; else fx.usdc=null;
  }
  function fail() {
    reset();
    retry=Date.now()+Math.min(60000,1000*2**attempts++);
  }
  function send(symbols,add) {
    if(!symbols.length) return;
    const type=add?'subscribe':'unsubscribe';
    const product_ids=symbols.map(s=>s+'-USD');
    const params=symbols.flatMap(s=>['aggTrade','depth5'].map(c=>s.toLowerCase()+'usdt@'+c));
    socket.send(JSON.stringify(dollar?{type,product_ids,channels:['level2_batch','matches','heartbeat']}:
      {method:type.toUpperCase(),params,id:++id}));
    for(const s of symbols) add?subscribed.add(s):subscribed.delete(s);
  }
  function desired() {
    return [...markets.keys()].filter(s=>markets.get(s).allowed.has(venue));
  }
  function tick(now) {
    if(!navigator.onLine){if(socket)reset();return;}
    if(socket&&now-received>20000) fail();
    if(!socket&&now>=retry&&(dollar||desired().length||[...markets.values()].some(m=>m.allowed.has('hyperliquid')))) {
      received=now;
      let ws;
      try {
        ws=socket=new Socket(dollar?'wss://ws-feed.exchange.coinbase.com':'wss://data-stream.binance.vision/stream');
      } catch {fail();return;}
      ws.onopen=()=>{
        if(socket!==ws) return;
        try {
          if(dollar) ws.send(JSON.stringify({type:'subscribe',product_ids:['USDT-USD'],channels:['ticker']}));
          else ws.send(JSON.stringify({method:'SUBSCRIBE',params:['usdcusdt@bookTicker'],id:++id}));
          send(desired(),true);
        } catch { fail(); }
      };
      ws.onmessage=e=>{
        if(socket!==ws) return;
        received=Date.now();
        try {
          if(typeof e.data!=='string'||e.data.length>4000000)return;
          const msg=JSON.parse(e.data);
          if(msg.type==='error') return;
          attempts=0;
          receive(markets,fx,venue,msg,received);
        } catch {fail();}
      };
      ws.onerror=()=>{if(socket===ws) fail();};
      ws.onclose=()=>{if(socket===ws) fail();};
    }
    if(socket?.readyState===1) {
      const wanted=desired();
      try {
        send([...subscribed].filter(s=>!wanted.includes(s)),false);
        send(wanted.filter(s=>!subscribed.has(s)),true);
      } catch { fail(); }
    }
  }
  return {tick,reset:()=>{reset();retry=0;attempts=0;}};
}


// Bitfinex trades use signed taker amounts; books use signed resting amounts.
export function receiveBitfinex(v,channel,msg,now) {
  if(!v||!Array.isArray(msg)||msg[1]==='hb')return;
  const data=msg[1];
  if(channel==='book'&&Array.isArray(data)) {
    if(Array.isArray(data[0])) {
      v.snapshot(data.filter(r=>r[1]>0&&r[2]>0).map(r=>[r[0],r[2]]),
        data.filter(r=>r[1]>0&&r[2]<0).map(r=>[r[0],-r[2]]),now);
    } else {
      const [price,count,amount]=data;
      if(valid(price)&&Number.isFinite(count)&&Number.isFinite(amount)&&amount!==0)
        v.update([[amount>0?'buy':'sell',price,count>0?Math.abs(amount):0]],now);
    }
  }
  if(channel==='trades') {
    const trade=(row,history=false)=>{
      if(!Array.isArray(row))return;
      const [id,time,amount,price]=row;
      v.trade(id,amount>0,price,Math.abs(amount),time,now,history);
    };
    if(Array.isArray(data)&&Array.isArray(data[0]))
      for(const row of [...data].sort((a,b)=>a[0]-b[0]))trade(row,true);
    else if(data==='te'||data==='tu')trade(msg[2]);
  }
}

// A bounded set of exact products uses one connection (30 channel maximum).
export function bitfinexConnection(markets,Socket=WebSocket) {
  let socket,active='',received=0,retry=0,attempts=0;
  const channels=new Map();
  const reset=()=>{
    const old=socket;socket=null;old?.close();active='';channels.clear();
    for(const m of markets.values())m.bitfinex=new Venue();
  };
  const fail=()=>{reset();retry=Date.now()+Math.min(60000,1000*2**attempts++);};
  function tick(now) {
    const wanted=[...markets.keys()].filter(s=>markets.get(s).allowed.has('bitfinex'))
      .sort().slice(0,15);
    const key=wanted.join(',');
    if(!navigator.onLine||!key){if(socket)reset();return;}
    if(socket&&key!==active)reset();
    if(socket&&now-received>25000)fail();
    if(socket||now<retry)return;
    let ws;active=key;received=now;
    try{ws=socket=new Socket('wss://api-pub.bitfinex.com/ws/2');}
    catch{fail();return;}
    ws.onopen=()=>{
      if(socket!==ws)return;
      try{
        for(const symbol of wanted) {
          const pair='t'+symbol+(symbol.length===3?'':':')+'USD';
          ws.send(JSON.stringify({event:'subscribe',channel:'book',symbol:pair,prec:'P0',len:'25'}));
          ws.send(JSON.stringify({event:'subscribe',channel:'trades',symbol:pair}));
        }
      }catch{fail();}
    };
    ws.onmessage=e=>{
      if(socket!==ws)return;
      received=Date.now();
      try {
        if(typeof e.data!=='string'||e.data.length>4000000)return;
        const msg=JSON.parse(e.data);
        if(msg.event==='subscribed') {
          const symbol=msg.symbol?.replace(/^t/,'').replace(/:?USD$/,'');
          if(wanted.includes(symbol)&&['book','trades'].includes(msg.channel))
            channels.set(msg.chanId,{symbol,channel:msg.channel});
        } else if(Array.isArray(msg)) {
          const c=channels.get(msg[0]);
          if(c)receiveBitfinex(markets.get(c.symbol)?.bitfinex,c.channel,msg,received);
        } else if(msg.event==='info'&&[20051,20060].includes(msg.code)){fail();return;}
        attempts=0;
      }catch{fail();}
    };
    ws.onerror=()=>{if(socket===ws)fail();};
    ws.onclose=()=>{if(socket===ws)fail();};
  }
  return {tick,reset:()=>{reset();retry=0;attempts=0;}};
}

export function receiveHyperliquid(v,msg,now) {
  if(!v)return;
  if(msg.channel==='l2Book') {
    const d=msg.data;
    if(!Array.isArray(d?.levels)||d.levels.length!==2||Math.abs(now-d.time)>stale)return;
    v.snapshot(...d.levels.map(side=>side.map(r=>[r.px,r.sz])),now);
  }
  if(msg.channel==='trades'&&Array.isArray(msg.data)) {
    v.seen??=new Map();
    if(!v.seenCleaned||now-v.seenCleaned>60000) {
      for(const [key,time] of v.seen)if(now-time>hour)v.seen.delete(key);
      v.seenCleaned=now;
    }
    for(const t of msg.data) {
      const key=t.time+':'+t.tid;
      if(!['B','A'].includes(t.side)||!Number.isFinite(t.time)||
        now-t.time>hour||t.time>now+stale||v.seen.has(key)||!valid(t.px)||!valid(t.sz))continue;
      if(v.seen.size>=50000)v.seen.delete(v.seen.keys().next().value);
      v.seen.set(key,t.time);
      v.trade(v.id+1,t.side==='B',t.px,t.sz,t.time,now,true);
    }
  }
}

export function hyperliquidConnection(markets,Socket=WebSocket) {
  let socket,active='',received=0,retry=0,attempts=0;
  const reset=()=>{
    const old=socket;socket=null;old?.close();active='';
    for(const m of markets.values())m.hyperliquid=new Venue();
  };
  const fail=()=>{reset();retry=Date.now()+Math.min(60000,1000*2**attempts++);};
  function tick(now) {
    const wanted=[...markets.keys()].filter(s=>markets.get(s).allowed.has('hyperliquid')
      &&(/^@\d+$/.test(s)||s==='PURR/USDC')).sort().slice(0,30);
    const key=wanted.join(',');
    if(!navigator.onLine||!key){if(socket)reset();return;}
    if(socket&&key!==active)reset();
    if(socket&&now-received>25000)fail();
    if(socket||now<retry)return;
    let ws;active=key;received=now;
    try{ws=socket=new Socket('wss://api.hyperliquid.xyz/ws');}
    catch{fail();return;}
    ws.onopen=()=>{
      if(socket!==ws)return;
      try{
        for(const coin of wanted)for(const type of ['l2Book','trades'])
          ws.send(JSON.stringify({method:'subscribe',subscription:{type,coin}}));
      }catch{fail();}
    };
    ws.onmessage=e=>{
      if(socket!==ws)return;
      received=Date.now();
      try{
        if(typeof e.data!=='string'||e.data.length>4000000)return;
        const msg=JSON.parse(e.data);
        const coin=msg.channel==='trades'?msg.data?.[0]?.coin:msg.data?.coin;
        if(wanted.includes(coin)) {
          if(msg.channel==='trades')msg.data=msg.data.filter(t=>t.coin===coin);
          receiveHyperliquid(markets.get(coin)?.hyperliquid,msg,received);
        }
        attempts=0;
      }catch{fail();}
    };
    ws.onerror=()=>{if(socket===ws)fail();};
    ws.onclose=()=>{if(socket===ws)fail();};
  }
  return {tick,reset:()=>{reset();retry=0;attempts=0;}};
}

// DOM projection. Market rows and fallback quotes are server-rendered HTML.
const markets=new Map(),fx={};
const sockets=[...['usdt','usd'].map(v=>connection(v,markets,fx)),bitfinexConnection(markets),hyperliquidConnection(markets)];
const selector='[data-spark-market-contracts]';
const supported=new Map(),priorViews=new Map(),loadTimes=new Map();
let directoryExpires=0,loading=null,timer=null,suspended=false,flowSelected=false;
const dollars=new Intl.NumberFormat('en-US',{
  style:'currency',currency:'USD',maximumSignificantDigits:6
});
const currency2=new Intl.NumberFormat('en-US',{style:'currency',currency:'USD',minimumFractionDigits:2,maximumFractionDigits:2});
function marketPrice(n){
  if(!document.documentElement.hasAttribute('data-spark-compact-prices'))return dollars.format(n);
  if(n>=10)return currency2.format(n);
  const rounded=Number(n.toPrecision(4));
  if(rounded>0&&rounded<.0001){
      const [mantissa,exponent]=rounded.toExponential().split('e');
      const zeros=String(-Number(exponent)-1).replace(/\d/g,d=>String.fromCharCode(0x2080+Number(d)));
      return '$0.0'+zeros+mantissa.replace('.','');
    }
    return '$'+String(rounded);
}
const percent=n=>(n>0?'+':'')+n.toFixed(2)+'%';
const set=(root,name,text)=>{
  const node=root.querySelector('[data-spark-market-'+name+']');
  if(node&&node.textContent!==text)node.textContent=text;
};
const hidden=(root,name,value)=>{
  const node=root.querySelector('[data-spark-market-'+name+']');
  if(node)node.hidden=value;
};
function rowContracts(row){
  try{
    const ids=JSON.parse(row.dataset.sparkMarketContracts);
    return Array.isArray(ids)?ids.filter(s=>typeof s==='string'&&s.length<=180).slice(0,20):[];
  }catch{return [];}
}
async function loadDirectories(){
  if(!navigator.onLine||loading||Date.now()<directoryExpires)return loading;
  loading=Promise.allSettled(venueNames.map(listings)).then(results=>{
    let complete=true;
    for(const [i,result] of results.entries()){
      const venue=venueNames[i];
      if(result.status==='fulfilled')supported.set(venue,result.value);
      else {complete=false;}
    }
    directoryExpires=Date.now()+(complete?3600000:60000);
  }).finally(()=>{loading=null;refresh();});
  return loading;
}
function match(row){
  const ids=rowContracts(row),pairs={};
  for(const venue of venueNames){
    // An exact chain contract is stronger than a catalog name candidate.
    const directory=supported.get(venue);
    const hit=ids.filter(id=>!id.startsWith('spot:')).map(id=>directory?.get(id)).find(Boolean)
      ||ids.filter(id=>id.startsWith('spot:')).map(id=>directory?.get(id)).find(Boolean);
    if(hit)pairs[venue]=hit.symbol;
  }
  return pairs;
}
function setBar(root,name,n){
  const rect=root.querySelector('[data-spark-market-'+name+'-bar]');
  if(rect){
    rect.setAttribute('width',String(Math.max(0,Math.min(100,n))));
    rect.closest('svg')?.removeAttribute('hidden');
  }
}
function paintBook(row,result,waiting=false){
  const book=row.querySelector('[data-spark-market-book]');
  if(!book)return;
  const pressure=result?.pressure,depth=result?.depth;
  const pressureLoading=waiting&&!pressure&&!!book.querySelector('[data-spark-market-pressure-loading]');
  const depthLoading=waiting&&!depth&&!!book.querySelector('[data-spark-market-depth-loading]');
  row.toggleAttribute('data-spark-market-loading',pressureLoading||depthLoading);
  hidden(book,'pressure-loading',!pressureLoading);
  hidden(book,'depth-loading',!depthLoading);
  hidden(book,'pressure-caption',pressureLoading);
  hidden(book,'depth-caption',depthLoading);
  set(book,'pressure-caption',pressure?'Live flow · '+result.duration:!navigator.onLine?'Offline':'Waiting for trades');
  set(book,'depth-caption',depth?'Top 5 · USDT':!navigator.onLine?'Offline':'Order book unavailable');
  hidden(book,'pressure-values',!pressure);
  hidden(book,'depth-values',!depth);
  if(pressure){
    set(book,'buy',pressure.pct+'% '+result.buyArrow);
    set(book,'sell',pressure.other+'% '+(result.buyArrow==='▲'?'▼':result.buyArrow==='▼'?'▲':''));
    setBar(book,'buy',pressure.pct);
  }else book.querySelector('[data-spark-market-buy-bar]')?.closest('svg')?.setAttribute('hidden','');
  if(depth){
    set(book,'bid',depth.left+' '+result.bidArrow);
    set(book,'ask',depth.right+' '+result.askArrow);
    setBar(book,'bid',depth.pct);
  }else book.querySelector('[data-spark-market-bid-bar]')?.closest('svg')?.setAttribute('hidden','');
}
function paintLevels(row,tick,now){
  const box=row.querySelector('[data-spark-market-levels]');
  if(!box)return;
  const baseline=Number(row.dataset.sparkMarketEntry);
  const quote=Number(row.dataset.sparkMarketQuote);
  const stamp=Date.parse(row.dataset.sparkMarketAsOf);
  const live=tick&&tick.at>=stamp&&now-tick.at>=0&&now-tick.at<15000&&quote>0&&close(tick.usd,quote);
  const wasLive=box.dataset.sparkMarketLive==='true';
  const age=Number.isFinite(stamp)?Math.max(0,Math.floor((now-stamp)/60000)):Infinity;
  box.toggleAttribute('data-spark-market-stale',!live&&age>=2);
  set(box,'quote-status',live?'● Live':age===Infinity?'Quote unavailable':!navigator.onLine?'Offline · '+age+'m ago':age>=2?'Quote '+age+'m ago':'Quote '+(age===0?'just now':age+'m ago'));
  if(!live&&!wasLive)return;
  const price=live?tick.usd:quote;
  if(baseline>0&&price>0){
    const gain=100*(price/baseline-1);
    set(box,'price',marketPrice(price));
    set(box,'gain',percent(gain));
    set(box,'remaining',percent(Math.max(0,100*(baseline*1.2/price-1))));
    const node=box.querySelector('[data-spark-market-gain]');
    if(node)node.className=gain>0?'up':gain<0?'down':'muted';
    box.toggleAttribute('data-spark-market-live',!!live);
    if(live)box.dataset.sparkMarketLive='true';
  }
}
function syncBoard(){
  const board=document.querySelector('[data-spark-market-board]');
  if(board){
    const count=board.querySelectorAll('.candidate:not(.no-book)').length;
    set(board,'covered',String(count));
    const controls=board.querySelector('.candidate-switch');
    if(controls)controls.hidden=!count;
    const flow=!!count&&flowSelected;
    board.classList.toggle('show-flow',flow);
    board.querySelector('[data-spark-market-prices]')?.setAttribute('aria-pressed',String(!flow));
    board.querySelector('[data-spark-market-flow]')?.setAttribute('aria-pressed',String(flow));
    const note=board.querySelector('.candidate-flow-note');
    if(note)note.hidden=!flow;
  }
  const early=document.querySelector('[data-spark-market-early-books]');
  if(early)early.hidden=!early.querySelector('.early-book:not(.no-book)');
}
function refresh(){
  if(suspended)return;
  const rows=[...document.querySelectorAll(selector)].slice(0,60);
  if(!rows.length){
    if(timer){clearInterval(timer);timer=null;}
    for(const socket of sockets)socket.reset();
    markets.clear();
    priorViews.clear();
    loadTimes.clear();
    return;
  }
  if(!timer)timer=setInterval(refresh,1000);
  if(Date.now()>=directoryExpires&&!loading)void loadDirectories();
  const wanted=new Map(),views=[],seenLoads=new Set();
  const started=Date.now();
  for(const row of rows){
    const price=Number(row.dataset.sparkMarketReference),pairs=match(row);
    const ids=rowContracts(row),identity=JSON.stringify(ids);
    const venues=Object.keys(pairs);
    const matched=price>0&&venues.length>0;
    // Keep a bounded initial loading state per market, not per DOM node.
    // An SSE re-render or repeated navigation must not restart the timeout.
    seenLoads.add(identity);
    if(!loadTimes.has(identity))loadTimes.set(identity,started);
    const waiting=navigator.onLine&&ids.length>0&&price>0&&started-loadTimes.get(identity)<8000&&
      (matched||!!loading||directoryExpires===0);
    row.classList.toggle('no-book',!matched);
    if(!matched){paintBook(row,null,waiting);paintLevels(row,null,started);continue;}
    for(const venue of venues){
      const symbol=pairs[venue];
      if(!wanted.has(symbol))wanted.set(symbol,new Set());
      wanted.get(symbol).add(venue);
    }
    views.push({row,price,pairs,venues,waiting});
  }
  for(const key of loadTimes.keys())if(!seenLoads.has(key))loadTimes.delete(key);
  for(const key of markets.keys())if(!wanted.has(key))markets.delete(key);
  for(const [symbol,allowed] of wanted) {
    if(!markets.has(symbol))markets.set(symbol,{usd:new Venue(),usdt:new Venue(),bitfinex:new Venue(),hyperliquid:new Venue(),allowed});
    else markets.get(symbol).allowed=allowed;
  }
  const now=Date.now();
  if(markets.size&&navigator.onLine)for(const socket of sockets)socket.tick(now);
  else for(const socket of sockets)socket.reset();
  const used=new Set(),results=new Map();
  for(const {row,price,pairs,venues,waiting} of views){
    const key=JSON.stringify([rowContracts(row),pairs]);
    used.add(key);
    if(!results.has(key)){
      const market=priorViews.get(key)||{};
      Object.assign(market,{price,venues,usd:markets.get(pairs.usd)?.usd??new Venue(),
        usdt:markets.get(pairs.usdt)?.usdt??new Venue(),
        bitfinex:markets.get(pairs.bitfinex)?.bitfinex,
        hyperliquid:markets.get(pairs.hyperliquid)?.hyperliquid});
      const result=navigator.onLine?aggregate(market,fx,now):null;
      if(!result)market.previous=null;
      priorViews.set(key,market);
      results.set(key,result);
    }
    const result=results.get(key);
    paintBook(row,result,waiting);
    paintLevels(row,result?.tick,now);
  }
  for(const key of priorViews.keys())if(!used.has(key))priorViews.delete(key);
  syncBoard();
}
document.addEventListener('click',event=>{
  const button=event.target.closest?.('[data-spark-market-prices],[data-spark-market-flow]');
  if(!button)return;
  flowSelected=button.hasAttribute('data-spark-market-flow');
  syncBoard();
});
window.addEventListener('spark:navigation',()=>{flowSelected=false;refresh();});
window.addEventListener('spark:live',refresh);
window.addEventListener('offline',()=>{
  for(const socket of sockets)socket.reset();
  priorViews.clear();
  refresh();
});
window.addEventListener('online',()=>{
  for(const socket of sockets)socket.reset();
  if(supported.size<venueNames.length)directoryExpires=0;
  refresh();
});
document.addEventListener('visibilitychange',()=>{if(!document.hidden)refresh();});
window.addEventListener('pagehide',()=>{
  suspended=true;
  if(timer){clearInterval(timer);timer=null;}
  for(const socket of sockets)socket.reset();
});
window.addEventListener('pageshow',()=>{suspended=false;refresh();});
refresh();
