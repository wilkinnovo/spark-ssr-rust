// Optional Spark runtime. Application authors only declare live regions in HTML.
let regions = [], badge, interested, regionsById, stableUrl, revision;
let listener;
let lastPulse = 0;
const pulseTimeout = 35000;
let wholePage = false;
let waiting = false;
let running = false;
let timer = 0;
let previous = -Infinity;
let controller = null;
let generation = 0;
let navigating = false;
let dirtyDuringNavigation = false;
const interval = 250;

function activate() {
  generation++;
  const needsRefresh = dirtyDuringNavigation;
  navigating = false;
  dirtyDuringNavigation = false;
  if (timer) window.clearTimeout(timer);
  timer = 0;
  waiting = false;
  running = false;
  controller?.abort();
  controller = null;
  regions = [...document.querySelectorAll('[data-spark-live][id]')];
  wholePage = !regions.length && !!document.querySelector('meta[name="spark-live-page"]');
  if (wholePage) regions = [document.querySelector('[data-spark-outlet]') || document.body];
  badge = document.querySelector('[data-spark-connection]');
  interested = new Set(regions.flatMap(region => (region.dataset.sparkOn || '').split(/\s+/).filter(Boolean)));
  regionsById = new Map(regions.map(region => [region.id,region]));
  stableUrl = new URL(location.href);
  stableUrl.hash = '';
  revision = document.querySelector('meta[name="spark-live-revision"]')?.content || '';
  // Same-layout navigation keeps the existing SSE connection alive. The
  // navigation response already contains the latest rendered snapshot.
  if (regions.length) {
    connect();
    // Navigation can replace the badge even when the SSE socket remains open.
    // The new HTML snapshot is current; reflect the existing connection.
    if (navigator.onLine && listener?.readyState === EventSource.OPEN && Date.now()-lastPulse<pulseTimeout) setConnection('Live');
    if (needsRefresh) queue();
  }
}
function suspendNavigation() {
  if (navigating) return;
  navigating = true;
  dirtyDuringNavigation = waiting || running;
  generation++;
  if (timer) clearTimeout(timer);
  timer = 0;
  waiting = false;
  running = false;
  controller?.abort();
  controller = null;
}
function cancelNavigation() {
  if (!navigating) return;
  navigating = false;
  const dirty = dirtyDuringNavigation;
  dirtyDuringNavigation = false;
  if (dirty) queue();
}

function setConnection(text) {
  const state=text==='Live'?'live':text==='Offline'?'offline':text==='Reconnecting'?'reconnecting':'waiting';
  document.documentElement.dataset.sparkConnectionState=state;
  if (badge) {
    badge.dataset.sparkConnectionState=state;
    if (badge.textContent !== text) badge.textContent = text;
  }
}

