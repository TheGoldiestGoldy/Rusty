# Performance optimization

Profile Rusty DSP, streaming, rendering, startup, latency and resource usage; evaluate performance changes without sacrificing correctness.

## Workflow
1. Define the workload, build profile, hardware, sample rate, buffer size, track/plugin count and baseline commit. Record the benchmark command and environment.
2. Measure repeated runs after warmup. For audio record callback tail latency, deadline misses/xruns and CPU; for UI record frame time and interaction latency; for streaming record stalls and throughput. Record memory where relevant.
3. Profile before modifying. Rank hotspots by measured impact, not intuition or lines of code. Use the smallest change addressing the bottleneck.
4. Re-run the same workload and correctness checks. Report median and relevant tails, absolute and percentage change, variability, and any tradeoffs. Do not compare unlike environments or fabricate metrics.
5. Reject regressions outside agreed tolerances. If hardware or profiling access is missing, provide commands and mark the comparison unverified.
