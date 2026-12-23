# Context save

Create a durable Rusty development checkpoint before ending or transferring a coding session.

## Workflow
1. Read repository policy and identify an authorized checkpoint location. Capture task ID, current objective, exact HEAD, branch, git status and scoped diff summary.
2. Save decisions with reasons, changed files, tests/commands and exact results, unresolved blockers, assumptions, pending reviews and the next executable step. Link evidence; omit secrets and irrelevant conversation.
3. Explicitly separate committed, uncommitted, proposed-only, tested and untested work. Record timestamp and agent/session. Do not silently commit or push.
4. Verify the checkpoint was written and readable; return its location and a concise summary. If writing is unavailable, emit the complete checkpoint as text.
