# Spark SSR HTML Mode performance benchmark

**December 22, 2026** · Native Spark SSR `1.8.0-rust.24` vs released
Spark SSR `1.8.0` on Bun `1.4.5`.

## Results

Median across three alternating rounds. Each uncached HTML response renders
50 rows from an equivalent 500-row SQLite market fixture. The read API returns
the same 50 records. All rates count complete successful HTTP responses;
latency is end-to-end loopback time including response bodies.

| Workload | Concurrent HTTP requests | Rust req/s | Bun req/s | Rust vs Bun | Rust p99 | Bun p99 |
|---|---:|---:|---:|---:|---:|---:|
| Uncached HTML | 1 | 1,438 | 851 | 1.69× | 1.41 ms | 2.79 ms |
| Uncached HTML | 16 | 2,285 | 1,186 | 1.93× | 13.26 ms | 28.71 ms |
| Uncached HTML | 64 | 2,261 | 1,248 | 1.81× | 56.46 ms | 94.22 ms |
| Uncached JSON API | 64 | 2,845 | 3,341 | 0.85× | 46.77 ms | 36.72 ms |
| Warm cached HTML | 64 | 8,370 | 8,109 | 1.03× | 14.81 ms | 15.48 ms |

**206,574** measured HTTP requests, **zero errors** (excludes warm-ups and
the separate SSE checks). Native uncached SSR is ahead in this workload,
cached rendering is effectively tied, and Bun still leads the plain JSON
API by about 15% relative to Bun's rate. Do not extrapolate these results
to all applications.

### Memory

Median peak process RSS (MiB) sampled during the runs:

| Workload | Rust | Bun |
|---|---:|---:|
| Uncached HTML, 1 connection | 17.8 | 84.4 |
| Uncached HTML, 16 connections | 21.1 | 86.5 |
| Uncached HTML, 64 connections | 26.3 | 88.9 |
| JSON API, 64 connections | 26.5 | 85.2 |
| Cached HTML, 64 connections | 22.7 | 86.0 |

At 64 uncached HTML connections the native process used about 70% less peak RSS.
RSS counts shared memory in each process; initial proportional set size (PSS)
was about 14 MiB native vs 36 MiB Bun, still about 60% lower for native.
The native binary is 16,781,944 bytes (about 16 MiB). Bun's runtime/dependency
installation is not an equivalent single executable artifact, so no
unfair binary-size ratio is claimed.

### SSE fan-out

A separate round opened 100 and then 500 SSE connections, committed five
writes with each connection count, and measured the notifications from
write submission to receipt. A concurrent HTML load then ran with the
SSE sockets still connected.

| Engine | Subscribers | Notifications received | p99 delivery | Process RSS with subscribers | Uncached HTML req/s (16 HTTP concurrent) |
|---|---:|---:|---:|---:|---:|
| Rust | 100 | 500/500 | 4.04 ms | 27.5 MiB | 2,317 |
| Bun | 100 | 500/500 | 3.18 ms | 76.7 MiB | 1,294 |
| Rust | 500 | 2,500/2,500 | 9.73 ms | 37.9 MiB | 2,285 |
| Bun | 500 | 2,500/2,500 | 7.96 ms | 79.5 MiB | 1,165 |

Both delivered every test event. Native serves almost twice as many HTML
requests under 500 open SSE connections while using less than half the
process RSS; Bun's direct event fan-out is slightly quicker in this
short run. SSE delivery measures change notifications, not browser DOM
patching or a durable multi-node replay log.

## What changed in the native engine

- Unreferenced inline GET SQL bindings no longer run for ordinary rendered
  HTML. The compiled template tracks binding references. JSON endpoints,
  JSON mirror views, guarded reads and dynamic-route record checks retain
  their original behavior.
- Public SQLite reads reuse prepared statements instead of compiling them
  every request. No new automatic result cache was introduced.
- The public SQL JSON API serializes rows directly, avoiding a temporary
  JSON object tree while retaining typed JSON, duplicate-column semantics,
  row limits and scalar validation.
- A cached HTML hit avoids copying the entire cached data tree when it is
  safe to use the existing markup. HTML and JSON cache snapshots are
  separate. Authenticated requests retain their authorization checks.
- The old native .23 binary measured 1,097 req/s at 64 uncached HTML
  connections on the same fixture, making .24 about 2.06× faster on that
  workload. The initial classic comparison was **invalid as an uncached
  comparison**: its released configuration loader drops the response-cache
  setting from spark.json. The final runner passes it explicitly through
  the production serve options and verifies cache behavior with a random
  SQL response probe. The old diagnostic JSON is labeled accordingly and
  must not be quoted as uncached classic performance.

## Reproduce

The runner is [compare.mjs](compare.mjs); final raw results are
[results.json](results.json). It creates disposable SQLite databases and
never opens or load-tests the live application database or server.

- Hardware: ThinkPad Intel Core i7-8750H (6 physical / 12 logical cores),
  15,427 MiB total RAM, Linux x64.
- CPU affinity: each server receives logical CPUs 2,3,8,9 (two physical
  cores and their siblings); the HTTP load driver receives 4,5,10,11.
  Both are tested serially, not simultaneously. Other machine activity,
  including the actual live collectors, continues.
- Three alternating rounds, 500 ms warm-up before each 2,200 ms measured
  workload. Results are medians of per-round throughput and per-round
  latency percentiles; there are three raw observations per workload.
- HTTP/1.1 keep-alive, loopback, identical data and SQL parameter semantics,
  matching API records and rendered row counts. HTML size: 5,013 bytes
  native vs 4,840 bytes classic; API size: 4,515 bytes for both.
- Uncached classic uses explicit `serve({config:{responseCache:false}})`.
  Native has no result-cache declaration. Warm cache uses classic response
  cache and native `cache="60"`. The random-response probe proves each
  engine's cache policy before measurement.

From the native source checkout (adjust CPU numbers for your machine):

```sh
SPARK_NATIVE_BINARY="$PWD/target/release/spark-ssr-html-rust" \
SPARK_BUN_PACKAGE="/path/to/node_modules/spark-ssr" \
SPARK_BENCH_SERVER_CPUS="2,3,8,9" \
SPARK_BENCH_MS=2200 SPARK_BENCH_ROUNDS=3 \
taskset -c 4,5,10,11 node benchmarks/compare.mjs
```

The benchmark uses one short representative synthetic dashboard fixture.
It is not an internet-scale capacity claim, a long-duration soak, a
PostgreSQL benchmark, a TLS benchmark, or an exact production load
test. Different queries, assets, middleware, authentication, hardware and
concurrent writes can change performance. For real projects, measure
uncached and cached paths separately and choose indexes/freshness policies
that fit the application.