// A keyed direct child keeps its element and interaction state. Only
// explicitly marked cells may change. The order can follow backend rankings.
function keyed(region) {
  const entries = [...region.children].map(node => [node.dataset.sparkKey, node]);
  if (entries.some(([key]) => !key) || new Set(entries.map(([key]) => key)).size !== entries.length) {
    throw new Error('Every direct child of a live region needs a unique data-spark-key');
  }
  return new Map(entries);
}
function updateCells(row, replacement) {
  const prior = [...row.querySelectorAll('[data-spark-cell]')];
  const after = [...replacement.querySelectorAll('[data-spark-cell]')];
  if (prior.length !== after.length) return;
  for (let i = 0; i < prior.length; i++) {
    if (prior[i].textContent !== after[i].textContent) prior[i].textContent = after[i].textContent;
  }
}
// Generic declared live pages/regions use the authoritative snapshot. Reuse
// compatible DOM nodes and preserve unsent form edits rather than replacing
// the entire document. Keyed scanner regions keep their specialized delta path.
function nodeKey(node) {
  if (node.nodeType !== Node.ELEMENT_NODE) return '';
  return node.id ? 'id:'+node.id : node.dataset.sparkKey ? 'key:'+node.dataset.sparkKey : '';
}
function compatible(a,b) {
  return a?.nodeType === b.nodeType && (a.nodeType !== Node.ELEMENT_NODE ||
    (a.tagName === b.tagName && nodeKey(a) === nodeKey(b) &&
    (a.tagName !== 'INPUT' || a.type === b.type && a.name === b.name)));
}
export function morph(element, incoming, preserveEdits = true) {
  if (element.isEqualNode(incoming)) return;
  if (element.nodeType !== Node.ELEMENT_NODE) {
    if (element.nodeValue !== incoming.nodeValue) element.nodeValue = incoming.nodeValue;
    return;
  }
  if (element.tagName === 'SCRIPT') return;
  const edited = preserveEdits && (element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement) &&
    element.type !== 'file' && element.value !== element.defaultValue;
  const checked = preserveEdits && element instanceof HTMLInputElement &&
    ['checkbox','radio'].includes(element.type) && element.checked !== element.defaultChecked;
  const selected = preserveEdits && element instanceof HTMLSelectElement ?
    [...element.options].filter(o => o.selected !== o.defaultSelected).length > 0 : false;
  const values = selected ? [...element.selectedOptions].map(o=>o.value) : [];
  const oldValue = edited ? element.value : undefined;
  const oldChecked = checked ? element.checked : undefined;
  for (const attr of [...element.attributes]) if (!incoming.hasAttribute(attr.name)) element.removeAttribute(attr.name);
  for (const attr of incoming.attributes) if (!attr.name.toLowerCase().startsWith('on') && element.getAttribute(attr.name) !== attr.value) element.setAttribute(attr.name,attr.value);
  const old = [...element.childNodes];
  const keyed = new Map(old.filter(n=>nodeKey(n)).map(n=>[nodeKey(n),n]));
  const used = new Set();
  let cursor = element.firstChild;
  for (const node of incoming.childNodes) {
    if (node.nodeType === Node.ELEMENT_NODE && node.tagName === 'SCRIPT') continue;
    const key=nodeKey(node);
    let current = key ? keyed.get(key) : (cursor && !nodeKey(cursor) && compatible(cursor,node) ? cursor : null);
    if (!compatible(current,node) || used.has(current)) current=null;
    if (current) { morph(current,node,preserveEdits); }
    else current=document.importNode(node,true);
    used.add(current);
    if (current!==cursor) {
      if (current.parentNode===element && typeof element.moveBefore==='function') element.moveBefore(current,cursor);
      else element.insertBefore(current,cursor);
    }
    cursor=current.nextSibling;
  }
  for(const node of old) if(!used.has(node) && !(node.nodeType===Node.ELEMENT_NODE && node.tagName==='SCRIPT')) node.remove();
  if(edited) element.value=oldValue;
  if(checked) element.checked=oldChecked;
  if(selected) for(const option of element.options) option.selected=values.includes(option.value);
  if(!preserveEdits) {
    if(element instanceof HTMLInputElement) {
      if(element.type==='file') element.value='';
      else element.value=incoming.value;
      element.checked=incoming.checked;
    } else if(element instanceof HTMLTextAreaElement) element.value=incoming.value;
    else if(element instanceof HTMLSelectElement)
      for(let i=0;i<element.options.length;i++)element.options[i].selected=incoming.options[i]?.selected??false;
  }
}
function plans(documentSnapshot) {
  return regions.map(region => {
    const replacement = wholePage
      ? (documentSnapshot.querySelector('[data-spark-outlet]') || documentSnapshot.body)
      : documentSnapshot.getElementById(region.id);
    if (!replacement || replacement.tagName !== region.tagName || (!wholePage && !replacement.hasAttribute('data-spark-live'))) {
      throw new Error('Live snapshot is missing a declared region');
    }
    return {region, replacement};
  });
}
function apply({region, replacement}) {
  const focused = region.contains(document.activeElement) ? document.activeElement : null;
  morph(region,replacement);
  if (focused?.isConnected && document.activeElement !== focused) focused.focus({preventScroll:true});
}

