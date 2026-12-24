// Framework-owned inbox for server-rendered alert rows; browser-only state
// stays in this origin, not in public SSR responses.
const root=document.querySelector('[data-spark-notices]');
if(root){
  const scope=root.dataset.sparkNotices||'default';
  const name=root.dataset.sparkNoticeName||document.title||'this site';
  const key=name=>'spark-notices:'+scope+':'+name;
  const load=(storage,name,fallback)=>{try{return JSON.parse(storage.getItem(key(name)))??fallback}catch{return fallback}};
  const save=(storage,name,value)=>{try{storage.setItem(key(name),JSON.stringify(value))}catch{}};
  const valid=items=>Array.isArray(items)?items.filter(x=>typeof x==='string').slice(-1000):[];
  const prefs=load(localStorage,'prefs',{}),session=load(sessionStorage,'inbox',{});
  let mode=['following','mute'].includes(prefs.mode)?prefs.mode:'all';
  let following=new Set(valid(prefs.following)),dismissed=new Set(valid(load(localStorage,'cleared',[])));
  let seen=new Set(valid(session.seen)),unread=valid(session.unread).filter(id=>!dismissed.has(id));
  let first=!Array.isArray(session.seen),open=false,queue=[],toast=null,timer,signature='';
  const flag=value=>value==='1'||value==='true';
  const rows=()=>[...root.querySelectorAll('[data-spark-alert-id]')];
  const state=()=>save(sessionStorage,'inbox',{seen:[...seen],unread});
  const matches=row=>mode==='all'||mode==='following'&&following.has(row.token);
  const get=selector=>root.querySelector(selector);
  const show=(node,yes)=>{if(node)node.hidden=!yes};
  function setText(node,text){if(node&&node.textContent!==text)node.textContent=text;}
  function render(){
    const visible=rows().filter(el=>{
      const d=el.dataset,visible=!dismissed.has(d.sparkAlertId)&&(mode!=='following'||following.has(d.token));
      show(el,visible);return visible;
    });
    show(get('[data-spark-notice-empty]'),!visible.length);
    show(get('[data-spark-notice-clear]'),!!visible.length);
    for(const el of root.querySelectorAll('[data-spark-notice-mode]'))
      el.setAttribute('aria-pressed',String(el.dataset.sparkNoticeMode===mode));
    for(const el of root.querySelectorAll('[data-spark-notice-description]'))
      show(el,el.dataset.sparkNoticeDescription===mode);
    setText(get('[data-spark-notice-following]'),String(following.size));
    const bell=get('[data-spark-notice-toggle]');
    bell?.setAttribute('aria-expanded',String(open));
    bell?.setAttribute('aria-label','Prediction alerts ('+unread.length+' unread)');
    const count=get('[data-spark-notice-unread]');
    setText(count,'('+unread.length+')');show(count,unread.length>0);
    get('[data-spark-notice-muted]')?.setAttribute('opacity',mode==='mute'?'1':'0');
    show(get('[data-spark-notice-panel]'),open);
    show(get('[data-spark-notice-close].notice-away'),open);
    for(const el of document.querySelectorAll('[data-spark-notice-subscribe]')){
      const selected=following.has(el.dataset.sparkNoticeSubscribe);
      el.setAttribute('aria-pressed',String(selected));setText(el,selected?'Unsubscribe':'Subscribe');
    }
    paintPush();
  }
  function paintToast(){
    const box=get('[data-spark-notice-toast]');if(!box)return;
    show(box,!!toast);if(!toast)return;
    const issue=flag(toast.issue),top=flag(toast.top);
    box.classList.toggle('new-call',issue);box.classList.toggle('notice-leader',top);
    const href=new URL(toast.href,location.href);
    if(href.origin!==location.origin){advance();return;}
    box.querySelector('[data-spark-notice-read]').href=href.href;
    for(const el of box.querySelectorAll('[data-spark-notice-field]'))setText(el,toast[el.dataset.sparkNoticeField]||'');
    for(const el of box.querySelectorAll('[data-spark-notice-case]')){
      show(el,({issue,hit:!issue,top})[el.dataset.sparkNoticeCase]===true);
    }
    for(const el of box.querySelectorAll('[data-spark-notice-badge]')){
      el.dataset.kind=toast.kind;setText(el,toast.kind);
    }
  }
  function advance(){
    clearTimeout(timer);toast=queue.shift()||null;paintToast();
    if(toast)timer=setTimeout(advance,9000);
  }
  function clear(){
    clearTimeout(timer);queue=[];toast=null;unread=[];state();paintToast();render();
  }
  function receive(){
    const items=rows().filter(el=>!dismissed.has(el.dataset.sparkAlertId)).map(el=>({...el.dataset,href:el.getAttribute('href')}));
    const current=new Map(items.map(row=>[row.sparkAlertId,row]));
    const next=items.map(r=>r.sparkAlertId+(flag(r.top)?'#1':'')).join(',');
    if(next!==signature||first){
      signature=next;
      const fresh=items.filter(r=>!first&&!seen.has(r.sparkAlertId)&&matches(r));
      seen=new Set([...Array.from(seen).filter(id=>!current.has(id)).slice(-100),...current.keys()]);
      first=false;
      queue=queue.map(r=>current.get(r.sparkAlertId)).filter(Boolean);
      if(toast){
        const active=current.get(toast.sparkAlertId);
        if(!active)advance();else{toast=active;paintToast();}
      }
      unread=open?[]:[...new Set([...fresh.map(r=>r.sparkAlertId),...unread.filter(id=>current.has(id))])];
      state();
      if(!open&&fresh.length){queue.push(...fresh);queue.sort((a,b)=>Number(flag(b.top))-Number(flag(a.top)));if(!toast)advance();}
    }
    render();
  }
  function configure(){
    save(localStorage,'prefs',{mode,following:[...following]});
    signature='';clear();void syncPush();
  }
  function toggle(force=!open){open=force;if(open){clear();void restorePush();}else render();}
  // Push is opt-in, and the server capability is checked before any browser
  // subscription is created. Permission is requested only by a user click.
  const serverConfigured=!!document.querySelector('meta[name="spark-browser-push"]');
  const available=isSecureContext&&'serviceWorker' in navigator&&'PushManager' in globalThis&&'Notification' in globalThis;
  const states={queued:'Test scheduled. Close the '+name+' tab now. Keep the server running for at least 30 seconds.',sending:'Sending the test notification…',accepted:'The push service accepted the test. Waiting for browser confirmation.',displayed:'Your browser confirmed it displayed the test notification.',expired:'This browser subscription expired. Disable browser alerts and reconnect.',failed:'The test could not be sent. Check the server connection and retry in a minute.',none:''};
  let subscription,pushEnabled=false,pushBusy=false,testBusy=false,pushMessage=available?'':isSecureContext?'Push unavailable. On iPhone or iPad, add the site to your Home Screen and open it there.':'Browser alerts require HTTPS or localhost.',testMessage='',pending=Promise.resolve();
  const tokens=()=>mode==='all'?['*']:mode==='following'?[...following]:[];
  const fingerprint=()=>JSON.stringify([subscription?.toJSON?.().keys?.p256dh,tokens()]);
  async function post(data){
    const res=await fetch('/__spark/notifications/push',{method:'POST',headers:{'Content-Type':'application/json','X-Spark-Push':'1'},body:JSON.stringify(data),signal:AbortSignal.timeout(12000)});
    if(!res.ok)throw Error('Push update failed');return res.json();
  }
  function paintPush(){
    if(available&&!serverConfigured)pushMessage='Browser push is not configured.';
    const granted=available&&Notification.permission==='granted',blocked=available&&Notification.permission==='denied';
    const b=get('[data-spark-notice-push]'),t=get('[data-spark-notice-test]');
    show(b,available&&!blocked&&serverConfigured);show(t,available&&granted&&!blocked);
    if(b){b.disabled=pushBusy||testBusy;setText(b,pushBusy?'Updating…':pushEnabled?'Disable browser alerts':granted?'Connect browser alerts':'Enable browser alerts');}
    if(t){t.disabled=pushBusy||testBusy;setText(t,testBusy?'Checking…':pushEnabled?'Test browser push in 20s':'Test local notification');}
    const hint=get('[data-spark-notice-push-hint]');
    show(hint,available&&!blocked);
    setText(hint,mode==='mute'?'Browser alerts paused.':mode==='following'&&!following.size?'Subscribe on a token page to get alerts.':'Browser alerts use the same filter, even when '+name+' is closed.');
    const pm=get('[data-spark-notice-push-message]'),tm=get('[data-spark-notice-test-message]');
    setText(pm,blocked?'Notifications are blocked. Allow them in your browser’s site settings.':pushMessage);show(pm,blocked||!!pushMessage);
    setText(tm,testMessage);show(tm,!!testMessage);
  }
  async function syncPush(){
    if(!pushEnabled||!subscription)return;
    const sub=subscription,filter=tokens(),cancelTest=mode==='mute';
    save(sessionStorage,'synced',null);
    pending=pending.then(async()=>{
      await post({subscription:sub,tokens:filter,cancelTest});
      if(cancelTest)testMessage='';
      save(sessionStorage,'synced',JSON.stringify([sub.toJSON().keys.p256dh,filter]));
      pushMessage='';paintPush();
    }).catch(()=>{pushMessage='Could not sync alert settings. Reopen the bell to retry.';paintPush();});
    return pending;
  }
  async function restorePush(){
    if(!available||!serverConfigured||pushBusy)return;
    if(Notification.permission!=='granted'){pushEnabled=false;paintPush();return;}
    pushBusy=true;paintPush();
    try{
      const reg=await navigator.serviceWorker.getRegistration('/');
      subscription=await reg?.pushManager.getSubscription();
      pushEnabled=!!subscription&&load(localStorage,'push','off')==='on';
      if(pushEnabled){
        if(load(sessionStorage,'synced',null)!==fingerprint())await syncPush();
        if(Date.now()-Number(load(localStorage,'tested',0))<900000)await testPush(false);
      }else pushMessage='Permission granted. Finish setup to receive alerts with the site closed.';
    }catch{pushMessage='Unable to check browser alerts. Reopen the bell to retry.';}
    finally{pushBusy=false;paintPush();}
  }
  async function togglePush(){
    if(!available||!serverConfigured||pushBusy)return;
    pushBusy=true;pushMessage='';paintPush();
    try{
      if(pushEnabled){
        await pending;await post({subscription,tokens:[],cancelTest:true});
        save(localStorage,'push','off');save(sessionStorage,'synced',null);
        pushEnabled=false;await subscription.unsubscribe();subscription=null;testMessage='';
        pushMessage='Browser alerts are off.';return;
      }
      const permission=Notification.permission==='default'?await Notification.requestPermission():Notification.permission;
      if(permission!=='granted'){pushMessage='Notification permission was dismissed.';return;}
      const {publicKey}=await post({action:'key'});
      await navigator.serviceWorker.register('/__spark/notification-worker.js',{scope:'/'});
      const registration=await navigator.serviceWorker.ready;
      subscription=await registration.pushManager.getSubscription();
      if(!subscription){
        const key=Uint8Array.from(atob(publicKey.replace(/-/g,'+').replace(/_/g,'/')),c=>c.charCodeAt(0));
        subscription=await registration.pushManager.subscribe({userVisibleOnly:true,applicationServerKey:key});
      }
      await post({subscription,tokens:tokens()});
      pushEnabled=true;save(localStorage,'push','on');save(sessionStorage,'synced',fingerprint());testMessage='';
    }catch(error){pushMessage='Could not finish alert setup. Check the browser and server connection, then retry.';}
    finally{pushBusy=false;paintPush();}
  }
  async function testPush(schedule=true){
    if(testBusy||!available)return;
    testBusy=true;paintPush();
    try{
      if(pushEnabled&&subscription){
        const result=await post({action:schedule?'test':'status',subscription});
        testMessage=states[result.state]||'';if(schedule)save(localStorage,'tested',Date.now());
      }else if(Notification.permission==='granted'){
        await navigator.serviceWorker.register('/__spark/notification-worker.js',{scope:'/'});
        const reg=await navigator.serviceWorker.ready;
        await reg.showNotification(name+' · Local test',{body:'Notification display works. This is not a server push.',tag:scope+'-local-test',icon:root.dataset.sparkNoticeIcon,data:{href:'/'}});
        testMessage='Local test requested. Closed-tab delivery requires a push connection.';
      }
    }catch{testMessage='Could not complete the notification test. Please retry.';}
    finally{testBusy=false;paintPush();}
  }
  document.addEventListener('click',event=>{
    const el=event.target.closest?.('[data-spark-notice-toggle],[data-spark-notice-close],[data-spark-notice-mode],[data-spark-notice-subscribe],[data-spark-notice-clear],[data-spark-notice-read],[data-spark-notice-dismiss],[data-spark-notice-push],[data-spark-notice-test]');
    if(!el)return;
    const d=el.dataset;
    if('sparkNoticeSubscribe' in d){
      if(!d.sparkNoticeSubscribe)return;
      if(following.has(d.sparkNoticeSubscribe))following.delete(d.sparkNoticeSubscribe);else if(following.size<500)following.add(d.sparkNoticeSubscribe);
      configure();return;
    }
    if(!root.contains(el))return;
    if('sparkNoticeToggle' in d)toggle();
    else if('sparkNoticeClose' in d)toggle(false);
    else if('sparkNoticeMode' in d){mode=d.sparkNoticeMode;configure();}
    else if('sparkNoticeClear' in d){
      dismissed=new Set(rows().map(el=>el.dataset.sparkAlertId));save(localStorage,'cleared',[...dismissed]);clear();
      if(available&&Notification.permission==='granted')void navigator.serviceWorker.getRegistration('/').then(reg=>reg?.getNotifications()).then(items=>items?.forEach(n=>{if(dismissed.has(n.tag.replace('spark-notice-','')))n.close()})).catch(()=>{});
    }else if('sparkNoticeRead' in d){unread=unread.filter(id=>id!==toast?.sparkAlertId);state();advance();render();}
    else if('sparkNoticeDismiss' in d)advance();
    else if('sparkNoticePush' in d)void togglePush();
    else if('sparkNoticeTest' in d)void testPush();
  });
  document.addEventListener('keydown',event=>{if(event.key==='Escape'&&open)toggle(false);});
  window.addEventListener('spark:live',receive);
  window.addEventListener('spark:navigation',()=>{if(open)toggle(false);receive();});
  window.addEventListener('pagehide',()=>clearTimeout(timer));
  receive();void restorePush();
}
