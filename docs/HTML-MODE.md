# Spark SSR HTML Mode

**End-to-end HTML.** Build full-stack applications with ordinary HTML, Spark
components, SQL, and a native server. Your application does not need a
JavaScript server, an application-written browser script, or a Rust module.

Spark's built-in browser runtime is optional. Server-rendered pages,
links, and forms work without JavaScript. Live updates, persistent
navigation, interactive themes, and browser APIs use the framework's
small runtime when enabled. “No application JavaScript” does not mean
those browser features work with JavaScript disabled.

This guide describes **spark-ssr-rust 0.1.0-beta.6**, the separate
native Full HTML Mode beta. The initial binary target is Linux x64
with glibc. It does not replace the Bun-based Spark SSR package.

## 1. Start a new project

Use the app generator to create a full demo app or a bare-bones HTML starter.

```sh
npm create spark-ssr-rust-app@latest my-app
cd my-app
npm install spark-ssr-rust@latest
npm run dev
```

Bun works too:

```sh
bun create spark-ssr-rust-app@latest my-app
cd my-app
bun add spark-ssr-rust@latest
bun run dev
```

Choose one of two templates at the prompt:

- **Demo:** a blog, private admin, CRUD forms, SQLite, live todos and a background job.
- **Bare bones:** one HTML page, minimal configuration and no sample data or authentication.

Skip the prompt by specifying the template:

```sh
npm create spark-ssr-rust-app@latest my-app -- --template bare
# Or: npm create spark-ssr-rust-app@latest my-app -- --template demo
```

Open the address shown in the terminal. The default port is 3000;
use `PORT=4100 npm run dev` for a different port. The demo generates a
unique author password and session secret in the ignored `.spark/`
directory. It prints the initial login; signup is disabled by default.

Use `npm run start` to serve the app and `npm run build` to produce its
standalone native executable.

You can also install the core without the generator. The small bookshelf
example is included with it:

```sh
mkdir my-shelf
cd my-shelf
npm init -y
npm install spark-ssr-rust@latest
cp -R node_modules/spark-ssr-rust/examples/html-mode-guide/. .
PORT=4100 npx spark-ssr-rust dev
```

The bookshelf example is a local teaching app with public writes, not
a ready-made production auth configuration.

### Project structure

```text
my-app/
  pages/             # Pages, routes, layouts
  components/        # Reusable HTML
  public/            # Styles, images and other static assets
  seed/              # Initial data (optional)
  schema.sql         # Explicit tables and indexes (optional)
  schema/            # Additional idempotent SQL schema files (optional)
  queries/           # Named SQL reads, writes and request selectors
  jobs/              # Scheduled or triggered SQL jobs
  spark.json         # Runtime configuration
  package.json       # Core dependency and developer commands
  dev.db             # SQLite database created at runtime
  .spark/            # Private runtime state; do not commit
```

Files are not generated when a declaration is added. Developers create the
SQL files they need, give them meaningful names, and connect them to HTML
with a declaration. Spark reads and validates them automatically. A small
query can instead stay directly in the page.

## 2. Write your first page

Try the complete example in [examples/html-mode-guide](../examples/html-mode-guide/README.md).
From the core checkout:

```sh
PORT=4100 ./target/release/spark-ssr-html-rust start examples/html-mode-guide
```

The bookshelf example has a read API, native HTML forms, database validation,
a small component, a detail route, a transaction-bound job, and live updates.

A minimal page can be as simple as:

```html
<h1>My bookshelf</h1>

<template each="book in books">
  <p>{book.title} by {book.author}</p>
</template>

<template if="books.length === 0">
  <p>Your shelf is empty.</p>
</template>

<spark-ssr>
  books = SELECT id, title, author FROM books ORDER BY id
</spark-ssr>
```

