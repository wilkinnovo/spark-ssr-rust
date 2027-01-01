# Changelog

## create-spark-ssr-rust-app 0.1.0-beta.5 (2027-01-01)

- Pin Spark SSR Rust 0.1.0-beta.6 with reload-free native form actions.

## spark-ssr-rust 0.1.0-beta.6 (2027-01-01)

- Submit regular GET and POST HTML forms in place inside a navigation slot.
- Keep the SSE connection mounted and broadcast server-side action changes as before.
- Opt standalone pages in with a form navigate attribute; retain native HTML fallback.
- Preserve form validation, focus and scroll; never automatically retry an uncertain POST.

## create-spark-ssr-rust-app 0.1.0-beta.4 (2027-01-01)

- Pin the published Spark SSR Rust 0.1.0-beta.5 in both templates.
- Publish via GitHub Trusted Publishing without a long-lived npm token.

## spark-ssr-rust 0.1.0-beta.5 (2027-01-01)

- Register independent long-running Rust workers with the standard module API.
- Run named workers without starting a web listener or taking its database lock.
- Stop workers cooperatively on SIGINT or SIGTERM and prevent duplicate instances.
- Expose version-matched native database, HTTP, JSON and cryptography libraries without Cargo.
- Verify worker isolation across web reloads and portable deployment.

## create-spark-ssr-rust-app 0.1.0-beta.3 (2027-01-01)

- Pin Spark SSR Rust 0.1.0-beta.4 for both starter templates.
- Document automatic module compilation without a system Rust or Cargo install.

## spark-ssr-rust 0.1.0-beta.4 (2027-01-01)

- Compile registered Rust modules with an on-demand, version-matched compiler SDK.
- No Cargo, Rust installation, development packages or application build configuration.
- Reuse compiled modules during ordinary development and keep plain HTML/SQL apps lightweight.

## spark-ssr-rust 0.1.0-beta.3 (2027-01-01)

- Add compact SQLite price labels and browser-local timestamps.
- Add opt-in animated SVG replay downloads and literal text copying.
- Preserve navigation and live-panel behavior, improve component parsing and share immutable asset buffers.
- Keep application-specific logic outside the universal engine through native modules or independent workers.
- Cover the display features and native module workflow in release verification.

## create-spark-ssr-rust-app 0.1.0-beta.2 (2027-01-01)

- Pin Spark SSR Rust 0.1.0-beta.2 for new demo and bare apps.
- Document the file-and-register workflow for custom Rust modules.

## spark-ssr-rust 0.1.0-beta.2 (2027-01-01)

- Register app Rust modules with a file in `modules/` and its name in `spark.json`.
- Build, reload and bundle custom modules automatically using the normal Spark commands.
- Include matching Rust source and lockfile in the npm package; deployed executables need no compiler.
- Add packed-install native module verification and update the Spark-prerendered documentation.

## create-spark-ssr-rust-app 0.1.0-beta.1 (2026-12-24)

- Offers two templates: a demo with a blog, private admin, live forms and todos, or a bare-bones HTML starter.
- Installs the published Spark SSR Rust beta instead of bundling an engine.
- Creates local credentials and refuses to overwrite a non-empty project.

## spark-ssr-rust 0.1.0-beta.1 (2026-12-23)

- Introduced the separate native Rust Full HTML Mode server beta on Linux x64.
- Declarative HTML/SQL routes, components, forms, auth, database jobs and SSE.
- Native executable, isolated release workflow, developer guide and runnable example.
- Does not replace the existing Spark HTML or Bun Spark SSR packages.
- Experimental compatibility: server data await, not JavaScript promises.
- Other platforms and public HTTPS deployment have not been certified.
