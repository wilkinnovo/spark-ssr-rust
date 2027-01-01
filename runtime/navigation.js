import {morph} from '/__spark/panels.js';
// Opt-in slot navigation. Every link still works as a normal HTML link.
const layout = document.querySelector('meta[name="spark-layout"]')?.content;
const outlet = document.querySelector('[data-spark-outlet]');
if (layout && outlet) {
  let active = location.href;
  let pending;
  let submitting = false;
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
  async function visit(url, pop, submission) {
    // Repeated clicks on the same in-flight destination share its request.
    if (!submission && !pop && pending?.href === url.href) return;
    pending?.abort();
    if (!pop) remember();
    const request = new AbortController();
    request.href = url.href;
    pending = request;
    markPending(url);
    window.dispatchEvent(new Event("spark:navigation-start"));
    const timeout = setTimeout(() => request.abort(), submission ? 30000 : 8000);
    try {
      const incoming = await fetch(url, {
        headers:{'X-Spark-Navigate':'1'}, cache:'no-store', redirect:'follow',
        mode:'same-origin', signal:request.signal, ...submission?.options
      });
      if (pending !== request) return;
      if (submission && incoming.redirected) submission.redirected = new URL(incoming.url);
      const validation = !!submission && incoming.status === 422;
      if ((!incoming.ok && !validation) || !incoming.headers.get('content-type')?.includes('text/html')) {
        if (submission && incoming.status === 422) {
          showActionError(submission.form, 'Check the form values and try again.');
          window.dispatchEvent(new Event('spark:navigation-cancel'));
          return;
        }
        throw Error('Normal navigation required');
      }
      // A local guard may redirect to a sign-in page in the same layout.
      // Use the final URL, never mount markup from a different origin.
      // An invalid POST renders the form page directly at the API URL.
      // Keep its address instead of placing an API endpoint in history.
      const destination = incoming.redirected ? new URL(incoming.url) :
        submission ? new URL(active) : url;
      if (!eligible(destination)) throw Error('Different origin or route');
      const next = new DOMParser().parseFromString(await incoming.text(),'text/html');
      const content = next.querySelector('[data-spark-outlet]');
      if (next.querySelector('meta[name="spark-layout"]')?.content !== layout || !content) throw Error('Different layout');
      if (pending !== request || request.signal.aborted) return;
      if (!submission && destination.href === active && destination.href === location.href) {
        cancelPending();
        return;
      }
      const position = pop && !incoming.redirected
        ? views.get(history.state?.sparkView) : null;
      if (!pop && destination.href !== location.href) history.pushState({sparkView:nextKey()},'',destination);
      else if (destination.href !== location.href) {
        history.replaceState({...history.state},'',destination);
      }
      const samePage = new URL(active).pathname === destination.pathname;
      active = location.href;
      // Query-only filters reuse identical rows and components instead of
      // tearing down the entire outlet (including images and live widgets).
      if (samePage) {
        // Keep focus and unrelated unsent inputs during a mutation.
        // A successful submitted form should use the new server values.
        if (submission && !validation && submission.form.isConnected) HTMLFormElement.prototype.reset.call(submission.form);
        const focused = submission ? document.activeElement : null;
        morph(outlet,content,!!submission);
        if (focused?.isConnected && document.activeElement !== focused) focused.focus({preventScroll:true});
      }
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
      if (submission && samePage) scrollTo(...submission.position);
      else scrollToView(destination,position);
      if (!pop && (!submission || !samePage)) {
        const heading = outlet.querySelector('h1') || outlet;
        if (!heading.hasAttribute('tabindex')) heading.setAttribute('tabindex','-1');
        heading.focus({preventScroll:true});
      }
    } catch {
      if (pending === request) {
        if (submission) {
          // Never retry a POST after an ambiguous network or render failure.
          // The mutation might already have committed.
          if (submission.redirected && eligible(submission.redirected)) {
            location.assign(submission.redirected);
          } else {
            showActionError(submission.form);
            window.dispatchEvent(new Event('spark:navigation-cancel'));
          }
        } else if (pop) location.replace(url);
        else location.assign(url);
      }
    } finally {
      clearTimeout(timeout);
      if (submission) submitting = false;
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
    if (submitting) return;
    // A click on the current view is a no-op, not a document reload.
    // It also cancels a pending visit to another view.
    if (url.href === active && url.href === location.href) {
      cancelPending();
      return;
    }
    if (sameDocument(url)) visitFragment(url,false);
    else visit(url,false);
  });
  // The same native form works without the runtime. A normal GET is a
  // navigation; a POST is sent once, through the same Rust action pipeline.
  // Server change events continue to drive all connected SSE live regions.
  function showActionError(form, message = 'Could not confirm the action. Refresh before trying again.') {
    if (!form.isConnected) return;
    let error = form.querySelector('[data-spark-action-error]');
    if (!error) {
      error = document.createElement('p');
      error.setAttribute('role','alert');
      error.setAttribute('data-spark-action-error','');
      form.append(error);
    }
    error.textContent = message;
  }
  document.addEventListener('submit', event => {
    if (event.defaultPrevented || !(event.target instanceof HTMLFormElement)) return;
    const form = event.target;
    const button = event.submitter;
    if (!outlet.contains(form) || form.hasAttribute('data-spark-reload') ||
        button?.hasAttribute('data-spark-reload') || button?.type === 'image') return;
    const target = button?.getAttribute('formtarget') ?? form.getAttribute('target') ??
      document.querySelector('base[target]')?.getAttribute('target');
    if (target && target.toLowerCase() !== '_self') return;
    let url;
    try {
      const action = button?.getAttribute('formaction') ?? form.getAttribute('action');
      url = action ? new URL(action,document.baseURI) : new URL(location.href);
    }
    catch { return; }
    if (url.origin !== location.origin || url.username || url.password) return;
    const method = (button?.getAttribute('formmethod') ?? form.getAttribute('method') ?? 'get').toLowerCase();
    if (!['get','post'].includes(method)) return;
    if (method === 'get' && !eligible(url)) return;
    // Auth mutations deliberately use normal navigation because the shared
    // layout and connection authorization may depend on the session cookie.
    if (method === 'post' && (!url.pathname.startsWith('/api/') ||
        /^\/api\/(?:login|logout|signup|auth)(?:\/|$)/.test(url.pathname))) return;
    const enctype = (button?.getAttribute('formenctype') ?? form.getAttribute('enctype') ?? 'application/x-www-form-urlencoded').toLowerCase();
    if (method === 'post' && !['application/x-www-form-urlencoded','multipart/form-data'].includes(enctype)) return;
    if (submitting) { event.preventDefault(); return; }
    let data;
    try { data = new FormData(form,button || undefined); } catch { return; }
    event.preventDefault();
    const fields = new URLSearchParams([...data].map(([key,value]) =>
      [key,typeof value === 'string' ? value : value.name]));
    form.querySelector('[data-spark-action-error]')?.remove();
    if (method === 'get') {
      url.search = fields.toString();
      if (url.href === active && url.href === location.href) { cancelPending(); return; }
      visit(url,false);
    } else {
      submitting = true;
      visit(url,false,{
        form, position:[scrollX,scrollY],
        options:{method:'POST',body:enctype === 'multipart/form-data' ? data : fields}
      });
    }
  });
  addEventListener('popstate', () => {
    if (submitting) { location.reload(); return; }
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