The `<spark-ssr>` declaration belongs at the bottom of the HTML. `books` is the
name you choose for the result; `book` is a local name for one element.
SQL results are lists by default. Ending a query with `LIMIT 1` produces one
object (or null), rather than a list.

HTML expressions are pure: scalar comparisons, paths, arithmetic, boolean
operators, ternaries, and fallback expressions. They do not execute arbitrary
JavaScript, call functions, or mutate data.

### Components

Make small, named components instead of large layouts.

```html
<!-- components/book-row.html -->
<article>
  <h3>{book.title}</h3>
  <p>{book.author}</p>
  <template if="book.finished">Finished</template>
  <template else>To read</template>
</article>
```

```html
<template each="book in books" key="book.id">
  <div import="/components/book-row" book="{book}"></div>
</template>
```

Props are explicit. Template fields are escaped by default. Dynamic URL
attributes are safety-checked; don't accept untrusted raw HTML.

## 3. Pages, routes, and persistent navigation

File names determine routes:

| File | Route |
|---|---|
| `pages/index.html` | `/` |
| `pages/about.html` | `/about` |
| `pages/books/[id].html` | `/books/123` |
| `pages/admin/index.html` | `/admin` |

Put shared markup in `pages/_layout.html`. The default slot is where the page
appears. Use ordinary anchors, not JavaScript click handlers.

```html
<!doctype html>
<html lang="en">
  <head>
    <meta charset="utf-8">
    <meta name="viewport" content="width=device-width, initial-scale=1">
    <title>My app</title>
    <link rel="stylesheet" href="/style.css">
  </head>
  <body>
    <nav><a href="/">Home</a><a href="/about">About</a></nav>
    <slot navigate></slot>
  </body>
</html>
```

`navigate` opts the shared layout into fast navigation. Spark swaps the
page content while keeping that layout mounted, including live ticker
connections and shared UI state. Repeated clicks on the current link
do not reload or send another request. Adding or clearing a same-page
anchor stays local, and local sign-in redirects retain the layout when
the destination uses the same layout. No application script is needed.
Direct visits, reloads, Back/Forward, and normal HTML navigation remain
available. Use `<slot></slot>` if you prefer full document navigation.
Native GET and POST forms inside a navigation slot work in place, too.
Use regular buttons, including named submit buttons. A GET form changes the
URL like a link; a POST runs the original server action once and applies the
rendered result, without a document reload. The same SSE connection keeps
live regions current and changes reach other connected pages. No app
JavaScript, timer polling, or new API is needed. For example:

```html
<form method="post" action="/api/like" redirect="/">
  <button name="id" value="{post.id}">Like · {post.likes}</button>
</form>
```

For a standalone page without a shared layout, add `navigate` to a form
(`<form navigate method="post" ...>`). Use `data-spark-reload` on a form or
submit button to opt out. Authentication forms, external targets and
unsupported methods keep native document navigation. When JavaScript is
unavailable, the same markup submits normally. An uncertain POST is never
automatically repeated.

To update persistent menu highlights, declare the active state on a link:

```html
<a
  data-spark-nav-active
  :aria-current="path === '/about' ? 'page' : 'false'"
  href="/about"
>About</a>
```

Style `[aria-current="page"]` in CSS. This declaration is only for the
highlight; slot navigation already prevents repeated current-link loads.

A detail page binds a route parameter directly:

```html
<h1>{book.title}</h1>
<p>{book.author}</p>

<spark-ssr>
  book = SELECT id, title, author FROM books WHERE id = :params.id LIMIT 1
</spark-ssr>
```

A missing record for a route-bound single-row query returns a 404.

## 4. Database and queries

SQLite is the default starter database. The runtime also supports native
PostgreSQL by selecting `"db": "ENV.DATABASE_URL"` and supplying a verified
PostgreSQL connection URL. Remote Postgres requires certificate-verified TLS.
Check SQLite-only features before moving a project between providers.

