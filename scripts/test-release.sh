#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# Use the pinned toolchain in CI. No live databases or services are touched.
export CARGO_PROFILE_RELEASE_STRIP=true
cargo test --locked --release --jobs "${CARGO_BUILD_JOBS:-2}"
cargo build --locked --release --jobs "${CARGO_BUILD_JOBS:-2}"
export SPARK_TEST_BINARY="$PWD/target/release/spark-ssr-html-rust"
for test in smoke security bundle guide-example http-jobs http-job-missing \
  html-compression edge_contracts cache_cors rate hosting migrations uploads \
  relations seo pager multifile schema-modules published-job-cache performance-bindings engine-ui-parity; do
  python3 "tests/$test.py"
done

# The same archive is verified and handed off to the publish workflow.
version=$(node -p 'require("./package.json").version')
archive="spark-ssr-rust-$version.tgz"
npm pack --pack-destination "$PWD"
node scripts/verify-package.mjs "$PWD/$archive"
echo "Verified release artifact: $PWD/$archive"
