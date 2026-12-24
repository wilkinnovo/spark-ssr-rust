# My bookshelf

A tiny, runnable Spark SSR HTML Mode application. No app JavaScript or Rust.

From an app directory with spark-ssr-rust installed, copy the example and run:

```sh
cp -R node_modules/spark-ssr-rust/examples/html-mode-guide bookshelf
PORT=4100 npx spark-ssr-rust start bookshelf
```

Open http://127.0.0.1:4100. Add a book, click its title, search by author, or
mark it finished. Open two tabs to see live changes after a form write.
`GET /api/shelf?q=hobbit` returns the same filtered data as JSON. Each add
also records a local event in the same SQL transaction.

The SQLite database is created in this example directory. This is a local
teaching app with intentionally public writes. Do not expose it to the
internet unchanged; see the authentication section of the developer guide.

From source, build with cargo and run the binary against examples/html-mode-guide.
