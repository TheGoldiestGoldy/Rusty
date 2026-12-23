# Realtime audio audit

Audit Rusty audio callbacks, DSP hot paths, PipeWire, plugin processing and disk-streaming boundaries for real-time safety.

## Workflow
1. Identify callback entry points, their call graph, thread ownership and the maximum block size; mark unavailable source or uncertain indirect calls.
2. Trace allocations and deallocations, locking and waits, blocking I/O, logging, syscalls, plugin calls, unbounded loops, panics and destruction on the audio thread. Distinguish proven issues from hypotheses. Check atomic ordering and lifetime assumptions; do not assume lock-free means wait-free.
3. For each issue, cite file and line, triggering condition, affected thread and audible failure mode. Propose a bounded alternative such as preallocation, SPSC queues or off-thread work; preserve sample accuracy and ownership.
4. Check underrun/overrun behavior, shutdown/reconfiguration, buffer bounds and plugin failure isolation. If authorized, add targeted tests and measure callback duration and xruns on real hardware. Mark simulator-only evidence separately.
5. Report severity, evidence, minimal fix, regression test, and hardware validation still required. Never claim real-time safety solely from compilation or unit tests.
