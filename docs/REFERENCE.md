# Native engine reference

## HTML mode feature contract

The runtime is HTML-first: use ordinary links and forms, SQL and Markdown
sources, table declarations, components, layouts, and optional framework-owned
enhancements. The app never needs to write JavaScript. It does **not** execute
legacy page/module JavaScript. Computation that was previously implemented in
a JS module can be expressed as SQL, an allowlisted JSON source, a pure
template expression or an optional compiled Rust callback.

### Templates and live state

- Pure expressions support paths, scalar comparisons, boolean operators,
  arithmetic, concatenation, ternary and coalescing; no calls or eval.
- Use native `<form method="post" action="/api/posts">` with input validation
  and `redirect`/`flash`. `<spark-search for="posts"/>` and
  `<spark-pager for="posts"/>` produce standard HTML controls.
- `<spark-ssr table="posts" live />` enables SSE snapshot reconciliation.
  For explicit keyed regions use `data-spark-live`, `data-spark-key` and
  `data-spark-cell` to get smaller row/cell deltas.
- `<slot navigate></slot>` preserves shared layouts across link navigation and native GET/POST form actions; `<form navigate>` opts a standalone HTML page in, and `data-spark-reload` opts a form or submit button out;
  the browser's standard full navigation remains available.
- Optional form/shared state uses `data-spark-state='{"draft":""}'`,
  `bind:value="state.draft"`, `data-spark-text="state.draft"`,
  `data-spark-set='{"view":"list"}'`, `data-spark-toggle="dark"`, and
  `data-spark-persist="dark"` for explicit local persistence. Dynamic
  attributes can use pure state expressions, such as
  `:disabled="!state.draft"`. No app script is required.
  For paint-sensitive state such as a theme, declare its default and
  persistence on the root `<html>` element. The framework loads the same
  state runtime before styles; the body and controls hydrate afterward.
  For consent-dependent persistence, declare
  `data-spark-persist-when='{"tickerPaused":"state.cookieChoice === \'functional\'"}'`.
  Denied fields retain session state but are never saved; previously stored
  values are removed when consent is withdrawn.
- Components support scalar and object props, projected slots, and local
  scoped CSS. A quoted empty prop is an empty string, while a bare prop is
  boolean true; no placeholder sentinel is needed. Their styles are emitted into a framework-generated CSS asset.
- Static assets can be served from public/ or alongside pages. Opt-in
  `images: {"widths":[320,640,1280]}` generates WebP and srcset, and
  `fonts: [{"family":"Inter","src":"/fonts/inter.woff2"}]` produces font
  preload, fallback, and CSS-variable declarations.

### Data, auth, and API

- A declared relation such as `each="comment in post.comments"` infers
  a child table and attaches only the resolved parent's matching rows.
- Public, non-auth bindings can opt into `cache="60"`. The bounded cache
  is invalidated after committed writes; authenticated data is never cached.
- Keep long, read-only SQL bindings in app-local files:
  `<spark-ssr>markets = ./queries/market-listings.sql</spark-ssr>`.
  Long form writes can use `POST /api/products/add -> ./queries/add-product.sql`,
  and GET endpoints can use `GET /api/products -> products = ./queries/products.sql`.
  The same parameter binding, guard, and read/write validation apply. The queries folder
  is watched in development and included in portable builds.
- A JSON HTTP source can bind URL path/query fields after declaring its
  exact origin in `httpSources`; credentials, arbitrary origins, redirects,
  and traversal values are not accepted.
- Passwords are Argon2id-hashed. Own-profile access, DB-verified admin roles,
  scoped rows, role/source guards, magic links, and native identity providers
  are supported. Set `auth.signup:true` only if public account creation is
  desired. The provider can create a local account only when signup and
  `auth.providerSignup:true` are both configured.
- Choose explicit native Rust sources/actions/jobs, including
  `NativeRegistry::add_db_source`, `add_db_action`, and `add_db_job` for
  the same database transaction interface on SQLite and PostgreSQL. A custom
  API file can contain `GET → rust:registered_source` or
  `POST → rust:registered_action`. The registry also provides native
  middleware and verified identity callbacks. Use `add_worker` and the
  `worker <name> [root] [-- args...]` command for long-running native tasks.
  Each named worker holds an app-local singleton lock, opens its own
  connections, and receives a cooperative SIGINT/SIGTERM shutdown signal
  through `WorkerContext`. Web server reloads do not start or stop workers.
