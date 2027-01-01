# create-spark-ssr-rust-app

Create a Spark SSR Rust app with HTML and SQL. Choose the full demo or a bare-bones project. No application JavaScript is needed.

## Get started

```sh
npm create spark-ssr-rust-app@latest my-app
cd my-app
npm install
npm run dev
```

Or use Bun:

```sh
bun create spark-ssr-rust-app@latest my-app
cd my-app
bun install
bun run dev
```

The generator prompts you to choose one of two templates:

| Template | Includes |
| --- | --- |
| Demo | Blog, SQLite, private admin pages, CRUD forms and live todos |
| Bare bones | One HTML page, minimal configuration and an empty SQLite database |

For a noninteractive install, pass `--template demo` or `--template bare`.

```sh
npm create spark-ssr-rust-app@latest my-app -- --template bare
```

Open the address printed by the server. Port 3000 is the default;
use `PORT=4100 npm run dev` to choose another free port.

The demo creates a unique local author password and session secret
under `.spark/`, prints the initial login, and leaves existing files
untouched. The bare template has no auth or sample data. Public signup is disabled by default in the demo. Keep the private files
out of version control.

## Commands

| Command | Purpose |
| --- | --- |
| `npm run dev` | Development server and reload |
| `npm run start` | Start the server |
| `npm run db -- diff` | Preview schema changes |
| `npm run db -- push` | Apply additive schema changes |
| `npm run build` | Build a portable native executable |

The generated project pins the published `spark-ssr-rust` beta. The
generator does not contain the engine. Linux x64 with glibc and OpenSSL 3
is the supported platform for this beta.

[Full HTML Mode guide](https://wilkinnovo.github.io/spark-ssr-rust/guide.html)


## Custom Rust modules

Create `modules/greeting.rs` and register `"greeting"` in the
`modules` array in `spark.json`. Spark generates its own build files.
Use the same dev and build commands. No extra npm package is needed.
Custom modules require Rust and Cargo on the build machine, not the
deployed server.

[See the module guide](https://wilkinnovo.github.io/spark-ssr-rust/guide.html#add-a-module-to-your-own-app).
