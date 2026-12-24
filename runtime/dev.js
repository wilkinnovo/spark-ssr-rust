// Local development only: the child process changes generation after source edits.
let generation;
const events=new EventSource('/__spark/dev-live');
events.addEventListener('ready',event=>{
  if(generation!==undefined&&generation!==event.data){location.reload();return}
  generation=event.data
});
addEventListener('pagehide',()=>events.close(),{once:true});
