#!/bin/sh
# The checks every workspace member must pass. tools/hooks/pre-commit runs it; run it by hand any time.
set -e
cd "$(dirname "$0")/.."
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --quiet