function deltaPlans(delta) {
  if (!delta || delta.from !== revision || typeof delta.revision !== 'string' || !Array.isArray(delta.regions)) {
    throw new Error('Live delta is for a different revision');
  }
  const unique = new Set();
  return delta.regions.map(change => {
    const region = regionsById.get(change.id);
    if (!region || unique.has(change.id)) throw new Error('Invalid live region');
    unique.add(change.id);
    const current = keyed(region), target = new Map(current), edits = [];
    for (const key of change.remove) {
      if (!target.delete(key)) throw new Error('Live delta removes an unknown row');
    }
    for (const row of change.replace) {
      if (typeof row.html === 'string') {
        const range = document.createRange();
        range.selectNodeContents(region);
        const fragment = range.createContextualFragment(row.html);
        const node = fragment.firstElementChild;
        if (!node || fragment.children.length !== 1 || node.dataset.sparkKey !== row.key || node.querySelector('script')) {
          throw new Error('Invalid live row markup');
        }
        target.set(row.key,node);
      } else {
        const node = target.get(row.key);
        if (!node) throw new Error('Live cell delta refers to an unknown row');
        const cells = [...node.querySelectorAll('[data-spark-cell]')];
        for (const [index, value] of row.cells) {
          if (!Number.isInteger(index) || !cells[index] || typeof value !== 'string') throw new Error('Invalid live cell delta');
          edits.push(() => { cells[index].textContent = value; });
        }
      }
    }
    const order = change.order ?? [...target.keys()];
    if (order.length !== target.size || new Set(order).size !== target.size || order.some(key => !target.has(key))) {
      throw new Error('Live delta has an invalid row order');
    }
    return () => {
      const focused = region.contains(document.activeElement) ? document.activeElement : null;
      // A cell-only patch never recreates or moves the affected row.
      for (const edit of edits) edit();
      for (const [key, node] of current) if (target.get(key) !== node) node.remove();
      if (change.order !== null || change.replace.some(row => typeof row.html === 'string')) {
        let cursor = region.firstElementChild;
        for (const key of order) {
          const row = target.get(key);
          if (row !== cursor) {
            if (row.parentElement === region && typeof region.moveBefore === 'function') region.moveBefore(row, cursor);
            else region.insertBefore(row, cursor);
          }
          cursor = row.nextElementSibling;
        }
      }
      if (focused?.isConnected && document.activeElement !== focused) focused.focus({preventScroll:true});
    };
  });
}
// Opt in to a visual transition only when a rendered identity changes.
// Normal snapshot updates are still synchronous and never animate.
function changedTransition(snapshot) {
  if (!document.startViewTransition || document.hidden ||
      matchMedia('(prefers-reduced-motion: reduce)').matches) return false;
  return [...document.querySelectorAll('[id][data-spark-transition-key]')].some(node => {
    const replacement = snapshot.getElementById(node.id);
    if (!replacement || replacement.dataset.sparkTransitionKey === undefined ||
        replacement.dataset.sparkTransitionKey === node.dataset.sparkTransitionKey ||
        !regions.some(region => region.contains(node))) return false;
    const rect = node.getBoundingClientRect();
    return rect.bottom > 0 && rect.top < innerHeight && rect.right > 0 && rect.left < innerWidth;
  });
}
function queue() {
  if (navigating) {
    dirtyDuringNavigation = true;
    return;
  }
  if (!regions.length || !navigator.onLine) return;
  waiting = true;
  if (running || timer) return;
  timer = window.setTimeout(refresh, Math.max(0, previous + interval - performance.now()));
}
async function refresh() {
  timer = 0;
  if (!waiting || running) return;
  waiting = false;
  running = true;
  previous = performance.now();
  const request = new AbortController();
  const view = generation;
  controller = request;
  const timeout = window.setTimeout(() => request.abort(), 8000);
  try {
    const response = await fetch(stableUrl, {cache:'no-store', redirect:'error', signal:request.signal, headers:{'X-Spark-Live':revision || 'snapshot'}});
    if (view !== generation) return;
    const type = response.headers.get('content-type') || '';
    if (!response.ok) throw new Error('Missing live snapshot');
    let updates, nextRevision, animate = false;
    if (type.includes('application/vnd.spark.delta+json')) {
      const delta = await response.json();
      if (view !== generation) return;
      try { updates = deltaPlans(delta); }
      catch (error) {
        revision = '';
        waiting = true; // request a full snapshot when the DOM or baseline disagrees
        throw error;
      }
      nextRevision = delta.revision;
    } else if (type.includes('text/html')) {
      const snapshot = new DOMParser().parseFromString(await response.text(), 'text/html');
      if (view !== generation) return;
      updates = plans(snapshot).map(plan => () => apply(plan));
      animate = changedTransition(snapshot);
      nextRevision = snapshot.querySelector('meta[name="spark-live-revision"]')?.content || '';
    } else throw new Error('Unsupported live response');
    const x = window.scrollX, y = window.scrollY;
    const patch = () => {
      if (view !== generation) return;
      for (const update of updates) update();
    };
    if (animate) {
      const transition = document.startViewTransition(patch);
      // A skipped visual transition is not a failed data update.
      transition.ready.catch(() => {});
      transition.finished.catch(() => {});
      // The authoritative DOM updates before the animation is finished.
      // A navigation or newer snapshot must never wait for visual effects.
      await transition.updateCallbackDone;
      if (view !== generation) { transition.skipTransition(); return; }
    } else patch();
    revision = nextRevision;
    if (document.querySelector("time[data-spark-countdown],time[data-spark-countdown-local],[data-spark-local-time],[data-spark-local-title]")) {
      void import("/__spark/countdown.js").catch(() => {});
    }
    window.dispatchEvent(new Event("spark:live"));
    if (window.scrollX !== x || window.scrollY !== y) window.scrollTo(x, y);
    if (navigator.onLine && listener?.readyState === EventSource.OPEN && Date.now()-lastPulse<pulseTimeout) setConnection('Live');
  } catch {
    if (view === generation && (!request.signal.aborted || controller === request)) setConnection(navigator.onLine?'Waiting for live data':'Offline');
    // A later event or reconnect should take another snapshot; never spin.
  } finally {
    window.clearTimeout(timeout);
    if (view !== generation) return;
    if (controller === request) controller = null;
    running = false;
    if (waiting) queue();
  }
}