- Configured uploads use transactional storage. Multiple distinct field
  names work in native multipart forms; named URL metadata is available via
  `:file.cover`, `:file.field_cover_original`, or `:body.cover`.
  With `uploads.allowPublic:true`, an authenticated uploader can explicitly
  choose `visibility=public`. Unknown opaque types require
  `uploads.attachments:true` and are forced downloads, never rendered as
  active same-origin HTML. With `uploads.allowShared:true`, server-owned SQL
  can grant a particular authenticated recipient access to an opaque upload
  through `__spark_upload_acl(upload_id,user_id)`. This is opt-in and does
  not make uploads publicly accessible; use a transaction/trigger for grants
  and revocation alongside the app record.
- Mail is delivered from a transactional outbox using explicit SMTP or
  an HTTPS webhook configuration, with bounded retries. Loopback is
  permitted for local test fixtures; there are no automatic real sends.
- API mode: `spark-ssr-rust start --api .`; hybrid mode: `--api --html`
  or `"api":"hybrid"`. OpenAPI and an optional typed client are exposed at
  `/__spark/openapi.json` and `/__spark/client.ts`. CORS is off unless
  opted in for noncredentialed JSON API use. Rate rules can be global,
  method, role, table, inline or route-specific.

### Tooling and deployment

```sh
npx spark-ssr-rust db diff .
npx spark-ssr-rust db push .
npx spark-ssr-rust db push --force .    # explicit inferred schema reconciliation
npx spark-ssr-rust build .              # static export, dist-html/
npx spark-ssr-rust build --bundle .      # single portable executable, dist-spark-ssr
npx spark-ssr-rust dev .                 # source reload and local /__spark/plan
```

Normal push does not remove or retype columns. Forced reconciliation is
transactional and refuses unsafe SQLite rebuilds, lossy conversions and
authored schema.sql migrations. Always test migrations against a backup
before running them on production data.

Copy the bundled executable into an empty deployment directory and run it.
The packaged templates/assets are extracted once into a private
content-addressed app folder; the SQLite file persists there. Existing
database files and credential seeds are not packaged. For deployable auth
apps, supply credentials in the environment and provision accounts separately.
For a native Rust extension launcher, use the same public bundle/root APIs.

Use `"imageOrigins": ["https://images.example.com"]` to permit image requests
to specific HTTPS origins. Without it, only same-origin images are allowed.
Other content-security directives remain unchanged.

The listener deliberately defaults to loopback. For trusted local network
testing, set `"lanHost": "192.168.1.10"` to the computer's private IPv4
address (use its actual address). The runtime keeps localhost available and
accepts that LAN host; restrict the firewall to your subnet. LAN HTTP is not
encrypted and is not suitable for public deployment or sensitive sign-in.
Do not combine this option with `externalOrigin`.

Put a trusted local HTTPS
reverse proxy in front of it and set `"externalOrigin":"https://your-host"`
when serving through that proxy. Forward the configured Host header; the
runtime will use Secure session/flash cookies, strict same-origin writes and
HSTS. It never trusts unsolicited client proxy headers. This is a deployment
contract, not a public server configured by the current work.

### Testing the port