Explicit table definitions belong in `schema.sql` or the `schema/` directory.
The latter runs in lexical order after the root schema. Write idempotent,
additive SQL; it runs on startup. Use database constraints for validation:

```sql
CREATE TABLE IF NOT EXISTS books (
    id INTEGER PRIMARY KEY,
    title TEXT NOT NULL CHECK(length(trim(title)) BETWEEN 1 AND 120),
    author TEXT NOT NULL,
    finished INTEGER NOT NULL DEFAULT 0 CHECK(finished IN (0, 1))
);
```

For simple tables, Spark can infer schema and generate CRUD routes from
`<spark-ssr table="books" />` and declared forms/seed fields. Explicit SQL
is preferable when a domain requires stronger constraints or indexes.

Separate larger queries into readable files:

```sql
SELECT id, title, author, finished
FROM books
WHERE instr(lower(title || ' ' || author), lower(coalesce(:query.q, ''))) > 0
ORDER BY id DESC
LIMIT 100;
```

```html
<form action="/" method="get">
  <input type="search" name="q" value="{q}" maxlength="120">
  <button>Find books</button>
</form>

<spark-ssr>
  books = ./queries/books.sql
</spark-ssr>
```

Request parameters are bound values, never SQL string interpolation:

| Binding | Source |
|---|---|
| `:query.q` | URL query parameter |
| `:params.id` | Route parameter such as `/books/5` |
| `:body.title` | Submitted form or JSON field |
| `:session.id` | Verified signed-in user identity |
| `:header.name` | Explicitly configured request header |
| `:file.cover` | Authorized uploaded-file URL |

Classic-compatible shorthand such as `:id` resolves the route parameter
first, then the query parameter. Explicit scopes are clearer for new code.
Never treat a submitted user ID as authenticated identity.

The read API expects scalar values; to embed structured JSON use the
`"field:json"` column alias. Keep result sets bounded and index their
filters and sort fields. Use SQL for aggregations, not HTML loops over
unbounded datasets.

## 5. Forms, writes, and validation

Native forms work with or without the browser runtime.

```html
<form method="post" action="/api/books/add">
  <label>Title <input name="title" required maxlength="120"></label>
  <label>Author <input name="author" required maxlength="120"></label>
  <input type="hidden" name="_redirect" value="/">
  <input type="hidden" name="_flash" value="Book added.">
  <button>Add book</button>
</form>

<spark-flash />

<spark-ssr>
  POST /api/books/add -> ./queries/add-book.sql
</spark-ssr>
```

```sql
INSERT INTO books (title, author)
VALUES (trim(:body.title), trim(:body.author));
```

Use the HTML constraints for usability and SQL constraints/guards for server
enforcement. Spark validates form fields, binds values safely, enforces
same-origin writes, and commits the write transaction before emitting a
live change.

For inferred CRUD tables, the engine provides
`GET /api/books`, `POST /api/books`, and single-record endpoints.
HTML forms can use a hidden `_method` value of `PATCH` or `DELETE` when
using those generated routes. Keep anonymous public writes disabled or
carefully constrained in real applications.

## 6. JSON APIs

Expose the same query to both HTML and API clients:

```html
<template each="book in books"><p>{book.title}</p></template>
<spark-ssr>
  GET /api/shelf -> books = ./queries/books.sql
</spark-ssr>
```

The page renders `books`; `/api/shelf?q=hobbit` returns the rows as JSON.
If the declared GET binding is not referenced by the compiled HTML,
the runtime skips that unnecessary SQL read on ordinary page rendering.
The endpoint itself and optional JSON data views remain available.
A guarded or dynamic route retains its guard/record checks.

You can also use endpoint files in `api/` for API-only routes:

```html
<!-- api/featured.html -->
<spark-ssr>
  GET → SELECT id, title FROM books ORDER BY id DESC LIMIT 1
</spark-ssr>
```

