# Benchmarking

Run reproducible performance benchmarks and compare Rusty changes with a known baseline.

## Workflow
1. Define the metric, realistic workload, baseline commit, candidate commit, machine, OS, compiler, build flags and audio configuration. Keep environment fixed.
2. Use existing benchmarks where possible; run warmups and repeated trials. Capture raw output, median and relevant tail/variance. For realtime audio include deadline misses, xruns and callback timing, not just mean throughput.
3. Compare absolute and relative changes with uncertainty; verify functional output and detect tradeoffs. Reject conclusions when workloads differ or noise exceeds the effect.
4. Record exact commands, data artifacts and limitations. If no executable or hardware access exists, provide a reproducible benchmark plan and label it not run.
