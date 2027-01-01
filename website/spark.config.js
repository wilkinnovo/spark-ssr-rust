import prerender from 'spark-prerender/bun';
import theme from 'spark-html-theme/bun';
import font from 'spark-html-font/bun';
import { readFileSync, writeFileSync, readdirSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { join } from 'node:path';

const base = '/spark-ssr-rust/';

// Prerender resolves entry scripts on disk, without the Pages URL prefix.
function entryPaths(deployed) {
  return {
    name: deployed ? 'pages-urls' : 'prerender-urls',
    run({ outDir }) {
      for (const name of readdirSync(outDir).filter(name => name.endsWith('.html'))) {
        const file = join(outDir, name);
        let html = readFileSync(file, 'utf8');
        if (deployed) {
          html = html.replaceAll('src="/assets/', 'src="' + base + 'assets/');
          const styleVersion = createHash('sha256')
            .update(readFileSync(join(outDir, 'style.css'))).digest('hex').slice(0, 12);
          html = html.replace('href="style.css"', `href="style.css?v=${styleVersion}"`);
          const route = name === 'index.html' ? '' : name.slice(0, -5);
          const href = base + route;
          // Navigation is already correct before the router hydrates.
          html = html.replaceAll('<a href="' + href + '">', '<a href="' + href + '" aria-current="page">');
        } else {
          html = html.replaceAll('src="' + base + 'assets/', 'src="/assets/');
          // Hydration fetches components again. Version their URLs so a cached
          // older component cannot replace freshly prerendered HTML on Pages.
          html = html.replace(/import="(components\/[\w-]+)(?:\.html)?"/g, (_, path) => {
            const source = readFileSync(join(import.meta.dirname, 'public', path + '.html'));
            const version = createHash('sha256').update(source).digest('hex').slice(0, 12);
            return `import="${path}.html?v=${version}"`;
          });
        }
        writeFileSync(file, html);
      }
    }
  };
}

export default {
  base,
  pipeline: [
    entryPaths(false),
    prerender({
      site: 'https://wilkinnovo.github.io/spark-ssr-rust',
      prerender: {
        fetch: async (url) => {
          const path = String(url).split('?')[0];
          if (path.startsWith(base + 'components/')) {
            const file = join(import.meta.dirname, 'public', path.slice(base.length));
            return new Response(readFileSync(file, 'utf8'));
          }
          return new Response('', { status: 404 });
        }
      }
    }),
    entryPaths(true),
    theme(),
    font({
      fallback: ['ui-monospace', 'monospace'],
      fonts: [{ family: 'JetBrains Mono', google: true, weights: [300, 400, 500, 600, 700, 800] }]
    })
  ]
};
