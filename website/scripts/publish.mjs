import { cp, mkdir, readdir, rm } from 'node:fs/promises';
import { join } from 'node:path';

const dist = join(import.meta.dirname, '../dist');
const docs = join(import.meta.dirname, '../../docs');

await mkdir(docs, { recursive: true });

// Pages serves this directory from main. Keep the Markdown and .nojekyll.
for (const dir of ['assets', 'components']) {
  await rm(join(docs, dir), { recursive: true, force: true });
}
for (const name of await readdir(dist)) {
  await cp(join(dist, name), join(docs, name), { recursive: true });
}
await rm(join(docs, 'theme.js'), { force: true });
