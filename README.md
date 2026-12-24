# Spark SSR Rust

**End-to-end HTML, powered by a native Rust server.**

Spark SSR Rust is an experimental implementation of Spark SSR's Full HTML
Mode. It is a separate package, not a replacement for Spark HTML or the
Bun-based `spark-ssr`. Write HTML components and SQL for pages, forms,
server data, jobs, and live updates. The browser runtime is owned by Spark;
the application author does not have to write JavaScript.

## Install the beta

The first npm beta is for Linux x64 with glibc; the release workflow builds
and verifies on Ubuntu 24.04 with OpenSSL 3. Other operating systems and
architectures are not certified. A native executable runs without Node
or Bun after installation.

```sh
mkdir my-app
cd my-app
npm init -y
npm install spark-ssr-rust@beta
mkdir pages
printf '<h1>Hello, Spark!</h1>\n' > pages/index.html
npx spark-ssr-rust dev
```

The CLI prints the loopback address. It has a separate executable name so
it cannot shadow the existing Bun `spark-ssr` command.

To try the bundled database example, copy it into your app directory:

```sh
cp -R node_modules/spark-ssr-rust/examples/html-mode-guide bookshelf
npx spark-ssr-rust start bookshelf
```

See the [Full HTML Mode guide](docs/HTML-MODE.md) for the syntax, database,
auth, live updates, and deployment details. The [performance report](benchmarks/README.md)
compares an earlier Rust prototype with the released Bun engine on a
specific workload; it is not a universal performance guarantee.

## Spark primitives and compatibility

| Primitive | Rust HTML Mode |
| --- | --- |
| `each`, optional keys | Server-rendered rowsets |
| `if`, `else` | Bounded pure expressions |
| `unless` | Rust-specific shorthand for negated `if` |
| `await` | Named server data, only rendered once available |
| Components, imports, slots, attributes | Declarative HTML |
| Live updates and navigation | Optional framework-owned browser runtime |

The client-side Spark HTML `await` promise lifecycle (pending, then, catch)
and arbitrary app-authored JavaScript are not provided by this native server.
Use SQL or optional compiled Rust modules for server logic instead. Existing
JS-dependent Spark apps need adaptation. The beta is not yet a certified
production replacement; validate your own workloads and security configuration.

## Develop from source

Install Rust 1.100.1, a C toolchain, CMake, pkg-config and OpenSSL development
headers. On Linux x64:

```sh
cargo build --locked --release
./target/release/spark-ssr-html-rust start examples/html-mode-guide
```

Create and test a release archive locally (no publishing):

```sh
./scripts/test-release.sh
```

The native server has [its own repository](https://github.com/wilkinnovo/spark-ssr-rust),
separate from [Spark HTML](https://github.com/wilkinnovo/spark-html).
The release tag is `v0.1.0-beta.1`; npm uses the `beta` tag.
Never publish a binary built on a developer's local distribution as the
official release; the GitHub workflow builds the supported Ubuntu target.

The single release workflow runs tests on main and pull requests. Publishing
requires a matching version tag on main or an explicit manual release from main,
a public repository, and npm credentials/trusted publishing. The first npm
publication may require the repository NPM_TOKEN secret; afterward configure
npm trusted publishing for release.yml. No credentials belong in source.
