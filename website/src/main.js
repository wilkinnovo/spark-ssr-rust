import { store } from 'spark-html';
import { router } from 'spark-html-router';
import { theme } from 'spark-html-theme';
import { head } from 'spark-html-head';
import { highlightAll, enhanceExamples, watchSections } from './docs.js';

const base = (import.meta.env.BASE_URL || '/').replace(/\/$/, '');
store('app', { base });
theme();

const pages = {
  '/': 'Spark SSR Rust',
  '/guide': 'Full HTML Mode guide | Spark SSR Rust',
  '/reference': 'Engine reference | Spark SSR Rust',
  '/benchmarks': 'Performance benchmarks | Spark SSR Rust',
  '*': 'Not found | Spark SSR Rust'
};

// Existing .html bookmarks still open the corresponding clean route.
if (!globalThis.__SPARK_PRERENDER__) {
  const path = location.pathname.slice(base.length);
  const legacy = { '/index.html': '/', '/guide.html': '/guide',
    '/reference.html': '/reference', '/benchmarks.html': '/benchmarks' };
  if (legacy[path]) {
    history.replaceState(history.state, '', base + legacy[path] + location.search + location.hash);
  }
}

const descriptions = {
  '/': 'Native Rust server rendering for HTML and SQL applications. Add custom Rust modules without installing Rust or Cargo.',
  '/guide': 'Build a full-stack Spark SSR Rust application with HTML, SQL and optional Rust modules.',
  '/reference': 'Spark SSR Rust HTML mode reference: syntax, data, browser features, and deployment.',
  '/benchmarks': 'Reproducible Spark SSR Rust and Bun benchmark results.'
};
head({ base, title: pages, meta: { description: path => descriptions[path] } });
window.enhanceDocs = (root) => {
  highlightAll(root);
  const cleanup = [enhanceExamples(root), watchSections(root)];
  return () => cleanup.forEach(fn => fn());
};

router({ base });
