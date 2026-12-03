---
name: add-extension
description: Port a php-src extension to php-rs, including stubs, registration, implementation and differential tests.
---

# Adding a php-src extension

Read [AGENTS.md](../../../AGENTS.md), [CLAUDE.md](../../../CLAUDE.md) and
[Extension architecture](../../../docs/extension-architecture.md) for the
pinned reference, generated tables and registration contracts.

1. Copy the declarations from the pinned php-src stubs into
   `crates/php-engine/stubs/`. The build script extracts reflection and call
   metadata from them. Keep PHP-visible signatures, defaults and aliases.
2. Follow an existing module's Cargo feature and registration in
   `crates/php-engine/src/builtins/extensions.rs`. Register functions,
   classes, constants, INI entries and lifecycle hooks with the right module.
   Check startup, shutdown and module selection.
3. Match the implementation against the pinned php-src source. Reuse shared
   argument handling and storage. Generate tables from the reference source
   or binary when possible.
4. Add focused differential cases under `tests/cases/<extension>/` and run
   the upstream suite with `scripts/phpt.py`. Compare reflection, disabled
   features, error paths and exit status where applicable.

```sh
cargo fmt --all --check
cargo build --release --locked
cargo test --locked
python3 -I scripts/phpt.py /path/to/php-src/ext/EXTENSION/tests
```
