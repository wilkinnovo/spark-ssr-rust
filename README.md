# Spark SSR Rust

Spark SSR Rust is a native server for HTML and SQL applications. It is
the experimental Full HTML Mode implementation of Spark SSR, separate
from the Bun-based server.

Pages, components, database queries, forms and jobs are declared in HTML
and SQL. The server runs as a native Rust executable. Spark provides
the optional browser code for live updates and navigation. Add
[custom Rust modules](#custom-rust-modules) without installing Rust or Cargo.

[Documentation](https://wilkinnovo.github.io/spark-ssr-rust/) ·
[Full HTML Mode guide](docs/HTML-MODE.md) ·
[Benchmarks](benchmarks/README.md)

## Get started

Choose a demo app with a blog, private admin pages and live forms, or a bare-bones HTML starter. Both use the published Linux x64 Rust beta.

```sh
npm create spark-ssr-rust-app@latest my-app
cd my-app
npm install spark-ssr-rust@latest
npm run dev
```

Or start with `bun create spark-ssr-rust-app@latest my-app`, then
`bun install` and `bun run dev`. The default port is 3000;
set PORT to change it. The demo prints the initial author login and saves its random credentials in `.spark/`. The bare starter has no auth or sample data.

Skip the template prompt with `npm create spark-ssr-rust-app@latest my-app -- --template bare` (or `--template demo`).

### Start without the generator

The initial native beta targets Linux x64 with glibc and OpenSSL 3.
Other platforms are not certified. A native executable runs without
Node or Bun after installation.

```sh
mkdir my-app
cd my-app
npm init -y
npm install spark-ssr-rust@latest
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

## Custom Rust modules

Create `modules/greeting.rs`:

```rust
use spark::{NativeRegistry, Result, json};

pub fn register(registry: &mut NativeRegistry) -> Result<()> {
    registry.add_source("greeting", |_| Ok(json!({ "message": "Hello" })))
}
```

Add `"modules": ["greeting"]` to `spark.json`, then use
`greeting = rust:greeting` in a `<spark-ssr>` block.
The usual dev and build commands compile the module. No Rust or Cargo
installation, extra configuration or npm package is needed. On first
use, Spark downloads and verifies its matching compiler SDK in a private
cache. Later builds reuse it; HTML and SQL apps never download it.

For persistent services, register `registry.add_worker("collector", collect)`
in the same module and run `npx spark-ssr-rust worker collector` separately.
Workers own their process, connections and cooperative shutdown. Web reloads
do not stop them. See the [worker guide](docs/HTML-MODE.md#run-an-independent-background-worker).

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
Use SQL or [optional compiled Rust modules](https://wilkinnovo.github.io/spark-ssr-rust/guide.html#11-use-rust-modules-when-needed) for server logic instead. Existing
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
The release tag is `v0.1.0-beta.5`; npm uses the `latest` tag for this beta release.
Never publish a binary built on a developer's local distribution as the
official release; the GitHub workflow builds the supported Ubuntu target.

The single release workflow runs tests on main and pull requests. Publishing
requires a matching version tag on main or an explicit manual release from main,
a public repository, and npm Trusted Publishing for release.yml. Both the core
and generator publish through GitHub Actions using OIDC. No long-lived npm
token or manual authentication is needed for subsequent releases.