Set `"openapi": true` for `/__spark/openapi.json` and the optional typed
client at `/__spark/client.ts`. CORS is disabled by default; opt in only to
exact trusted origins. Rate limiting can be configured by route, method,
table, or role.

## 7. Real-time pages

For a table-backed page, `<spark-ssr table="books" live />` opts into live
updates. For explicit SQL bindings, set `"livePanels": true` in
`spark.json` and mark a stable region:

```html
<ul id="bookshelf" data-spark-live
    data-spark-on="/api/books/add /api/books/toggle">
  <template each="book in books" key="book.id">
    <li data-spark-key="{book.id}">
      <strong data-spark-cell>{book.title}</strong>
      <span data-spark-cell>{book.finished ? 'Finished' : 'To read'}</span>
    </li>
  </template>
</ul>

<spark-ssr live />
<spark-ssr>
  books = ./queries/books.sql
</spark-ssr>
```

The engine emits SSE after a committed change. The browser's framework
runtime shares a connection, fetches the updated page data, and applies
small keyed deltas when possible. An unknown revision falls back to
the full snapshot. Reconnects retrieve current state; this is not a durable
event replay log. Preserve stable IDs and keys, and keep draft inputs outside
the region unless you intend to replace them.

Use `data-spark-on="job:refresh-prices"` for a background job notification.
Omit the filter when you need all relevant changes. No application polling
loop or JavaScript is required. With JS disabled, the initial SSR and
ordinary form navigation still work.

## 8. Background jobs

Use meaningful job names and keep SQL in `jobs/`.

### After a form submission

```html
<spark-ssr job="log-add" on="POST /api/books/add" />
```

```sql
INSERT INTO shelf_events (event) VALUES ('Book added');
```

This job participates in the write transaction. A failure rolls back the
whole action rather than recording a false success. A trigger like
`on="insert:books"` can follow generated CRUD inserts.

### Scheduled

```html
<spark-ssr job="refresh-summary" every="1m" />
```

The engine schedules the query in `jobs/refresh-summary.sql`. Use idempotent
writes so a job can safely run again.

### Reduce public HTML response size

For a public dashboard, enable gzip in `spark.json`:

```json
{
  "compressHtml": true
}
```

Spark compresses successful, anonymous HTML GET responses when the browser
accepts gzip. This also applies to slot navigation and live HTML snapshots.
It leaves authenticated apps, credentialed requests, small HTML documents,
images and SSE connections unchanged. The application still renders exactly
the same HTML; no client code is needed.

### Fetch JSON into SQLite

A routine API integration needs no app script or Rust module. Allowlist the
exact HTTPS origin (replace the example with your real public API):

```json
{
  "db": "sqlite://./dev.db",
  "httpSources": ["https://api.example.com"],
  "livePanels": true
}
```

```html
<spark-ssr job="refresh-products" every="1m"
  fetch="https://api.example.com/products" />
```

```sql
INSERT INTO products (id, name, price)
SELECT
    json_extract(item.value, '$.id'),
    json_extract(item.value, '$.name'),
    json_extract(item.value, '$.price')
FROM temp.spark_job_response, json_each(body, '$.products') AS item
WHERE json_type(item.value, '$.id') = 'integer'
  AND json_type(item.value, '$.name') = 'text'
  AND json_type(item.value, '$.price') IN ('integer', 'real')
ON CONFLICT(id) DO UPDATE SET
    name = excluded.name,
    price = excluded.price;
```

For rotating batches, declare a request selector:

```html
<spark-ssr job="refresh-products" every="10s"
  fetch="https://api.example.com/products/:params.category"
  request="./queries/next-category.sql" />
```

```sql
SELECT slug AS category
FROM categories
WHERE next_check <= unixepoch('now')
ORDER BY next_check
LIMIT 1;
```

A zero-row selector skips the HTTP request. Selected fields bind as
`:params.name`; the engine safely encodes values in the URL. The response
body and request JSON appear as `body` and `request` in
`temp.spark_job_response` during the write transaction. Update your queue
cursor in the same SQL transaction so batches advance only after success.

