# php-ls production-readiness TODO

Status: `[ ]` todo · `[x]` done · `[~]` deferred (reason recorded)

Every item is verified by `cargo fmt --all --check`, a 0-warning release build,
`cargo test --workspace`, and the php-ls protocol probe where it touches the wire.

## P0 — wrong results

- [x] **P0-1 Closing a file must not remove it from the workspace index.**
      `Server::close_document` currently deletes the index entry and nothing
      re-adds it, so every cross-file feature loses the file until restart.
      Re-read it from disk (respecting the vendor tier) on close.

- [x] **P0-2 Watch the filesystem.**
      No `client/registerCapability` is ever sent, so clients never send
      `workspace/didChangeWatchedFiles`; `FileIndex::is_stale` is dead code.
      Register `**/*.php|inc|phtml` when the client supports dynamic
      registration; otherwise re-stat indexed files periodically from the idle
      loop and re-queue stale ones.

- [x] **P0-3 Tell the user what indexing is doing.**
      Send `window/workDoneProgress/create` + `$/progress` begin/report/end
      after `initialized` when the client supports progress, else
      `window/logMessage`; report `maxIndexFiles` truncation with
      `window/showMessage` (the `overflowed` flag is currently never read).
      Index parsing is already batched; only the directory walk stays in
      `set_root`.

- [x] **P0-4 Multi-root workspaces.**
      Only `workspaceFolders[0]` is used; adding a folder calls `set_root`,
      which wipes the whole index, and removals are ignored. Keep a list of
      roots, add/remove incrementally, and re-index open documents after a
      rescan.

## P1 — protocol and robustness

- [x] **P1-1 A handler that owns its method must not answer MethodNotFound.**
      When params or the URI cannot be decoded, return `null` / an empty list
      (or an empty diagnostic report) instead of `None`.

- [x] **P1-2 Exit without shutdown returns exit code 1** (LSP spec).

- [x] **P1-3 Run the server loop on a large stack.**
      Parsing is recursive; deep nesting can abort the process (stack overflow
      is not catchable). Spawn the loop on a 64 MiB-stack thread.

- [x] **P1-4 Index-affecting settings reload.**
      `didChangeConfiguration` only swaps the config; changing
      `exclude`/`extensions`/`indexVendor`/`maxIndexFiles` must rescan the
      roots and re-index open documents.

- [x] **P1-5 Honour `$/cancelRequest` for long requests.**
      The single-threaded loop cannot see a cancel while a handler runs.
      Drain the receiver with `try_recv` at checkpoints in the workspace scans
      (references, rename, symbols), parking unrelated messages in a queue the
      main loop drains first; answer `RequestCancelled`.

- [~] **P1-6 Debounce `didChange` analysis** — not needed at the 2 MiB
      `maxFileSize` cap; revisit if large-file typing latency is reported.

- [x] **P1-7 Non-UTF-8 source files** are skipped. LSP positions are UTF-16 in
      a UTF-8 document, so such files cannot be served correctly; documented
      in the README limits instead of indexing lossy text.

## P2 — scale and product

- [x] **P2-1 Cache semantic tokens per document version** (the plan promised
      it; currently every request re-tokenizes and re-encodes the file).
      Cached per `(document version, index epoch)`; range and full requests
      share the classification.

- [~] **P2-2 Measure and, if needed, bucket the completion scans.**
      `class_items`/`member_items`/code-action candidates walk every indexed
      file per request. Measured in release: 20k synthetic files index in
      278 ms, one unfiltered `new Wid` completion scans them in 16 ms, which
      is inside the interaction budget; no bucketing added.

- [x] **P2-3 CI for php-ls.** `.github/workflows/php-ls.yml` runs
      `cargo fmt --all --check`, a `-Dwarnings` release build and the php-ls
      tests (with the front-end crates, which build anywhere) on every push
      and pull request. Workspace-wide CI stays out of hosted runners because
      `php-engine` links macOS-only native libraries. Structured logging
      (`--log-file`) and editor packaging remain deferred as repository-level
      work; the README and `docs/php-ls.md` carry the editor snippets.

- [x] **P2-4 Deeper diagnostics** — all opt-in, like undefined classes:
      undefined functions (`diagnostics.undefinedFunction`); method calls
      (`diagnostics.undefinedMember`, suppressed for unknown classes,
      `__call`/`__callStatic`, and trait receivers); variable reads
      (`diagnostics.undefinedVariable`, skipped for a file using
      include/eval/extract/variable variables, and for guarded reads, writes,
      superglobals and by-ref output parameters); property reads
      (`diagnostics.undefinedProperty`, skipped for `stdClass`,
      `#[AllowDynamicProperties]`, `__get`/`__set` and trait receivers);
      constant fetches (`diagnostics.undefinedConstant`, namespace-then-global
      lookup, skipped for files calling `define()`); class-constant fetches
      (`diagnostics.undefinedClassConstant`, through heritage and enum cases);
      attribute names are class references too; `Foo::$bar` is a static
      property reference (diagnostics, navigation and completion), including
      the `$` in the completion insertion; and
      argument-type mismatches (`diagnostics.typeErrors`) at function,
      constructor, method and static-method calls, comparing declared scalar,
      class, union, intersection, nullable and DNF parameter types through
      project and builtin heritage. Variable reads follow source order: a use
      is reported only when no write precedes it, and receiver types are
      inferred from the last assignment written before the call. Arithmetic
      follows its operand types, and declared return types of same-file and
      builtin functions and methods feed receiver/argument checks (including
      inherited methods, chained calls and `self`/`static`), as do declared
      property types (inherited, static and promoted). `global` and `use`
      captures define their names; `.=`/`++` read before writing.
      Named arguments bind to their declared parameter and report its real
      1-based position; overlapping positional/named arguments are skipped.
      Scalar checks follow PHP's coercive conversions (including numeric string
      literals) and honour `declare(strict_types=1)` at the call site.
      Same-file docblock `@return`, `@param` on untyped parameters and an
      adjacent `/** @var T */` refine inferred types. `match` arms and the
      declared returns of closures/arrow functions called through variables are
      tracked flow-sensitively.

- [x] **P2-5 `untitled:` buffers.** `untitled:` URIs map to a synthetic path
      under `/__php-ls-untitled__/` and back, so the path-keyed analysis and
      index serve open buffers without a URI-keyed store. Closing one drops it.

## Out of scope (deliberate)

Formatting, code lens (needs a client-side command), embedded HTML/JS/CSS,
Xdebug inline values, PHPDoc auto-generation and implement-abstract-method
actions.
