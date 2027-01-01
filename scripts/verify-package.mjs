// Verify the *actual* tarball installed into a fresh directory, never the live app.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
const archive = resolve(process.argv[2]);
const root = mkdtempSync(join(tmpdir(), 'spark-rust-installed-'));
try {
  const entries = execFileSync('tar', ['-tzf', archive], { encoding: 'utf8' }).trim().split('\n');
  for (const file of ['bin/spark-ssr-rust', 'runtime/navigation.js', 'module-sdk.json']) {
    assert.ok(entries.includes('package/' + file), 'Missing from package: ' + file);
  }
  for (const file of ['Cargo.toml', 'Cargo.lock', 'src/lib.rs']) {
    assert.ok(!entries.includes('package/' + file), 'Unneeded compiler build source: ' + file);
  }
  assert.ok(!entries.some(p => /(?:^|\/)(?:\.env[^/]*|\.spark|node_modules|target)(?:\/|$)|\.(?:sqlite3?|db|pem|key|tgz)(?:$|[-.])/.test(p)),
    'Private data or build artifacts found in the package');
  execFileSync('npm', ['install', '--offline', '--ignore-scripts', '--no-audit', '--no-fund', '--no-package-lock', archive], { cwd: root, stdio: 'inherit' });
  const installed = join(root, 'node_modules/spark-ssr-rust');
  const pkg = JSON.parse(readFileSync(join(installed, 'package.json'), 'utf8'));
  const manifest = JSON.parse(readFileSync(join(installed, 'manifest.json'), 'utf8'));
  const binary = join(installed, pkg.bin['spark-ssr-rust']);
  const bytes = readFileSync(binary);
  assert.equal(manifest.version, pkg.version);
  assert.equal(manifest.bytes, bytes.length);
  assert.equal(manifest.sha256, createHash('sha256').update(bytes).digest('hex'));
  assert.equal(execFileSync(join(root, 'node_modules/.bin/spark-ssr-rust'), ['--version'], { encoding: 'utf8' }).trim(), pkg.version);
  // Real HTML, forms, API, SQL, and SSE using the installed binary and bundled example.
  execFileSync('python3', ['tests/guide-example.py'], {
    stdio: 'inherit',
    env: {...process.env, SPARK_TEST_BINARY: binary, SPARK_GUIDE_EXAMPLE: join(installed, 'examples/html-mode-guide')}
  });
  // The installed package must work without Cargo, rustc or CC on PATH.
  // The same verified release SDK is provided locally before it is published.
  execFileSync('python3', ['tests/native-modules.py'], {
    stdio: 'inherit',
    env: {
      ...process.env,
      SPARK_TEST_BINARY: join(root, 'node_modules/.bin/spark-ssr-rust'),
      SPARK_MODULE_SDK_ARCHIVE: process.env.SPARK_MODULE_SDK_ARCHIVE || resolve(`spark-module-sdk-${pkg.version}-linux-x64.tar.gz`)
    }
  });
  console.log('PASS: clean install, package manifest, installed CLI and included example.');
} finally {
  rmSync(root, { recursive: true, force: true });
}