The runtime fetches outside the DB lock, applies bounded retries and
exponential backoff, rejects unlisted origins/redirects, and retains the
last committed data on failure. HTTP job responses are limited to 8 MiB
and scheduled no faster than two seconds. This feature is currently
SQLite-only; loopback HTTP is permitted for local fixtures. Use specific
public URLs, not a generic user-controlled fetch service.

For a per-item HTTP 404 or 410, optionally declare
`on-missing="./jobs/defer-item.sql"` after the request attribute. The
handler receives the original request and a synthetic body such as
`{"status":404}` in the same temporary SQL table. Record a retry time
or advance the affected queue item; this does not run the ordinary
success job or publish a new observation. Other failures, including 429,
retain exponential backoff.

For private staging jobs, opt into a publication marker such as
`notify="SELECT revision FROM publication"`. The query returns one scalar.
Increment it in the same transaction when public data changes; otherwise
no redundant SSE notification/cache invalidation occurs. `notify="SELECT 0"`
is appropriate only for jobs that update a private inbox whose separate
publication job will notify the UI.

## 9. Sign-in, uploads, and advanced browser features

The generated starter configures local authentication. For your own app,
choose guarded mode (public pages plus protected routes) or private mode
(all pages protected by default). Supply a strong, persistent session secret;
enable signup only when intended. Example protected page:

```html
<spark-ssr guard="session" redirect="/login" />

<p>Welcome, {session.email}</p>

<spark-ssr>
  documents = SELECT id, title FROM documents WHERE user_id = :session.id
</spark-ssr>
```

Generated APIs with a `user_id` owner column are scoped to the verified user.
For custom SQL actions, explicitly enforce ownership. Never store private
data behind only a browser-side condition.

