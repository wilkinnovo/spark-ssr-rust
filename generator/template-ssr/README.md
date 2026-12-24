# Spark Blog · Rust HTML SSR

A database-backed Spark SSR starter modeled on the SSR + database option of
create-spark-html-app. The generator depends on the separate **spark-ssr-rust**
native core package.

## Run

```sh
bun install
bun run dev
```

npm install and npm run dev work too. After installing the core dependency,
`./spark-ssr dev` launches the native server without a JS runtime.

Open http://localhost:3000. Sign in at /login using the local author account
printed by the generator. The default is author@example.invalid; its randomly
generated password is in .spark/admin-password, ignored by Git. Public signup
is disabled. The engine creates the account once from environment variables,
not a fixed sample password stored in the app.

- Public blog: /, /about, /blog/:slug (unpublished posts return 404 to guests).
- Admin: /admin, owner-scoped CRUD using native HTML forms and a live todo list.
- Background job: jobs/notify-author.sql logs each new post, no real mail.
- Database: inferred from HTML declarations and seeded with real sample rows.
- Components, theme state, and layout-preserving navigation exercise optional
  framework-owned enhancements without app-authored JavaScript.
- OpenAPI and typed client: /__spark/openapi.json and /__spark/client.ts.

## Organize growing apps

The starter does not require any custom JavaScript or Rust modules.
Keep reusable UI in `components/`, SQL jobs in `jobs/`, and optional long
queries and form actions in `queries/`. Larger database definitions can
use numbered `schema/*.sql` files, executed in lexical order after any
root `schema.sql`. They must be safe to run at each startup.

## Package scripts

```sh
bun run dev
bun run db diff
bun run db push
bun run start
bun run build
```

Build creates a self-contained `dist-spark-ssr` executable with app templates
and public assets, not your database or local secret files. Deploy it in an
empty directory, supply SESSION_SECRET (at least 32 bytes),
SPARK_ADMIN_EMAIL and SPARK_ADMIN_PASSWORD (at least 16 bytes) in the
environment, then run it directly. Set these before first startup, since
bootstrap provisions the first account only once. For production HTTPS,
configure externalOrigin and a trusted reverse proxy; the listener stays local.

The starter defaults to SQLite. The core supports native PostgreSQL and
can be configured with `"db":"ENV.DATABASE_URL"` using a PostgreSQL URL.

The native beta targets Linux x64 with glibc and OpenSSL 3.

For the full HTML Mode developer guide, open
`node_modules/spark-ssr-rust/docs/HTML-MODE.md` after installing dependencies.
The core also includes a small bookshelf example and its benchmark report.