See [the compatibility summary](../README.md#spark-primitives-and-compatibility) for verification and deliberate boundaries.
The reference comparison is against Spark SSR 1.8.0 (`88b1e90`). The original
120 SSR, 34 security and 3 schema/seed reference cases pass in Bun. The
Rust candidate has its own real HTTP, database, browser, native extension,
portable build and same-source differential fixtures.

### Public browser streams (optional)

`browserStreams` config is an array of at most four public WebSocket
endpoints with a JSON subscription. A literal
`{"$symbols":{"suffix":"-USD"}}` inside the subscription substitutes the
declared visible symbol keys. Configure `match`, `key`, `stripSuffix`,
`price`, `open`, `time`, `timeFormat` and `quote`. HTML rows declare
`data-spark-stream-key`, `data-spark-stream-baseline`,
`data-spark-stream-fallback-price`, and `data-spark-stream-fallback-change`;
text sinks use `data-spark-stream-price`, `data-spark-stream-change` and
`data-spark-stream-status`. The framework validates numeric ticks, bounds
deviation, expires stale ticks, reconnects, and never inserts remote markup.
WebSocket connections are browser-side, separate from server SSE and
database writes. The optional config is public, not a place for secrets.

Reference rates (`referenceRates`) and `convertWith` optionally convert
quotes; without a fresh, near-par reference, USDT stays labeled approximate.
A fixed-symbol `channel` may declare acknowledgement and message ID paths,
heartbeat behavior, absolute-change and received-time mappings. Both
marquee copies consume the same stream state without additional sockets.

### Browser order-flow projections

Opt in with `"browserOrderFlow": true` to use the public Coinbase and Binance
spot directories and feeds. The browser matches contract identities against
each directory before subscribing, validates the displayed market price,
and keeps bounded trade totals and order books in memory. Declare
`data-spark-market-contracts` (JSON array of chain:address identities),
`data-spark-market-reference`, and optional signed entry/quote metadata on
a market row. Standard `data-spark-market-*` display markers receive live
prices, gain, risk-neutral distance to the fixed target, and top-five
liquidity. No application JavaScript is required. Unmatched markets and
stale or unavailable feeds never manufacture a quote or order book.

### Declarative document actions

Enable `"browserActions": true` for controls such as
`<button data-spark-copy>Copy link</button>` and
`<button data-spark-download-svg="card" data-spark-filename="card.png">Download</button>`.
The framework copies the current URL, or converts a self-contained named SVG
into a PNG download. `data-spark-share-svg="card"` uses the browser share
sheet where supported. These optional actions run only after the visitor
clicks the control; no application script or remote render service is needed.

Use `data-spark-copy-text="value"` to copy literal text.
For an animated SVG replay, use `data-spark-download-gif="card"` and
`data-spark-filename="card.gif"`. Give the SVG a width and height,
`data-spark-gif-start` and `data-spark-gif-end` pixel bounds, and mark the
existing trace and final result with `data-spark-gif-trace` and
`data-spark-gif-result`. Spark reveals the supplied geometry in the browser;
it does not generate new data. The maximum card size is 1200 × 800.

Use `spark_price(value)` in SQLite for optional compact USD display labels,
not for calculations. `data-spark-local-time` and
`data-spark-local-title` format an absolute timestamp in the visitor's
local timezone. The underlying values stay unchanged.

For SQLite read bindings, explicitly alias JSON text columns with a
`:json` suffix, for example `SELECT json_group_array(value) AS "items:json"`.
The renderer exposes a typed `items` array/object. Ordinary SQL text remains
text, and malformed opted-in JSON is rejected.

### Declarative browser notifications

An HTML-mode public app can opt into a notification inbox with
`"browserNotifications": true`. Mark the persistent inbox using
`data-spark-notices="app-name"`, declare alert rows with
`data-spark-alert-id`, `data-token`, `data-title`, `data-body`, and a local
`href`, and keep the list in a normal `data-spark-live` region. The
framework runtime handles unread IDs, toast queues, filters, cleared alerts,
and per-token subscriptions. User preferences stay in browser storage.

Enable closed-tab delivery by configuring an explicit public SQL feed:

```json
{
  "browserNotifications": {
    "name": "Example",
    "events": "./queries/notification-events.sql",
    "subject": "https://example.com/contact",
    "icon": "/notification.png"
  }
}
```

The read-only SQLite query returns public `id`, `token`, `at_ms` (UTC epoch
milliseconds), `title`, `body`, and local `href` columns. Browser push
requires HTTPS or localhost, a browser that supports Web Push, and explicit
permission. The service worker does not intercept page requests. The engine
creates its own private subscription/VAPID store at
`.spark/browser-push.db`; retain that file across deployments and never
serve or include it in a public bundle. Delivery is authenticated and
encrypted, restricts endpoints to supported browser push services, and
does not reuse subscriptions from another application. This feature is
currently limited to public SQLite apps.

### Publishing staged SQL jobs

A scheduled SQLite job can opt into a publication marker:

```html
<spark-ssr job="rank-refresh" every="500ms" notify="SELECT revision FROM rank_publication" />
```

The read-only, parameterless query must return one scalar row. Spark compares
it before and after the job, in the same transaction, and invalidates public
cache entries and emits SSE only after a committed marker change. Use this
only for jobs with private staging writes; increment the marker in the same
transaction whenever any application-visible data changes. Ordinary jobs
still invalidate and emit on committed writes without an extra declaration.
Public pages with an explicit cache lifetime also reuse their expanded HTML
within the same binding snapshot. Form errors, flash messages, authenticated
data, and stale generations are never reused.

Export-only SVG features are optional, and evaluated only after the download
or share control is clicked. A `g` with `data-spark-qr-url`,
`data-spark-qr-x`, `data-spark-qr-y` and `data-spark-qr-size` draws an
ordinary QR code centered at that coordinate. The bundled MIT-licensed
qrcode-generator encoder (Kazuhiko Arase) runs locally, with no external
QR service. An SVG `image` with `data-spark-export-image` and numeric
x/y/width/height can draw a raster logo over the exported PNG, optionally
with `data-spark-export-shape="circle"`. The browser requires anonymous CORS
and the configured image-origin CSP; unavailable images keep the original
SVG fallback. No remote SVG image markup is embedded in the exported card.

## Default rendering performance

HTML templates compile once per app generation. Common text and field
interpolations precompile expressions and reuse their source offsets, rather
than scanning each repeated row again. Component default props and their
style/script-free HTML are prepared once at startup. Dynamic attributes and
URL interpolation still use the existing escaping and URL checks. No new
configuration or cache attribute is required for this optimization.

External SQL validation names the query file and binding; template compiler
errors name the page. For complex queries, keep SQL in `queries/` and
background work in `jobs/`. Developers still author the SQL; the engine
handles parameter binding, transactions, scheduling and live notifications.

### Scheduled JSON ingestion (SQLite)

Keep a live local database up to date without writing a JavaScript server or
custom Rust integration. List each exact HTTPS origin in `spark.json`:

```json
{"httpSources": ["https://api.example.com"]}
```

Declare the recurring fetch at the bottom of a page:

```html
<spark-ssr job="refresh-products" every="1m"
  fetch="https://api.example.com/products" />
```

Create `jobs/refresh-products.sql`:

```sql
INSERT INTO products (id, name, price)
SELECT
  json_extract(item.value, '$.id'),
  json_extract(item.value, '$.name'),
  json_extract(item.value, '$.price')
FROM temp.spark_job_response, json_each(body, '$.products') item
WHERE json_type(item.value, '$.id') = 'integer'
ON CONFLICT(id) DO UPDATE SET
  name = excluded.name,
  price = excluded.price;
```

Dynamic batches can also declare `request="./queries/next-batch.sql"`
with a SELECT returning zero or one row. Fields bind to
`:params.name` in the URL; a zero-row result skips the request.
The temporary table exposes the response JSON as `body` and selected
request parameters as `request` (JSON). It exists only inside the scheduled
write transaction. Network requests run outside the database lock, and errors
preserve the previous committed snapshot. Job fetches are uncached, limited to
8 MiB, with a minimum 2-second interval and exponential failure backoff.
Redirects and unlisted origins are denied. Use ordinary live panels and SSE
to render the committed result. HTTP jobs are currently SQLite-only.

### Verify a signed receipt chain

With `"browserActions": true`, any HTML app can verify a signed JSON audit
log, including a saved checkpoint, without writing JavaScript:

```html
<section data-spark-verify-chain="/api/receipts">
  <label for="previous">Previous checkpoint (optional)</label>
  <textarea id="previous" data-spark-chain-pin></textarea>
  <button type="button" data-spark-chain-verify>Verify history</button>
  <p role="status" data-spark-chain-status></p>
  <div data-spark-chain-result hidden>
    <textarea readonly aria-label="Checkpoint" data-spark-chain-checkpoint></textarea>
    <button type="button" data-spark-chain-download>Download checkpoint</button>
  </div>
</section>
```

The same-origin endpoint accepts `?after=0`, then the last verified sequence
number. It returns `{publicKey,head:{seq,signature},entries:[{payload,signature}]}`,
with at most 100 entries per page. Public keys are base64 Ed25519 SPKI,
signatures are base64, and each **exact UTF-8 payload string** is signed; its
parsed version-1 JSON has `seq` (starting at 1) and `previous` (null for the
first entry, otherwise the preceding signature). Optional `imported` and
`kind: "Correction"` fields are counted in the status. The client pins the
initial head while fetching, rejects gaps, changed keys, mismatched
checkpoints and invalid signatures, and does not treat growing history as
an error. The saved checkpoint is `{publicKey,seq,signature}`. Use a
`select[data-spark-chain-source]` containing only same-origin endpoint URL
options to switch independent chains.

The engine lazy-loads Web Crypto Ed25519 or the bundled strict MIT-licensed
Ed25519 implementation for LAN HTTP. Verification is client-side, never a
server's "verified" flag. HTTP does not authenticate downloaded verifier
code; use HTTPS or a separately retained standalone verifier from
`/__spark/verify-chain.js` (save as .mjs; Node 22+). A first verification
establishes internal consistency, not independent publication time or price
accuracy. Keep trusted checkpoints outside the site. No credentials, keys,
or checkpoint contents are transmitted to the receipt endpoint.
