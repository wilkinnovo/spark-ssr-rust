// Generate HTML from the Markdown documentation. No browser JavaScript.
import { readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { join } from 'node:path';
const root = fileURLToPath(new URL('../', import.meta.url));
const docs = join(root, 'docs');
const repo = 'https://github.com/wilkinnovo/spark-ssr-rust';
const links = [
  ['index.html', 'Home'], ['guide.html', 'Guide'],
  ['reference.html', 'Reference'], ['benchmarks.html', 'Benchmarks'],
];
const slug = (html) => html.replace(/<[^>]+>/g, '').toLowerCase()
  .replace(/&amp;/g, 'and').replace(/[^a-z0-9\s-]/g, '').replace(/\s+/g, '-');
for (const [source, dest, title] of [
  ['docs/HTML-MODE.md', 'guide.html', 'Full HTML Mode guide'],
  ['docs/REFERENCE.md', 'reference.html', 'Engine reference'],
  ['benchmarks/README.md', 'benchmarks.html', 'Performance benchmarks'],
]) {
  const headings = [];
  const used = new Map();
  const markdown = readFileSync(join(root, source), 'utf8');
  const content = Bun.markdown.html(markdown, { gfm: true })
    .replace(/<h([23])>(.*?)<\/h\1>/g, (_, level, html) => {
      const base = slug(html);
      const count = used.get(base) || 0;
      used.set(base, count + 1);
      const id = count ? base + '-' + count : base;
      headings.push({ id, html, level });
      return `<h${level} id="${id}">${html}</h${level}>`;
    })
    .replaceAll('href="REFERENCE.md', 'href="reference.html')
    .replaceAll('href="HTML-MODE.md', 'href="guide.html')
    .replaceAll('href="../README.md#spark-primitives-and-compatibility"', 'href="index.html#compatibility"')
    .replaceAll('href="../benchmarks/README.md"', 'href="benchmarks.html"')
    .replaceAll('href="compare.mjs"', `href="${repo}/blob/main/benchmarks/compare.mjs"`)
    .replaceAll('href="results.json"', `href="${repo}/blob/main/benchmarks/results.json"`)
    .replaceAll('href="../examples/html-mode-guide/README.md"', `href="${repo}/tree/main/examples/html-mode-guide"`);
  writeFileSync(join(docs, dest), `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>${title} | Spark SSR Rust</title>
  <link rel="stylesheet" href="style.css">
</head>
<body>
  <header>
    <div class="header">
      <a class="brand" href="./">Spark SSR <span>Rust</span></a>
      <nav aria-label="Main navigation">
        ${links.map(([href,label]) => `<a href="${href}"${href===dest?' aria-current="page"':''}>${label}</a>`).join('\n        ')}
        <a href="${repo}">GitHub ↗</a>
      </nav>
    </div>
  </header>
  <main class="document">
    <aside aria-label="On this page">
      <strong>On this page</strong>
      ${headings.map(h => `<a${h.level==='3'?' class="sub"':''} href="#${h.id}">${h.html}</a>`).join('\n      ')}
    </aside>
    <article>
${content}
      <p><a href="${repo}/blob/main/${source}">View Markdown source ↗</a></p>
    </article>
  </main>
  <footer>
    <div class="shell footer"><span>Spark SSR Rust · MIT</span><a href="${repo}">GitHub ↗</a></div>
  </footer>
</body>
</html>
`);
}
