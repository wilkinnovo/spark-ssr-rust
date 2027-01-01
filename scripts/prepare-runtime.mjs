// Package only a locally built release executable and explicit documentation.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { chmodSync, copyFileSync, mkdirSync, readFileSync, writeFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
assert.equal(process.platform, 'linux', 'The initial beta targets Linux x64.');
assert.equal(process.arch, 'x64', 'The initial beta targets Linux x64.');
const pkg = JSON.parse(readFileSync(join(root, 'package.json'), 'utf8'));
const source = join(root, 'target/release/spark-ssr-html-rust');
const binary = join(root, pkg.bin['spark-ssr-rust']);
const sdk = JSON.parse(readFileSync(join(root, 'module-sdk.json'), 'utf8'));
assert.equal(sdk.version, pkg.version, 'Build the matching module SDK before packing.');
assert.equal(sdk.archive, `spark-module-sdk-${pkg.version}-linux-x64.tar.gz`);
assert.equal(statSync(join(root, sdk.archive)).size, sdk.bytes);
assert.equal(execFileSync('sha256sum', [join(root, sdk.archive)], {encoding: 'utf8'}).split(/\s+/)[0], sdk.sha256);
const version = execFileSync(source, ['--version'], { encoding: 'utf8' }).trim();
assert.equal(version, pkg.version, 'Build the matching Rust version before packing.');
mkdirSync(join(root, 'bin'), { recursive: true });
copyFileSync(source, binary);
chmodSync(binary, 0o755);
const bytes = readFileSync(binary);
writeFileSync(join(root, 'manifest.json'), JSON.stringify({
  version, platform: 'linux', arch: 'x64', libc: 'glibc',
  bytes: bytes.length, sha256: createHash('sha256').update(bytes).digest('hex')
}, null, 2) + '\n');
console.log(`Prepared spark-ssr-rust ${version} (${bytes.length} bytes)`);
