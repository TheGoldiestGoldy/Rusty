#!/usr/bin/env bash
set -euo pipefail
# Run from a disposable checkout containing the reviewed example and native dependencies.
test -f crates/daw-engine/examples/rusty-master-check.rs
log=$(mktemp)
trap 'rm -f "$log"' EXIT
cargo test --locked -p daw-engine --example rusty-master-check -- --test-threads=1 | tee "$log"
grep -Eq 'test result: ok\. [1-9][0-9]* passed; 0 failed; 0 ignored' "$log"
for case_name in measured_six_db_match silence_refuses_match short_region_refuses_match unavailable_file_fails; do
  grep -F "tests::$case_name ... ok" "$log"
done
cargo build --locked -p daw-engine --example rusty-master-check
