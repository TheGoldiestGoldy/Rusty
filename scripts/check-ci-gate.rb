# SPDX-License-Identifier: GPL-3.0-or-later
# `check` is the only job the ruleset on `main` requires, so a job it does not
# wait for could fail without stopping a merge.

require "yaml"

jobs = YAML.safe_load_file(".github/workflows/ci.yml", aliases: true).fetch("jobs")
gate = jobs.fetch("check")
missing = jobs.keys - ["check"] - Array(gate["needs"])

abort "ci.yml: add #{missing.join(", ")} to the needs of `check`" unless missing.empty?
abort "ci.yml: `check` must run with `if: always()`" unless gate["if"] == "always()"
