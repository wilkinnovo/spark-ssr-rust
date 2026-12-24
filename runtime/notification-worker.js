// Generic notification delivery worker. It never intercepts page requests.
self.addEventListener('push',event=>{
  let data;try{data=event.data.json()}catch{return}
  if(typeof data.title!=='string'||typeof data.body!=='string')return;
  event.waitUntil(self.registration.showNotification(data.title,{
    body:data.body,tag:data.tag,icon:data.icon,data:{href:data.href||'/'}
  }).then(()=>{
    if(data.receipt)return fetch('/__spark/notifications/push',{
      method:'POST',headers:{'Content-Type':'application/json','X-Spark-Push':'1'},
      body:JSON.stringify({action:'displayed',receipt:data.receipt})
    }).catch(()=>{});
  }));
});
self.addEventListener('notificationclick',event=>{
  event.notification.close();
  let url;try{url=new URL(event.notification.data?.href||'/',self.location.origin)}catch{return}
  if(url.origin!==self.location.origin || !['http:','https:'].includes(url.protocol))return;
  event.waitUntil(self.clients.matchAll({type:'window',includeUncontrolled:true}).then(async clients=>{
    const client=clients.find(c=>c.url===url.href);
    if(client)return client.focus();
    return self.clients.openWindow(url.href);
  }));
});
