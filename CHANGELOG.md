# Changelog

## 0.1.0 (2026-12-07)

First release.

- `Tool`: a typed tool built from a name, a description, declared parameters and an optional output schema. `Tool::call` validates input, runs the handler, validates output against a declared output schema, and returns a `Receipt`.
- `Schema`: a small JSON Schema subset (types, object properties, `required`, array `items`, string `enum`, `description`, `default`). A `default` that fails its own schema is rejected when declared and when parsed. A declared `Schema::null()` output requires the handler to return JSON `null`; a tool with no declared output schema accepts any output.
- `Registry`: register tools by name and dispatch with `registry.call(name, &input)`. Names must be non-empty ASCII letters, digits, `-` or `_`; listing order is sorted.
- `ToolError` and `mandatum::codes`: a stable, additive error-code vocabulary, a human message and an optional JSON-pointer path.
- `Receipt`: the id is 64 lowercase hex characters of SHA-256 over the canonical content (tool, input, outcome). Canonical forms sort object keys at every depth and use one number spelling, so key order, `1e2`-style respellings and serde_json's `preserve_order` feature cannot change an id. `duration_ms` is recorded but not hashed. Deserialization checks the id, rejects undeclared fields and rejects inconsistent shapes; `Receipt::verify()` checks a receipt in memory. The digest is unkeyed: hosts that need authenticity must sign receipts.
- Panics: a panicking handler, including one whose panic payload's destructor panics, yields a `handler_panic` error receipt in a `panic = "unwind"` build. `panic = "abort"`, panics during unwinding and stack overflow remain process-level limits. Panic messages are bounded to 256 bytes and stripped of control characters, every Unicode 16.0 format character (bidi controls, zero-width marks, BOM, the Tag block), line/paragraph separators and every variation selector (U+180B-180D, U+180F, U+FE00-FE0F, U+E0100-E01EF).
- Minimum supported Rust version: 1.92.
