const words = {
  sql: /\b(?:SELECT|FROM|WHERE|ORDER BY|GROUP BY|LIMIT|OFFSET|INSERT|INTO|VALUES|RETURNING|UPDATE|SET|DELETE|CREATE|TABLE|IF NOT EXISTS|PRIMARY KEY|JOIN|ON|AS|AND|OR|NULL|TRUE|FALSE|DESC|ASC|COUNT|SUM|COALESCE|WITH|UNION|DISTINCT|BEGIN|COMMIT|DEFAULT|INTEGER|TEXT|REAL)\b/gi,
  rust: /\b(?:use|pub|mod|fn|let|mut|impl|struct|enum|match|if|else|return|async|await|Result|Ok|Err|Some|None|true|false)\b/g,
  sh: /\b(?:npm|bun|cargo|cd|mkdir|curl|export|git|python3|node)\b/g,
  json: /\b(?:true|false|null)\b/g,
  toml: /\b(?:true|false)\b/g
};

function token(parent, text, kind) {
  if (!kind) return parent.append(document.createTextNode(text));
  const span = document.createElement('span');
  span.className = 'tok-' + kind;
  span.textContent = text;
  parent.append(span);
}

function highlightWords(parent, source, language) {
  const pattern = words[language];
  if (!pattern) return token(parent, source);
  let end = 0;
  for (const match of source.matchAll(pattern)) {
    token(parent, source.slice(end, match.index));
    token(parent, match[0], 'keyword');
    end = match.index + match[0].length;
  }
  token(parent, source.slice(end));
}

function highlightHtml(parent, source) {
  const pattern = /<!--[\s\S]*?-->|<\/?[\w-]+(?:[^>"']|"[^"]*"|'[^']*')*>|\{[^}\n]+\}/g;
  let end = 0;
  for (const match of source.matchAll(pattern)) {
    highlightWords(parent, source.slice(end, match.index), 'sql');
    const value = match[0];
    if (value.startsWith('<!--')) token(parent, value, 'comment');
    else if (value.startsWith('{')) token(parent, value, 'binding');
    else {
      const [, open, tag, attrs, close] = value.match(/^(<\/?)([\w-]+)([\s\S]*?)(\/?>)$/);
      token(parent, open, 'punct');
      token(parent, tag, 'tag');
      let at = 0;
      for (const part of attrs.matchAll(/([\w:@.-]+)(\s*=\s*)("[^"]*"|'[^']*')/g)) {
        token(parent, attrs.slice(at, part.index));
        token(parent, part[1], 'attr');
        token(parent, part[2], 'punct');
        let pos = 0;
        for (const bind of part[3].matchAll(/\{[^}\n]+\}/g)) {
          token(parent, part[3].slice(pos, bind.index), 'string');
          token(parent, bind[0], 'binding');
          pos = bind.index + bind[0].length;
        }
        token(parent, part[3].slice(pos), 'string');
        at = part.index + part[0].length;
      }
      token(parent, attrs.slice(at));
      token(parent, close, 'punct');
    }
    end = match.index + value.length;
  }
  highlightWords(parent, source.slice(end), 'sql');
}

export function highlightAll(root) {
  if (!root) return;
  for (const code of root.querySelectorAll('pre code')) {
    if (code.dataset.highlighted) continue;
    const language = code.className.match(/language-([\w-]+)/)?.[1];
    if (!language || language === 'text') continue;
    const source = code.textContent;
    code.replaceChildren();
    if (language === 'html') highlightHtml(code, source);
    else highlightWords(code, source, language);
    code.dataset.highlighted = 'true';
  }
}

export function enhanceExamples(root) {
  if (!root || globalThis.__SPARK_PRERENDER__) return () => {};
  const cleanups = [];
  for (const pre of root.querySelectorAll('pre')) {
    if (pre.parentElement.classList.contains('example')) continue;
    const wrapper = document.createElement('div');
    wrapper.className = 'example';
    const button = document.createElement('button');
    button.className = 'copy';
    button.type = 'button';
    button.textContent = 'Copy';
    button.setAttribute('aria-label', 'Copy code example');
    pre.before(wrapper);
    wrapper.append(pre, button);
    let timer;
    async function copy() {
      try {
        await navigator.clipboard.writeText(pre.textContent);
        button.textContent = 'Copied';
      } catch {
        button.textContent = 'Select code';
        const range = document.createRange();
        range.selectNodeContents(pre);
        const selection = getSelection();
        selection.removeAllRanges();
        selection.addRange(range);
      }
      clearTimeout(timer);
      timer = setTimeout(() => { button.textContent = 'Copy'; }, 1300);
    }
    button.addEventListener('click', copy);
    cleanups.push(() => {
      clearTimeout(timer);
      button.removeEventListener('click', copy);
    });
  }
  return () => cleanups.forEach(fn => fn());
}

export function watchSections(root) {
  if (!root || globalThis.__SPARK_PRERENDER__) return () => {};
  const links = [...root.querySelectorAll('aside a[href^="#"]')];
  const headings = links.map(a => document.getElementById(a.hash.slice(1))).filter(h => h && root.contains(h));
  if (!headings.length) return () => {};
  const toc = root.querySelector('.toc');
  const mobile = matchMedia('(max-width: 860px)');
  function resizeTOC() {
    if (toc) toc.open = !mobile.matches;
  }
  resizeTOC();
  mobile.addEventListener('change', resizeTOC);
  let frame = 0;
  let lockUntil = 0;

  let activeId;
  const sectionList = toc?.querySelector('nav');
  function active(id) {
    if (id === activeId) return;
    activeId = id;
    let selected;
    for (const a of links) {
      if (a.hash === '#' + id) {
        a.setAttribute('aria-current', 'location');
        selected = a;
      } else a.removeAttribute('aria-current');
    }
    // Keep the current section in the scrollable menu without moving the page.
    if (!mobile.matches && sectionList && selected && toc.open) {
      const row = selected.getBoundingClientRect();
      const list = sectionList.getBoundingClientRect();
      if (row.top < list.top) sectionList.scrollTop += row.top - list.top;
      else if (row.bottom > list.bottom) sectionList.scrollTop += row.bottom - list.bottom;
    }
  }
  function update() {
    frame = 0;
    if (Date.now() < lockUntil) return;
    let current = headings[0].id;
    for (const heading of headings) {
      if (heading.getBoundingClientRect().top <= 120) current = heading.id;
      else break;
    }
    active(current);
  }
  function scroll() {
    if (!frame) frame = requestAnimationFrame(update);
  }
  function select(event) {
    if (mobile.matches && toc) toc.open = false;
    active(event.currentTarget.hash.slice(1));
    lockUntil = Date.now() + 750;
  }
  function hashChange() {
    const id = location.hash.slice(1);
    if (headings.some(h => h.id === id)) {
      active(id);
      lockUntil = Date.now() + 750;
    } else update();
  }
  hashChange();
  const initial = headings.find(h => '#' + h.id === location.hash);
  const initialFrame = initial ? requestAnimationFrame(() => {
    initial.scrollIntoView({ block: 'start', behavior: 'instant' });
  }) : 0;
  window.addEventListener('scroll', scroll, { passive: true });
  window.addEventListener('hashchange', hashChange);
  links.forEach(a => a.addEventListener('click', select));
  return () => {
    cancelAnimationFrame(frame);
    cancelAnimationFrame(initialFrame);
    mobile.removeEventListener('change', resizeTOC);
    window.removeEventListener('scroll', scroll);
    window.removeEventListener('hashchange', hashChange);
    links.forEach(a => a.removeEventListener('click', select));
  };
}