Uploads use multipart forms and transactional storage. SQLite stores file
bytes in the database by default; `/uploads/<id>` is a virtual route rather
than a physical uploads folder. Authorize public/shared uploads explicitly,
and for downloads of opaque attachments use the configured attachments
policy. Review the [core reference](REFERENCE.md#data-auth-and-api) for the
exact upload ACL schema and storage settings before shipping a file-sharing
app.

Other optional browser runtime capabilities:

- `browserStreams`: declarative public WebSocket price streams, separate
  from database SSE.
- `browserActions: true`: copy links, export SVG cards as PNG, and verify
  signed receipt chains with downloadable checkpoints.
- `browserNotifications`: a SQL-sourced notification list and opt-in Web Push
  on HTTPS or localhost, with browser permission. Real-device
  HTTPS delivery is still awaiting its own parity test.
- Framework-managed theme/shared state: `data-spark-state`, reactive
  attributes and explicit persistence.

### Countdown to a deadline

Use an ordinary `time` element with an absolute Unix timestamp in
milliseconds. Its server-rendered text remains the fallback when JavaScript
is disabled. Spark displays remaining hours, minutes and seconds, then
`Expired` at the deadline; the attribute `data-spark-countdown-state` is
`running` or `expired` for optional styling.

```html
<time
  datetime="{event.deadline_iso}"
  data-spark-countdown="{event.deadline_ms}"
  data-spark-countdown-format="units"
>
  {event.deadline_label}
</time>
```

Omit the format attribute for HH:MM:SS; use `units` for explicit
hours, minutes and seconds (for example, 2h 05m 08s). On the same
page, a companion time element with
`data-spark-countdown-local="{event.deadline_ms}"` displays the deadline
in the browser's local date and time. Retain an absolute UTC fallback.

The browser recomputes from the absolute deadline, does not poll the server,
and automatically handles live panel updates, navigation and background tabs.
The countdown is display-only; authoritative expiration and eligibility
must still be enforced on the server.

### Same-origin images for canvas exports

When a remote image provider does not allow browser canvas access, declare a
named image source in `spark.json`:

```json
{
  "imageSources": {
    "logos": "https://images.example.com/logos/:key.png"
  }
}
```

Reference it from ordinary HTML with `<img src="/__spark/image/logos/123" alt="">`,
or set `data-spark-export-image="/__spark/image/logos/123"` on the SVG image
used for a download. The key is limited to letters, digits, hyphens and
underscores. The URL template fixes the HTTPS host and path; it must not point
at a private service. Spark does not forward browser credentials or follow
redirects. It checks and converts bounded raster images to PNG, caches them
for one hour, and performs the fetch outside the database lock. Missing
logos should retain a visible text fallback.

See the [reference](REFERENCE.md#public-browser-streams-optional) for exact
configuration. A browser cannot subscribe to SSE, WebSockets, or push
notifications with JavaScript disabled. Spark provides the browser code.

## 10. A real-world pattern: live market dashboards

A live market dashboard uses the same HTML/SQL pattern rather than special application
JavaScript:

- A shared layout holds the navigation and live price ticker.
- Components render the ticker, market rows, wave charts and forecast cards.
- SQL files select markets, compute summaries, filter data and generate
  chart geometry.
- Scheduled HTTP jobs select bounded market/pool batches, fetch data,
  and stage the response in SQL inbox tables.
- A separate optional native domain worker validates public market quotes,
  executes the existing prediction model, and signs immutable receipts.
  That specialized crypto/scoring logic is not required for normal Spark apps.
- SSE publishes committed updates to a display that stays mounted during
  navigation.
- A generic HTML receipt-verification control checks signed data locally:

```html
<section data-spark-verify-chain="/api/receipts">
  <textarea data-spark-chain-pin aria-label="Previous checkpoint"></textarea>
  <button type="button" data-spark-chain-verify>Verify history</button>
  <p role="status" data-spark-chain-status></p>
  <div data-spark-chain-result hidden>
    <textarea readonly aria-label="Verified checkpoint" data-spark-chain-checkpoint></textarea>
    <button type="button" data-spark-chain-download>Download checkpoint</button>
  </div>
</section>
```

Enable `"browserActions": true` and implement the documented
[version-1 signed receipt endpoint](REFERENCE.md#verify-a-signed-receipt-chain).
The browser verifies Ed25519 locally. A saved trusted checkpoint detects
changes to the key, chain or length. Without one, verification establishes
internal consistency rather than independently proving publication time.
Use trusted HTTPS or retain the standalone verifier and checkpoint
outside the site.

## 11. Use Rust modules when needed

A custom Rust module is a file in `modules/` that registers server hooks.
No extra npm package, Cargo manifest, or launcher is needed.

### Add a module to your own app

Create `modules/greeting.rs`:

```rust
use spark::{NativeRegistry, Result, json};

pub fn register(registry: &mut NativeRegistry) -> Result<()> {
    registry.add_source("greeting", |_| {
        Ok(json!({ "message": "Hello from Rust!" }))
    })
}
```

Register it in `spark.json` (keep the other settings):

```json
{
  "modules": ["greeting"]
}
```

Each name maps to a file in `modules/` without the `.rs` extension.
Use letters, numbers and underscores; start with a letter. Each file
exports one `register` function, which can register multiple hooks.

Use the registered source in `pages/index.html`:

```html
<h1>{greeting.message}</h1>

<spark-ssr>
  greeting = rust:greeting
</spark-ssr>
```

Run the usual app commands:

```sh
npm run dev
npm run build
```

Spark downloads its matching, checksum-verified compiler SDK the first time
you use a module. It keeps the compiler in a private cache and compiles only
the application code against the prebuilt engine. There is no Rust or Cargo
installation, no Cargo manifest, and no system development toolchain required.
Save a module file and the normal dev command picks up changes automatically.
Plain HTML/SQL apps never download the SDK. The bundled `dist-spark-ssr`
executable runs without Cargo, Rust or Node.

Register only Rust code you trust: modules run as part of your server.

### Run an independent background worker

Use a worker for a persistent queue consumer, collector or other long-running
task. Unlike a transactional job, it owns its own connections and process.
A web request or development reload never interrupts it.

Create `modules/collector.rs`:

```rust
use spark::{NativeRegistry, Result, WorkerContext};
use std::time::Duration;

pub fn register(registry: &mut NativeRegistry) -> Result<()> {
    registry.add_worker("collector", collect)
}

fn collect(context: &WorkerContext) -> Result<()> {
    while !context.is_stopping() {
        // Consume queued work or fetch data using your own connection.
        if !context.wait(Duration::from_secs(5)) {
            break;
        }
    }
    Ok(())
}
```

Register `"collector"` in the existing `modules` array. Run it separately
from the web process:

```sh
bunx spark-ssr-rust worker collector
# Or: npx spark-ssr-rust worker collector
```

There is no additional configuration or compiler installation. Each worker
name can run once per app root. Use `worker --list` to list registered workers.
For production, start the same named worker under your process supervisor,
or run `./dist-spark-ssr worker collector` with the bundled executable.
Normal dev, start and build commands do not start workers implicitly. This
prevents duplicate consumers and accidental writes during static builds.

`context.root()` locates the app, `context.args()` receives optional arguments
after `--`, and `context.wait(duration)` wakes on SIGINT or SIGTERM. Keep
network operations bounded, finish active transactions and return promptly
when stopping. Worker code changes take effect when that worker is restarted,
without restarting the web server or other workers.

Use the version-matched `spark::worker::{rusqlite, serde_json, ureq, rustls,
ring, base64, url}` libraries for native integrations. Arbitrary Cargo
dependencies are not supported by the install-free compiler SDK.
Use SQLite WAL or an independent database for shared state, and publish
changes through a web-side revision job when live panels need to refresh.

### Run the existing native example

For advanced integrations, the source repository also includes a direct
Rust launcher at [examples/native_extension.rs](https://github.com/wilkinnovo/spark-ssr-rust/blob/main/examples/native_extension.rs).

### Available server hooks

| Hook | Registration | HTML or configuration |
| --- | --- | --- |
| Data source | `add_source` | `data = rust:name` |
| Database source | `add_db_source` | `data = rust:name` |
| Transactional action | `add_db_action` | `POST /api/save -> rust:name` |
| Transactional job | `add_db_job` | `<spark-ssr job="name" every="1m" />` |
| Independent worker | `add_worker` | `spark-ssr-rust worker name` |
| Middleware | `add_middleware` | `"middleware": "rust:name"` in spark.json |

Use the database-aware hooks for portability between SQLite and PostgreSQL.
Bind values as parameters; do not concatenate request input into SQL.
Keep private routes guarded. Only trusted code registered at startup can run.

See the [engine reference](REFERENCE.md#data-auth-and-api) for the backend
contracts. If you need arbitrary Node or Bun packages, use the classic
Spark SSR engine instead.

## 12. Performance and production

Start small: use indexed, parameterized SQL, return only the rows and columns
a page needs, make focused components, keep layouts mounted, and subscribe
only to relevant live changes.

On public non-auth pages, opt into a bounded response/binding snapshot cache
for deliberately cacheable data:

```html
<spark-ssr cache="10">
  books = ./queries/books.sql
</spark-ssr>
```

The cache is invalidated after committed writes. It does not cache
authenticated data or form errors; TTL and use of staged publication need
to match the freshness your application promises. Do not use TTL to disguise
stale prices. External writes that bypass Spark need an explicit publication
strategy such as a mirror/revision job.

See [benchmarks](../benchmarks/README.md) for reproducible measurements.
Benchmark your actual workload; native compilation alone is not proof that
every route or data access pattern is faster.

### Development and deployment

```sh
# See inferred and actual schema differences.
npx spark-ssr-rust db diff
# Apply additive inferred changes.
npx spark-ssr-rust db push
# Normal development.
PORT=4100 npx spark-ssr-rust dev
# Start production locally.
PORT=4100 npx spark-ssr-rust start
# Build a portable native executable.
npx spark-ssr-rust build --bundle
```

A normal database push is additive, not destructive. Forced reconciliation is
an explicit tool with stricter migration checks; back up data and test changes
on a copy first.

Copy the portable native executable into its own deployment directory;
the engine extracts bundled app assets and preserves its SQLite database.
Existing database files and private credentials are not packaged. Provision
data separately and retain database, session secret, VAPID state, signing keys
and other private runtime files across releases. Back them up securely.

The server binds to loopback by default. For trusted LAN testing,
configure `lanHost` with your computer's private IP and restrict access
to the trusted subnet. Plain HTTP does not protect credentials. For public
deployment, use a trusted HTTPS reverse proxy and configure `externalOrigin`
to the exact public HTTPS origin. Do not combine it with `lanHost`.
The production package does not need the Bun or Node runtime.

### Verified spot order flow for native assets

When `browserOrderFlow` is enabled, `data-spark-market-contracts` accepts
exact chain-and-contract identities. For native assets without a contract, a
trusted application may also declare a verified venue asset identity, such as
`spot:usd:BTC:bitcoin` or `spot:usdt:SOL:solana`. The last segment is the
exchange asset name, lowercased with non-alphanumeric characters removed.
The runtime only matches identities present in the exchange currency directory
and an active USD or USDT product listing, and retains the live quote price
check. A trusted major-market catalog can propose an exact normalized name
and unique symbol keyed by stable asset ID. Keep aliases for differing names
in a developer-reviewed mapping. Exact chain contracts take precedence;
never derive name identities from user input, ambiguous symbols or DEX tickers.
Single-letter exchange symbols are supported. Bitfinex also accepts
`spot:bitfinex:LEO:unussedleo` identities, checked against the cached public
spot pair and currency catalog. Hyperliquid uses exact `hypercore:<tokenId>`
or `hyperevm:<contract>` identities (never freely chosen token names), and
subscribes only to verified USDC spot pair IDs. No perpetual contracts
participate. USD and USDC amounts are converted to USDT using fresh
exchange quotes before aggregation. Pressure uses the shared observed
time window across venues; depth uses their current top five levels.
When conversion or a book goes stale,
that venue is omitted. DEX contracts still require exact identity matching.

For loading placeholders, use `data-spark-stream-loading` and
`data-spark-stream-empty` on ticker elements. Both are controlled with the
native hidden attribute; initial loading ends on the first exchange tick or
a bounded timeout. For order-flow cards, optional
`data-spark-market-pressure-loading` and `data-spark-market-depth-loading`
placeholders replace their respective waiting captions for up to 8 seconds.
Use CSS and respect reduced-motion preferences. Real snapshot data remains
the fallback after the timeout; no synthetic trades are generated.


### Connection recovery

Every live page uses one SSE connection. The runtime automatically reconnects
after an offline/online transition or a silent connection after device sleep.
A transport pulse is not a data change and does not trigger a snapshot request.

To show connection health, declare a status element:

```html
<span data-spark-connection role="status">Connecting</span>
```

The runtime sets its text and `data-spark-connection-state` on the element
and document root: `live`, `offline`, `reconnecting`, or `waiting`.
Style those states without replacing the page or moving interactive controls.

Public WebSocket rows can supply a collector snapshot time in milliseconds
with `data-spark-stream-snapshot-time`. The runtime drops disconnected or
expired exchange ticks, falls back to the server-rendered quote, and marks
the row state as `live`, `snapshot`, or `delayed`. Heartbeats are not quotes.
