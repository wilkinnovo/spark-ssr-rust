# Spark SSR Rust website

The documentation is a Spark HTML app. Pages are components in
`public/components/`. Spark Router handles navigation and Spark Prerender
generates the static pages for GitHub Pages.

```sh
bun install --frozen-lockfile
bun run dev
```

Open the URL printed by Spark.

To update the published documentation:

```sh
bun run publish:docs
```

This writes the generated site to `../docs`, preserving the Markdown
reference and guide. Commit the source and generated files together.
