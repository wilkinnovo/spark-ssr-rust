import {morph} from '/__spark/panels.js';
// Opt-in slot navigation. Every link still works as a normal HTML link.
const layout = document.querySelector('meta[name="spark-layout"]')?.content;
const outlet = document.querySelector('[data-spark-outlet]');
if (layout && outlet) {
  let active = location.href;
  let pending;
  history.scrollRestoration = 'manual';
  const views = new Map();
  let counter = 0;
  function nextKey() { return 'spark-nav-' + (++counter); }
  function remember() {
    const key = history.state?.sparkView;
    if (key) views.set(key, [scrollX,scrollY]);
    if (views.size > 100) views.delete(views.keys().next().value);
  }
  function initial() {
    history.replaceState({...history.state,sparkView:nextKey()},'',location.href);
    remember();
  }
  initial();
  // Only opt-in persistent menu links are updated. Use the server-rendered
  // destination's aria-current so route aliases and query filters match SSR.
  const navMarker='a[data-spark-nav-active][href]';
  function layoutNav(root) {
    return [...root.querySelectorAll(navMarker)].filter(link=>!link.closest('[data-spark-outlet]'));
  }
  function syncNav(next) {
    const states=new Map(layoutNav(next).map(link=>[link.getAttribute('href'),link.getAttribute('aria-current')]));
    for(const link of layoutNav(document)) {
      const href=link.getAttribute('href');
      if(!states.has(href))continue;
      const current=states.get(href);
      if(current===null)link.removeAttribute('aria-current');
      else link.setAttribute('aria-current',current);
    }
  }
  function markPending(url) {
    outlet.setAttribute('aria-busy','true');
    for(const link of layoutNav(document)){
      const target=new URL(link.href);
      link.toggleAttribute('data-spark-nav-pending',target.pathname===url.pathname&&target.search===url.search);
    }
  }
  function clearPending() {
    outlet.removeAttribute('aria-busy');
    for(const link of layoutNav(document))link.removeAttribute('data-spark-nav-pending');
  }
  addEventListener('scroll', () => { if (location.href === active) remember(); },{passive:true});
  function eligible(url) {
    return url.origin === new URL(active).origin &&
      url.pathname !== '/__spark/live' && !url.pathname.startsWith('/api/');
  }
  function sameDocument(url) {
    const now = new URL(active);
    return url.pathname === now.pathname && url.search === now.search;
  }
  function scrollToView(url, position) {
    if (position) scrollTo(...position);
    else if (url.hash) {
      let id = url.hash.slice(1);
      try { id = decodeURIComponent(id); } catch {}
      document.getElementById(id)?.scrollIntoView();
    } else scrollTo(0,0);
  }
  // Adding or clearing an anchor must not fetch or reload the document.
  function visitFragment(url, pop) {
    const oldURL = active;
    const position = pop ? views.get(history.state?.sparkView) : null;
    cancelPending();
    if (!pop) {
      remember();
      history.pushState({sparkView:nextKey()},'',url);
    }
    active = location.href;
    scrollToView(url, position);
    if (!pop) window.dispatchEvent(new HashChangeEvent('hashchange', {
      oldURL, newURL: active
    }));
  }
  function cancelPending() {
    const old = pending;
    pending = undefined;
    old?.abort();
    clearPending();
    if (old) window.dispatchEvent(new Event("spark:navigation-cancel"));
  }
  async function visit(url, pop) {
    // Repeated clicks on the same in-flight destination share its request.
    if (!pop && pending?.href === url.href) return;
    pending?.abort();
    if (!pop) remember();
    const request = new AbortController();
    request.href = url.href;
    pending = request;
    markPending(url);
    window.dispatchEvent(new Event("spark:navigation-start"));
    const timeout = setTimeout(() => request.abort(),8000);
    try {
      const incoming = await fetch(url, {headers:{'X-Spark-Navigate':'1'}, cache:'no-store', redirect:'follow',signal:request.signal});
      if (pending !== request) return;
      if (!incoming.ok || !incoming.headers.get('content-type')?.includes('text/html')) throw Error('Normal navigation required');
      // A local guard may redirect to a sign-in page in the same layout.
      // Use the final URL, never mount markup from a different origin.
      const destination = incoming.redirected ? new URL(incoming.url) : url;
      if (!eligible(destination)) throw Error('Different origin or route');
      const next = new DOMParser().parseFromString(await incoming.text(),'text/html');
      const content = next.querySelector('[data-spark-outlet]');
      if (next.querySelector('meta[name="spark-layout"]')?.content !== layout || !content) throw Error('Different layout');
      if (pending !== request || request.signal.aborted) return;
      if (destination.href === active && destination.href === location.href) {
        cancelPending();
        return;
      }
      const position = pop && !incoming.redirected
        ? views.get(history.state?.sparkView) : null;
      if (!pop) history.pushState({sparkView:nextKey()},'',destination);
      else if (destination.href !== location.href) {
        history.replaceState({...history.state},'',destination);
      }
      const samePage = new URL(active).pathname === destination.pathname;
      active = location.href;
      // Query-only filters reuse identical rows and components instead of
      // tearing down the entire outlet (including images and live widgets).
      if (samePage) morph(outlet,content,false);
      else outlet.replaceChildren(...Array.from(content.childNodes,node => document.importNode(node,true)));
      document.title = next.title;
      syncNav(next);
      for (const selector of ['meta[name="description"]','meta[name="robots"]','meta[name="spark-live-revision"]','meta[name="spark-live-page"]']) {
        const replacement = next.querySelector(selector);
        document.head.querySelector(selector)?.remove();
        if (replacement) document.head.append(document.importNode(replacement,true));
      }
      if(outlet.querySelector('form[data-spark-suggest]')) {
        void import('/__spark/suggestions.js').catch(()=>{});
      }
      if (outlet.querySelector('time[data-spark-countdown],time[data-spark-countdown-local],[data-spark-local-time],[data-spark-local-title]')) {
        void import('/__spark/countdown.js').catch(() => {});
      }
      window.dispatchEvent(new Event('spark:navigation'));
      scrollToView(destination,position);
      if (!pop) {
        const heading = outlet.querySelector('h1') || outlet;
        if (!heading.hasAttribute('tabindex')) heading.setAttribute('tabindex','-1');
        heading.focus({preventScroll:true});
      }
    } catch {
      if (pending === request) {
        if (pop) location.replace(url);
        else location.assign(url);
      }
    } finally {
      clearTimeout(timeout);
      if (pending === request) {pending = undefined;clearPending();}
    }
  }
  document.addEventListener('click', event => {
    if (event.defaultPrevented || event.button !== 0 || event.ctrlKey || event.shiftKey || event.metaKey || event.altKey) return;
    const anchor = event.target.closest?.('a[href]');
    if (!anchor || anchor.target || anchor.hasAttribute('download') || anchor.relList.contains('external')) return;
    const url = new URL(anchor.href);
    if (!eligible(url)) return;
    event.preventDefault();
    // A click on the current view is a no-op, not a document reload.
    // It also cancels a pending visit to another view.
    if (url.href === active && url.href === location.href) {
      cancelPending();
      return;
    }
    if (sameDocument(url)) visitFragment(url,false);
    else visit(url,false);
  });
  addEventListener('popstate', () => {
    if (active === location.href) {
      cancelPending();
      return;
    }
    const url = new URL(location.href);
    if (eligible(url)) {
      if (sameDocument(url)) visitFragment(url,true);
      else visit(url,true);
    } else active = location.href;
  });
  addEventListener('pagehide', cancelPending);
}
