# php-ls: the PHP language server

`php-ls` is a PHP 8.5 language server that speaks LSP 3.17 over stdin/stdout.
Syntax comes from this repository's own `php-lexer` and `php-parser`, so the
server needs no `php` binary and no Composer autoloader at runtime. Positions
use UTF-16, documents sync incrementally, and every feature works on unsaved
buffers.

The crate lives at `crates/php-ls`; the binary is `target/release/php-ls`.
Formatting and code lens are deliberately not implemented (see
[Limits](#limits)).

## Build and run

```bash
cargo build --release        # target/release/php-ls
target/release/php-ls        # LSP over stdin/stdout
target/release/php-ls --stdio  # same; accepted for editor configs that pass it
```

The build reads `crates/php-engine/stubs/*.stub.php` at compile time and emits
a static table of builtin functions, classes, constants and their signatures.
Building the crate from a published package alone will not work; build it
inside this workspace. The generated table is cached and only regenerated when
the stubs or the parser change.

Protocol logs and error output go to stderr. Nothing is written to stdout
except framed LSP messages.

## Editor setup

### Neovim

```lua
vim.lsp.start({
  name = 'php-ls',
  cmd = { '/path/to/rust-php/target/release/php-ls', '--stdio' },
  root_dir = vim.fs.root(0, { 'composer.json', '.git' }),
  init_options = {
    indexVendor = true,
    inlayHints = { parameterNames = true, returnTypes = false },
  },
})
```

With `nvim-lspconfig`, register it as a custom server:

```lua
require('lspconfig.configs').php_ls = {
  default_config = {
    cmd = { '/path/to/rust-php/target/release/php-ls', '--stdio' },
    filetypes = { 'php' },
    root_dir = require('lspconfig.util').root_pattern('composer.json', '.git'),
  },
}
require('lspconfig').php_ls.setup({})
```

### VS Code

Any generic LSP client can launch it. With `vscode-languageclient`, use
`/path/to/rust-php/target/release/php-ls` as the server command, `--stdio` as
its argument, and register a document selector for `php`.

## Features

| Area | Methods |
| --- | --- |
| Lifecycle | `initialize`, `initialized`, `shutdown`, `exit` |
| Sync | `didOpen`, incremental `didChange`, `didClose`, `didSave` |
| Diagnostics | push (`publishDiagnostics`) and pull (`textDocument/diagnostic`) |
| Symbols | `documentSymbol` (hierarchical), `workspace/symbol` |
| Navigation | `definition`, `declaration`, `typeDefinition`, `implementation`, `references`, `documentHighlight` |
| Editing | `prepareRename`, `rename` (workspace edits) |
| Authoring | `hover`, `completion` + `completionItem/resolve`, `signatureHelp`, `codeAction` + `codeAction/resolve` |
| View | `foldingRange`, `selectionRange`, `semanticTokens/full`, `semanticTokens/range`, `inlayHint`, `documentLink` |
| Hierarchy | `prepareCallHierarchy` + incoming/outgoing calls, `prepareTypeHierarchy` + supertypes/subtypes |
| Workspace | `didChangeConfiguration`, `didChangeWatchedFiles`, `didChangeWorkspaceFolders`, `$/progress`, `$/cancelRequest` |

Notable behavior:

- **Completion** covers locals, superglobals, functions, constants, classes,
  namespaces and member access after `->`, `?->` and `::`. Matching accepts
  camel-case and underscore initials. A class picked from another namespace
  carries the required `use` statement as an additional edit.
- **Rename** handles variables, functions, constants, classes and members,
  updates `use` imports for class renames, keeps written namespace prefixes,
  and refuses variable-variable forms it cannot track safely.
- **Code actions** import an unresolved class and organize contiguous imports.
  Organize imports never removes an import.
- **Untitled buffers** (`untitled:`) are served like files: the URI maps to a
  synthetic path under `/__php-ls-untitled__/` and back.

## Diagnostics

Parser errors are always reported. Semantic diagnostics are opt-in:

| Setting | Default | Reports |
| --- | --- | --- |
| `diagnostics.undefinedClass` | `false` | class references that resolve to nothing |
| `diagnostics.undefinedFunction` | `false` | calls to functions missing from project and builtins |
| `diagnostics.undefinedMember` | `false` | method calls missing from a known receiver |
| `diagnostics.undefinedVariable` | `false` | reads with no preceding write in the same scope |
| `diagnostics.undefinedProperty` | `false` | property reads missing from a known class |
| `diagnostics.undefinedConstant` | `false` | constant fetches missing from project and builtins |
| `diagnostics.undefinedClassConstant` | `false` | `Class::CONST` fetches missing from a known class |
| `diagnostics.typeErrors` | `false` | argument types that cannot match the declared parameter type |

The checks follow PHP semantics and stay quiet when the analysis cannot prove a
problem:

- Unknown classes, traits, enums and unknown types are never reported, because
  an incomplete index or another autoloader may define them.
- `undefinedMember` is suppressed for `__call` and `__callStatic`.
- `undefinedProperty` is suppressed for `stdClass` and subclasses, classes
  marked `#[AllowDynamicProperties]`, and classes with `__get` or `__set`.
- `undefinedConstant` follows PHP's namespace-then-global lookup and stays
  quiet for a file that calls `define()`, which can create any constant at
  runtime; constants another file defines that way are not indexed.
- `undefinedClassConstant` walks class heritage, includes enum cases, skips
  the implicit `Enum::cases()` and stays quiet for unknown classes.
- `undefinedVariable` is skipped for a whole file that uses `include`,
  `require`, `eval`, `extract()` or variable variables. Guarded reads
  (`isset`, `empty`, `??`, `??=`, `@`, `unset`), superglobals, by-ref output
  parameters and captured variables are never reported. `global $x` and
  `use ($x)` define the name from their statement onward, while `.=` and
  `++` read the old value before writing, so they warn on an undefined name.
- `typeErrors` parses parameter types at the declaration site, so `self`,
  `static`, `parent`, `\Global` and `namespace\` names resolve correctly. It
  understands scalar, class, union, intersection, nullable and DNF types
  (`(A&B)|null`), and accepts `mixed` for anything and `object`/`callable`
  where a class could satisfy them. Scalar conversions follow PHP's coercive
  mode by default, including numeric string literals; a call site in a file
  with `declare(strict_types=1)` instead requires an exact match (only `int`
  widens to `float`). Functions, constructors, instance methods and static
  methods are all checked. Named arguments bind to their declared parameter
  and report its real position; overlapping positional/named arguments are
  skipped.
- Types and receiver classes are flow-sensitive within a function: a use sees
  the last assignment written before it, so a later assignment never rescues an
  earlier read and `$a = new A; $a = new B; $a->onlyOnB();` is checked against
  `B`.

Diagnostics are pushed when the client does not advertise pull diagnostics,
and pulled (`textDocument/diagnostic`) when it does. Both paths produce the
same results.

## Configuration

Settings arrive through `initializationOptions` or
`workspace/didChangeConfiguration`. Either a flat object or one nested under
`phpLs` (or `php-ls`) is accepted. Unknown or malformed settings fall back to
defaults.

| Setting | Default | Meaning |
| --- | --- | --- |
| `indexVendor` | `true` | index `vendor/` as a declarations-only dependency root |
| `exclude` | `[".git", "node_modules"]` | names skipped while walking |
| `extensions` | `["php", "inc", "phtml"]` | indexed file extensions |
| `maxIndexFiles` | `20000` | cap on indexed files; truncation is reported to the client |
| `maxFileSize` | `2097152` | larger files are open-document only |
| `shortOpenTag` | `true` | treat `<?` as an open tag |
| `diagnostics.*` | all `false` | semantic diagnostics (table above) |
| `inlayHints.parameterNames` | `true` | parameter-name hints at call sites |
| `inlayHints.returnTypes` | `false` | return-type hints on declarations |
| `builtins` | `true` | offer builtin functions, classes and constants |

Changing an index-affecting setting (`exclude`, `extensions`, `indexVendor`,
`maxIndexFiles`, `maxFileSize`, `shortOpenTag`) rescans the roots and
re-analyzes open documents.

## Workspace indexing

After `initialized` the server walks every workspace root with the configured
exclude list and extension set, and adds `vendor/` when `indexVendor` is on.
The walk is batched: parsing advances between messages so requests are never
blocked for a whole scan. Progress is reported through `$/progress` when the
client supports work-done progress, otherwise through `window/logMessage`; a
`maxIndexFiles` truncation raises `window/showMessage`.

- **Open documents are authoritative.** Their in-memory analysis overrides the
  index; a closed document is re-read from disk (and dropped from the index if
  it no longer exists).
- **Vendor files are declarations-only.** They contribute classes, methods,
  constants and heritage to navigation, hover and completion, but find
  references and rename never report or edit uses inside `vendor/`.
- **Multiple roots** may be added and removed at runtime; open documents are
  re-analyzed after a rescan.
- **Cancellation** for long workspace requests is honoured at scan checkpoints;
  the in-flight request answers `RequestCancelled`.
- **Watched files** are registered dynamically when the client supports it. If
  not, indexed files are re-stat'ed periodically from the idle loop.

Measured on a release build: indexing 20,000 generated files takes 278 ms, and
one unfiltered class completion over that index takes 16 ms.

## Architecture

```
main.rs       process entry, 64 MiB server thread, stdio transport
server.rs     state, single-threaded message loop, indexing, progress, cancellation
protocol.rs   request/notification dispatch and initialize handling
document.rs   text buffer, line index, UTF-16 conversion, incremental edits
uri.rs        Uri <-> PathBuf, including untitled buffers
config.rs     settings from initializationOptions / didChangeConfiguration
analysis/
  mod.rs      FileAnalysis: tokens, contexts, declarations, references,
              calls, heritage, assignments, scopes, variables
  symbols.rs  AST -> declarations, references, call sites and scopes
  resolve.rs  namespaces, use maps, PHP name resolution
  types.rs    type parsing and best-effort inference
  index.rs    workspace index and batched indexer
  builtins.rs generated builtin table access
  docblock.rs @param/@return/@var scanning
features/     one module per LSP method family
build.rs      builtin symbol table from ../php-engine/stubs
tests/        in-memory protocol tests and a fixture project
```

The analysis model is deliberately query-time. Named references store the name
as written plus its namespace/`use` context, and member references store a
receiver descriptor, instead of a pre-resolved symbol key. Resolution happens
against the current index when a request arrives, so forward references work
regardless of index order and an incremental edit never needs a second pass.

The workspace index is a compact projection of each closed file: declaration
records, references, call sites and heritage edges, with byte spans and
`mtime + len` for staleness. The AST, tokens and line indexes are dropped after
extraction, so large workspaces stay bounded. Open documents keep their full
analysis.

`php-ast` nodes carry byte spans, including declaration name spans, so
navigation and edits use exact source ranges rather than searching text. A
small number of synthetic nodes inherit the span of their source node.

## Testing

```bash
cargo test --workspace                      # unit and protocol tests
cargo test -p php-ls                        # the server alone
cargo fmt --all --check
cargo build --release 2>&1 | grep -c warning   # must print 0
```

`crates/php-ls/tests/protocol.rs` drives the server through
`Connection::memory()`: initialize, open clean and broken documents, assert
diagnostics, completion, cross-file definition/references/rename, hover and
semantic token round trips. `tests/fixtures/project/` is a small namespaced
project with traits, inheritance, enums, closures, promoted properties and a
vendor-like directory.

The server is also checked end to end with scripted JSON-RPC sessions over
stdio. `.github/workflows/php-ls.yml` runs formatting, a `-Dwarnings` release
build and these tests on every push and pull request; the job covers `php-ls`
and the front-end crates only, because `php-engine` links macOS-only native
libraries. The wider repository gates (`REF_PHP=/opt/homebrew/bin/php tests/run.sh`,
`scripts/diff_parser.py`) apply when the shared lexer, parser or AST changes.

## Limits

- Name resolution is per file and does not consult Composer's autoloader.
  A project class is found if it is inside an indexed root or is a builtin.
- Type inference is best effort: literals, `new`, casts, concatenation,
  arithmetic (following the operand types), `??`, ternaries, typed
  parameters, catch types and `static` initializers are tracked, as are
  declared return types of same-file and builtin functions and methods, and
  declared property types. Method returns follow inherited declarations, chained
  calls, and `static` resolved against the receiver; property reads follow
  inherited, static and promoted properties, with `self` bound to the declaring
  class. `void`/`never` returns are not values. `match` arms and the declared
  return types of closures/arrow functions called through variables are
  tracked, including a later reassignment. Same-file docblock `@return`,
  `@param` on untyped parameters and a `/** @var T */` immediately before an
  assignment refine these types. Cross-file function returns, generics and
  array element types are not inferred. Unknown types produce no completion,
  navigation or diagnostic.
- A file that does not parse keeps token-level features (completion,
  folding, semantic tokens) but loses declarations, heritage and docblock
  types until it parses again.
- Files that are not valid UTF-8 are not indexed: LSP positions are UTF-16 in
  a UTF-8 document, so their ranges cannot be served accurately.
- Dynamic includes, variable variables and `extract()` defeat local-variable
  analysis; `undefinedVariable` disables itself for such files.
- Formatting is not implemented; use an external PHP formatter.
- Code lens is not advertised: every useful lens needs a client-side command.
