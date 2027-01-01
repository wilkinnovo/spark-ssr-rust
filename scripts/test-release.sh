#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

# Use the pinned toolchain in CI. No live databases or services are touched.
export CARGO_PROFILE_RELEASE_STRIP=true
cargo test --locked --release --jobs "${CARGO_BUILD_JOBS:-2}"
cargo build --locked --release --jobs "${CARGO_BUILD_JOBS:-2}" --message-format=json > target/module-sdk-build.json
python3 scripts/generate-notices.py
python3 scripts/prepare-module-sdk.py target/module-sdk-build.json
export SPARK_MODULE_SDK_ARCHIVE="$PWD/spark-module-sdk-$(node -p 'require("./package.json").version')-linux-x64.tar.gz"
export SPARK_TEST_BINARY="$PWD/target/release/spark-ssr-html-rust"
for test in smoke security bundle guide-example http-jobs http-job-missing \
  html-compression edge_contracts cache_cors rate hosting migrations uploads \
  relations seo pager native-actions multifile schema-modules published-job-cache performance-bindings engine-ui-parity; do
  python3 "tests/$test.py"
done

# The same archive is verified and handed off to the publish workflow.
version=$(node -p 'require("./package.json").version')
archive="spark-ssr-rust-$version.tgz"
npm pack --pack-destination "$PWD"
node scripts/verify-package.mjs "$PWD/$archive"
if command -v bun >/dev/null; then
  python3 tests/native-modules-bun.py "$PWD/$archive"
fi
echo "Verified release artifact: $PWD/$archive"
