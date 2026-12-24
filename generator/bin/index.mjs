#!/usr/bin/env node
import {
  chmodSync, cpSync, existsSync, mkdirSync, readdirSync, readFileSync,
  renameSync, rmSync, statSync, writeFileSync
} from 'node:fs';
import { randomBytes } from 'node:crypto';
import { basename, dirname, resolve, join } from 'node:path';
import { createInterface } from 'node:readline/promises';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const manifest = JSON.parse(readFileSync(join(root, 'package.json'), 'utf8'));
const coreVersion = '0.1.0-beta.1';
const templates = { demo: 'template-ssr', bare: 'template-bare' };

const help = `create-spark-ssr-rust-app v${manifest.version}

Usage: create-spark-ssr-rust-app [directory] [--template demo|bare] [--yes]

  demo    Blog, SQLite, private admin, forms and live todos (default)
  bare    One HTML page and a minimal project configuration

Options:
  --template <name>   Choose demo or bare
  --yes, -y           Skip prompts
  --core <tarball>    Use a local Spark SSR Rust package
  --help             Show help
  --version          Show version
`;

function parseArgs(args) {
  const options = {};
  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (arg === '--') continue;
    if (arg === '--yes' || arg === '-y') {
      options.yes = true;
    } else if (arg === '--help' || arg === '-h') {
      options.help = true;
    } else if (arg === '--version' || arg === '-V') {
      options.version = true;
    } else if (arg === '--template' || arg.startsWith('--template=')) {
      options.template = arg.includes('=') ? arg.slice(11) : args[++i];
      if (!Object.hasOwn(templates, options.template)) {
        throw Error('Choose --template demo or --template bare.');
      }
    } else if (arg === '--core' || arg.startsWith('--core=')) {
      const tarball = arg.includes('=') ? arg.slice(7) : args[++i];
      if (!tarball || tarball.startsWith('-')) {
        throw Error('--core requires a package tarball.');
      }
      options.core = resolve(tarball);
      if (!existsSync(options.core)) throw Error('Local core tarball does not exist.');
    } else if (arg.startsWith('-')) {
      throw Error('Unknown option ' + arg);
    } else {
      if (options.directory) throw Error('Provide a single project directory.');
      options.directory = arg;
    }
  }
  return options;
}

async function chooseProject(options) {
  if (process.stdin.isTTY && !options.yes && (!options.directory || !options.template)) {
    const rl = createInterface({ input: process.stdin, output: process.stdout });
    try {
      if (!options.directory) {
        options.directory = (await rl.question('Project name (spark-app): ')).trim();
      }
      if (!options.template) {
        console.log('\n  1. Demo app (blog, SQLite, auth, forms, live todos)\n  2. Bare bones (one HTML page)\n');
        const choice = (await rl.question('Template (1): ')).trim().toLowerCase();
        if (!choice || choice === '1' || choice === 'demo') options.template = 'demo';
        else if (choice === '2' || choice === 'bare') options.template = 'bare';
        else throw Error('Choose 1 (demo) or 2 (bare).');
      }
    } finally {
      rl.close();
    }
  }
  options.directory ||= 'spark-app';
  options.template ||= 'demo';
}

function demoCredentials(stage) {
  chmodSync(join(stage, 'spark-ssr'), 0o755);
  const secrets = join(stage, '.spark');
  mkdirSync(secrets, { mode: 0o700 });
  const password = randomBytes(16).toString('hex');
  writeFileSync(join(secrets, 'session-secret'), randomBytes(32).toString('hex') + '\n', { mode: 0o600 });
  writeFileSync(join(secrets, 'admin-password'), password + '\n', { mode: 0o600 });
  return password;
}

function moveIntoDestination(stage, dest, existing) {
  if (!existing) {
    if (existsSync(dest)) throw Error('Destination appeared during scaffolding.');
    renameSync(stage, dest);
    return;
  }

  // Only an empty directory or a newly initialized Git repository is allowed.
  const moved = [];
  try {
    for (const entry of readdirSync(stage)) {
      const target = join(dest, entry);
      if (existsSync(target)) throw Error('Destination changed while scaffolding.');
      renameSync(join(stage, entry), target);
      moved.push(entry);
    }
  } catch (error) {
    for (const entry of moved.reverse()) renameSync(join(dest, entry), join(stage, entry));
    throw error;
  }
}

async function main() {
  const options = parseArgs(process.argv.slice(2));
  if (options.help) return console.log(help);
  if (options.version) return console.log(manifest.version);
  await chooseProject(options);
  const dest = resolve(options.directory);
  const name = basename(dest).toLowerCase().replace(/[^a-z0-9_-]+/g, '-')
    .replace(/^[._-]+|[-_]+$/g, '').slice(0, 100) || 'spark-app';
  const existing = existsSync(dest);
  if (existing && (!statSync(dest).isDirectory() || readdirSync(dest).some(f => f !== '.git'))) {
    throw Error('Destination must be empty (except .git). Nothing was overwritten.');
  }

  const parent = dirname(dest);
  mkdirSync(parent, { recursive: true });
  const stage = join(parent, '.spark-create-' + randomBytes(8).toString('hex'));
  try {
    mkdirSync(stage, { mode: 0o700 });
    const template = join(root, templates[options.template]);
    for (const entry of readdirSync(template)) {
      cpSync(join(template, entry), join(stage, entry), { recursive: true, errorOnExist: true, force: false });
    }
    renameSync(join(stage, '_gitignore'), join(stage, '.gitignore'));

    const pkgPath = join(stage, 'package.json');
    const pkg = JSON.parse(readFileSync(pkgPath, 'utf8'));
    pkg.name = name;
    pkg.dependencies = { 'spark-ssr-rust': options.core ? 'file:' + options.core : coreVersion };
    writeFileSync(pkgPath, JSON.stringify(pkg, null, 2) + '\n');

    const password = options.template === 'demo' ? demoCredentials(stage) : undefined;
    moveIntoDestination(stage, dest, existing);

    console.log('\nCreated ' + dest + ' (' + options.template + ')\n');
    if (password) {
      console.log('Author login: author@example.invalid');
      console.log('Password: ' + password + ' (saved privately in .spark/admin-password)\n');
    }
    console.log('  cd ' + JSON.stringify(dest) + '\n  npm install\n  npm run dev');
    console.log('\nOr use bun install && bun run dev.');
  } finally {
    if (existsSync(stage)) rmSync(stage, { recursive: true, force: true });
  }
}

main().catch(error => {
  console.error(error.message);
  process.exitCode = 1;
});