function disconnect() {
  listener?.close();
  listener=null;
  lastPulse=0;
}
function connect() {
  if (!navigator.onLine) {setConnection('Offline');return;}
  if (listener || !regions.length) return;
  setConnection('Reconnecting');
  const stream = listener = new EventSource('/__spark/live');
  lastPulse=Date.now();
  const pulse=()=>{if(listener===stream)lastPulse=Date.now();};
  stream.addEventListener('ready',()=>{pulse();queue();});
  stream.addEventListener('pulse',pulse);
  stream.addEventListener('change', event => {
    pulse();
    if (navigating || event.data === 'resync' || !interested.size || interested.has(event.data)) queue();
  });
  stream.onerror = () => {if(listener===stream)setConnection(navigator.onLine?'Reconnecting':'Offline');};
}
function checkConnection() {
  if(!regions.length||!navigator.onLine)return;
  // A half-open TCP connection after sleep can remain OPEN with no data.
  if(listener&&Date.now()-lastPulse>=pulseTimeout)disconnect();
  connect();
}
activate();
window.addEventListener('spark:navigation',activate);
window.addEventListener('spark:navigation-start',suspendNavigation);
window.addEventListener('spark:navigation-cancel',cancelNavigation);
window.addEventListener('offline', () => {
  disconnect();
  if(timer)window.clearTimeout(timer);
  timer=0;waiting=false;
  controller?.abort();
  setConnection('Offline');
});
window.addEventListener('online', () => {
  disconnect();connect();
});
document.addEventListener('visibilitychange',()=>{
  if(!document.hidden){checkConnection();if(listener?.readyState===EventSource.OPEN)queue();}
});
setInterval(checkConnection,5000);
window.addEventListener('pageshow', event => { if (event.persisted) activate(); });
window.addEventListener('pagehide', () => {
  generation++;
  disconnect();
  if (timer) window.clearTimeout(timer);
  timer = 0;
  waiting = false;
  controller?.abort();
  controller = null;
});
