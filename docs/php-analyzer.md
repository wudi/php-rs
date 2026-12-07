# php-analyzer: the PHP language server

`php-analyzer` is a PHP 8.5 language server that speaks LSP 3.17 over stdin/stdout.
Syntax comes from this repository's own `php-lexer` and `php-parser`, so the
server needs no `php` binary and no Composer autoloader at runtime. Positions
use UTF-16, documents sync incrementally, and every feature works on unsaved
buffers.

The crate lives at `crates/php-analyzer`; the binary is `target/release/php-analyzer`.


## Build and run

```bash
git submodule update --init
cargo build --release --locked -p php-analyzer
target/release/php-analyzer        # LSP over stdin/stdout
target/release/php-analyzer --stdio  # same; accepted for editor configs that pass it
```

The build reads the pinned declaration stubs and generates builtin functions,
classes, constants and signatures for each supported PHP release line. The
catalog uses upstream availability and type attributes and
documented PHP release tags. Release lines share identical generated records.
To update the stubs, check out the desired upstream revision in the submodule
and stage the submodule path in the parent repository.

Protocol logs and error output go to stderr. Nothing is written to stdout
except framed LSP messages.

## Editor setup

### Lua LSP configuration

In a Lua client with `vim.lsp.config`, register the server with the built-in
LSP configuration API.

```lua
vim.lsp.config('php_analyzer', {
  cmd = { '/path/to/php-rs/target/release/php-analyzer', '--stdio' },
  filetypes = { 'php' },
  root_markers = { 'composer.json', '.git' },
  init_options = {
    phpVersion = '8.5',
    indexVendor = true,
    inlayHints = { parameterNames = true, returnTypes = false },
  },
})
vim.lsp.enable('php_analyzer')
```

On macOS and Linux, the client can open a resolved file path within a workspace
registered through a directory symlink. php-analyzer matches it to the workspace
index and sends edits to the URI used by the open buffer.

With the older `lspconfig` API, register it as a custom server.

```lua
require('lspconfig.configs').php_analyzer = {
  default_config = {
    cmd = { '/path/to/rust-php/target/release/php-analyzer', '--stdio' },
    filetypes = { 'php' },
    root_dir = require('lspconfig.util').root_pattern('composer.json', '.git'),
  },
}
require('lspconfig').php_analyzer.setup({})
```

### VSIX editor extension

Install the VSIX for your platform from the
[php-rs release assets](https://github.com/wudi/php-rs/releases) when available.
The package includes the native server for macOS arm64, Linux arm64,
or Linux x64. Use the editor's **Install from VSIX** command, or pass the
downloaded file to `code --install-extension` or `cursor --install-extension`.

To build a bundled VSIX from a checkout, run the following commands from the
repository root. Use `linux-arm64` or `linux-x64` on the corresponding Linux
host and use Node.js 22 or later for packaging.

```bash
git submodule update --init
cargo build --release --locked -p php-analyzer
npm ci --prefix tools/php-analyzer-vscode
bash .github/scripts/package-php-analyzer.sh darwin-arm64 target/release/php-analyzer
code --install-extension dist/php-analyzer-darwin-arm64.vsix
```

The client in `tools/php-analyzer-vscode` persists the workspace index, forwards
configuration changes, and provides status, restart, output, cache and Code
Lens commands. It resolves `php-analyzer` in the following order.

1. The configured `phpAnalyzer.serverPath`.
2. The executable included in the VSIX.
3. `target/release/php-analyzer` under a workspace folder.
4. `php-analyzer` on `PATH`.

The workspace setting is portable and works for a checkout at any path:

```json
{
  "phpAnalyzer.serverPath": "${workspaceFolder}/target/release/php-analyzer"
}
```

Set `phpAnalyzer.serverPath` to the executable path. The client supplies the
`--stdio` transport flag. If the executable is missing, the client offers a
**Download php-analyzer** button linking to the release assets and an **Open
Settings** button for changing the path.

Available commands include:

- `php-analyzer: Restart Server`
- `php-analyzer: Show Server Output`
- `php-analyzer: Clear Index Cache`

Set `phpAnalyzer.codeLens` to `true` to enable reference, implementation, override,
and trait-user Code Lens. The client registers the command adapter required by
`initializationOptions.codeLensCommand`.

## Features

The [feature guide](php-analyzer-features.md) explains each editor operation and
analysis capability, with examples and the conditions that affect its results.
This table maps those features to the LSP entry points.

| Area | Methods |
| --- | --- |
| Lifecycle | `initialize`, `initialized`, `shutdown`, `exit` |
| Document sync | `textDocument/didOpen`, incremental `textDocument/didChange`, `textDocument/didClose`, `textDocument/didSave` |
| Diagnostics | `textDocument/publishDiagnostics`, `textDocument/diagnostic`, `workspace/diagnostic`, `workspace/diagnostic/refresh` for supporting clients |
| Symbols | `textDocument/documentSymbol` (hierarchical), `workspace/symbol` |
| Navigation | `textDocument/definition`, `textDocument/declaration`, `textDocument/typeDefinition`, `textDocument/implementation`, `textDocument/references`, `textDocument/documentHighlight` |
| Rename | `textDocument/prepareRename`, `textDocument/rename` |
| Authoring | `textDocument/hover`, `textDocument/completion`, `completionItem/resolve`, `textDocument/signatureHelp` |
| Code actions | `textDocument/codeAction`, `codeAction/resolve` |
| Formatting | `textDocument/formatting`, `textDocument/rangeFormatting` |
| Editor views | `textDocument/foldingRange`, `textDocument/selectionRange`, `textDocument/semanticTokens/full`, `textDocument/semanticTokens/range`, `textDocument/inlayHint` |
| Links and debugger integration | `textDocument/documentLink`, `textDocument/inlineValue` |
| Code Lens | `textDocument/codeLens`, `codeLens/resolve` |
| Call hierarchy | `textDocument/prepareCallHierarchy`, `callHierarchy/incomingCalls`, `callHierarchy/outgoingCalls` |
| Type hierarchy | `textDocument/prepareTypeHierarchy`, `typeHierarchy/supertypes`, `typeHierarchy/subtypes` |
| Workspace | `workspace/didChangeConfiguration`, `workspace/didChangeWatchedFiles`, `workspace/didChangeWorkspaceFolders`, `client/registerCapability` for dynamic file watching |
| Progress and cancellation | `window/workDoneProgress/create` for supporting clients, `$/progress`, `$/cancelRequest` |

Notable behavior:

- **Completion** covers locals, superglobals, functions, constants, classes,
  namespaces and member access after `->`, `?->` and `::`. Matching accepts
  camel-case and underscore initials. A class picked from another namespace
  carries the required `use` statement as an additional edit. At the start of a
  member name, completion uses the current class scope for private and
  protected members. Property suggestions distinguish `->` from `::`.
  Completing after `Class::$` replaces the whole property token.
  A `::` method suggestion can use an instance method when the current
  callable has a compatible `$this` binding. Non-static closures inherit
  that binding, and instance property hooks have their own binding.
  At the start of a
  call argument, completion suggests named parameters with their signature
  details for functions, methods, constructors and attributes. It excludes
  already supplied parameters and reuses existing colons when editing labels.
- **Rename** handles variables, functions, constants, classes and members,
  updates `use` imports for class renames, keeps written namespace prefixes,
  and refuses variable-variable forms it cannot track safely.
- **Code actions** import unresolved classes, functions and constants, and organize contiguous imports.
  Organize imports never removes an import.
- **Untitled buffers** (`untitled:`) are served like files: the URI maps to a
  synthetic path under `/__php-analyzer-untitled__/` and back.

## Diagnostics

Parser errors are always reported. When a syntax error has a clear repair
boundary, the server checks the following statements and can report up to
five syntax errors per document. It keeps the first error from the original
parse and preserves the source positions of later errors. Open buffers,
closed files and cached workspace indexes all support these diagnostics.
Semantic diagnostics are opt-in.

| Setting | Default | Reports |
| --- | --- | --- |
| `diagnostics.undefinedClass` | `false` | class references that resolve to nothing |
| `diagnostics.undefinedFunction` | `false` | calls to functions missing from project and builtins |
| `diagnostics.undefinedMember` | `false` | method calls missing from a known receiver |
| `diagnostics.undefinedVariable` | `false` | undefined local reads and uses of unbound `$this` |
| `diagnostics.undefinedProperty` | `false` | property reads missing from a known class |
| `diagnostics.undefinedConstant` | `false` | constant fetches missing from project and builtins |
| `diagnostics.undefinedClassConstant` | `false` | `Class::CONST` fetches missing from a known class |
| `diagnostics.typeErrors` | `false` | incompatible argument types, argument binding and invalid static calls to instance methods |
| `diagnostics.returnTypes` | `false` | return values that conflict with native types or supported PHPDoc contracts, and native return paths that can end without a required value |
| `diagnostics.phpdocTypes` | `false` | PHPDoc annotations that conflict with native declaration types |
| `diagnostics.deprecatedSymbols` | `false` | references to project and builtin symbols marked deprecated |
| `diagnostics.unreachableCode` | `false` | code after a definite exit in a statement block |

Deprecation diagnostics recognize `@deprecated` and PHP's `#[Deprecated]`
attribute. Completions carry the LSP deprecation tag even when this
diagnostic is disabled.

For PHPDoc `key-of<T>`, `value-of<T>`, and `T[K]` parameter contracts, argument diagnostics
use the caller's array and key together. A known invalid key is reported at
the key argument. A value with no compatible type for the selected field is
reported at the value argument. Unknown keys and partially compatible unions
leave these checks conservative.

For a call with several possible callable targets, argument diagnostics
require a known mismatch for each target. A mismatch shared by all targets
points to the relevant argument or call; different mismatches produce
a single warning at the call.

Open documents refresh their diagnostics after workspace scans, saved
dependency updates, changes to another open buffer's declarations, and
edits to metadata. The server coalesces these changes before updating
clients. Clients that support `workspace/diagnostic/refresh` receive a
refresh request. Push clients get updated results for open documents
between client messages, with repeated results suppressed.

`workspace/diagnostic` covers open buffers and indexed project files.
Dependency files under `vendor/` participate when opened in the editor.
The server reuses syntax errors, class references, and function references
from the index. When undefined-variable checks are enabled during indexing,
the index also stores candidate reads and the calls that might initialize
them through reference parameters. Workspace pulls resolve those calls
against the live index, so a signature change in another file takes effect
without parsing the caller again.
For checks that need more information, up to two background
workers read and parse closed files through a bounded queue. The server
checks those snapshots against the live index between client messages.
Local edits to an already open buffer invalidate its report and let the closed-file scan
continue. The workspace pull checks open buffers at the end. Changes to
cross-file declarations, diagnostic settings or the set of files cancel
an affected scan so the client can retry. Workspace pulls support
partial results and cancellation, and clear previous results for removed
files. A direct document pull also works for indexed closed files.

Return diagnostics inspect explicit returns in functions, methods and
closures, and the result expression of a typed arrow function. They apply the
strict-types setting of the declaration's file, allow PHP's weak scalar
conversions, and report incompatibility only when the inferred value cannot
satisfy the native type. An untyped or partially compatible value does not
produce a mismatch warning. A bare return in a typed non-void callable and a
return statement in a `never` callable are diagnosed separately. A typed
non-void body that can reach its closing brace without a value receives a
diagnostic at that brace. This includes `mixed` and nullable declarations.
Calls with native `never` types or matching `exitPoint()` declarations can
stop these paths. Unresolved callees and uncertain call effects in loops or
exception handlers are handled conservatively. Generator returns are outside
this check.

With `diagnostics.returnTypes` enabled, explicit return values are also
checked against compatible generic and alias-based PHPDoc contracts. This
includes documented iterator and array types and known fields of literal
arrays, including nested literals. Array shape checks compare the values of
fields present in a literal. PHPDoc-only contracts check explicit values.
Document and workspace diagnostics apply the same checks to closed files and
resolve imported aliases against the current index.

PHPDoc diagnostics check `@param` and `@return` on named functions and methods,
and `@var` on typed properties. They also read the `@phpstan-*` and `@psalm-*` forms
of those tags. The checks compare resolved native types with documented
union branches, literal types, array shapes, generic containers, and
callable signatures. Template bounds and conditional outcomes are reported
when they rule out compatibility. Unresolved aliases and classes are
handled conservatively.
Call diagnostics also compare documented array and iterable key and element
types, including nested containers and known iterator contracts. A partially
compatible union or a slot without type information stays quiet.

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
- `undefinedVariable` is skipped in scopes that use `include`, `require`,
  `eval`, variable variables, or a call that can resolve to the built-in
  `extract()`. Imports of that function are resolved before deciding which
  scopes to skip. Arrow functions capture by value at creation, so a write
  after creation cannot initialize a captured variable. The check follows
  each enclosing arrow in a nested capture and recognizes earlier writes
  through reference parameters and variables established by an `isset`
  guard. An explicit `use ($name)` reads the outer variable when the closure
  is created and reports a missing value at the capture. A `use (&$name)`
  capture can create the outer binding. Guarded reads
  (`isset`, `empty`, `??`, `??=`, `@`, `unset`), superglobals, by-ref output
  parameters and captured variables are never reported. `global $x` and
  `use ($x)` define the name from their statement onward, while `.=` and
  `++` read the old value before writing, so they warn on an undefined name.
  A read of unbound `$this` uses PHP's object-context rules. A bare
  `isset($this)`, `empty($this)` or `@$this` is allowed. Dereferencing
  `$this` in these forms can still fail, and so can null coalescing.
  At file scope, an include can inherit its caller's object binding.
- `typeErrors` parses parameter types at the declaration site, so `self`,
  `static`, `parent`, `\Global` and `namespace\` names resolve correctly. It
  understands scalar, class, union, intersection, nullable and DNF types
  (`(A&B)|null`), and accepts `mixed` for anything and `object`/`callable`
  where a class could satisfy them. Scalar conversions follow PHP's coercive
  mode by default, including numeric string literals; a call site in a file
  with `declare(strict_types=1)` instead requires an exact match (only `int`
  widens to `float`). Functions, constructors, instance methods and static
  methods are all checked. Argument binding detects missing required
  parameters, unknown names, repeated bindings and excess positional
  arguments for fixed internal signatures. User-defined functions can
  receive extra positional arguments. Literal unpacking participates when
  PHP's array keys can be determined.
  Known closures and arrow functions carry their parameter names, defaults,
  and types through local aliases. Signature help uses those declarations,
  and argument diagnostics also follow captured first-class methods.
  Closure calls can carry actual argument types through their return
  expressions, including reordered named arguments, defaults, literal
  unpacking, and named variadics. Members of the resulting type participate
  in completion and navigation.
  Direct closure calls preserve the creation-time types of by-value captures
  and the object binding of non-static closures. Returns through reference
  captures remain conservative.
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
`phpAnalyzer` (or `php-analyzer`) is accepted. Unknown or malformed settings fall back to
defaults.

| Setting | Default | Meaning |
| --- | --- | --- |
| `indexVendor` | `true` | index `vendor/` as a declarations-only dependency root |
| `exclude` | `[".git", "node_modules"]` | names skipped while walking |
| `extensions` | `["php", "inc", "phtml", "module", "install", "profile", "theme", "engine"]` | indexed file extensions |
| `maxIndexFiles` | `20000` | cap on indexed files; truncation is reported to the client |
| `maxFileSize` | `2097152` | larger files are open-document only |
| `shortOpenTag` | `true` | treat `<?` as an open tag |
| `phpVersion` | `"8.5"` | target release line for syntax diagnostics and builtin symbols |
| `formattingLayout` | `false` | allow PHP block and statement formatting to move source lines |
| `formattingEmbedded` | `false` | format static HTML tag spacing, CSS and JavaScript in PHP templates |
| `diagnostics.*` | all `false` | semantic diagnostics (table above) |
| `inlayHints.parameterNames` | `true` | parameter-name hints at call sites |
| `inlayHints.closureParameterTypes` | `true` | inferred parameter types for closures and arrow functions |
| `inlayHints.returnTypes` | `false` | return-type hints on declarations |
| `builtins` | `true` | offer builtin functions, classes and constants |
| `documentRoot` | workspace root | base path for document links |
| `codeLensCommand` | unset | client command receiving Code Lens locations |
| `storagePath` | unset | absolute, initialization-only path for persistent index storage |

Changing an index-affecting setting (`exclude`, `extensions`, `indexVendor`,
`maxIndexFiles`, `maxFileSize`, `shortOpenTag`, `phpVersion`) rescans the roots.
Changing `shortOpenTag` or `phpVersion` also reanalyzes open documents.

`.module`, `.install`, `.profile`, `.theme`, and `.engine` files
participate in discovery and file watching by default. The disk index checks
for a PHP opening tag before accepting them. The bundled extension recognizes
a PHP tag on the first line when the suffix has no editor association. The
editor's shell association for `.profile` takes precedence. Scope
`files.associations` to the PHP profile files you edit,
for example `"files.associations": { "**/profiles/**/*.profile": "php" }`.

`phpVersion` accepts PHP 5.3–5.6, 7.0–7.4 and 8.0–8.5. A patch version such
as `"7.4.33"` selects its release line. The bundled extension uses
`"phpAnalyzer.phpVersion": "7.4"` in workspace settings. Completion, hover,
signature help, navigation and semantic analysis use the selected builtin
catalog. Enable the relevant semantic diagnostics, such as
`diagnostics.undefinedFunction` or `diagnostics.typeErrors`, to see unavailable
functions or mismatched signatures reported. The selected release applies to
all roots in the server session, and the persisted index checks it when
restoring file snapshots.

Syntax diagnostics use a PHP 8.5 grammar and check introduction versions
for recognized language features. A `php-version-syntax` error highlights the
construct and gives the required release. Examples include `match` and
nullsafe access in 8.0, enums and first-class callables in 8.1, readonly
classes and disjunctive normal form types in 8.2, typed class constants in 8.3,
property hooks in 8.4 and the pipe operator in 8.5. Symbols in those
constructs remain available for navigation, completion and other editor
features. Compatibility errors work in open buffers and workspace
diagnostic pulls.

`(unset)` receives a deprecation warning starting in PHP 7.2 and `(real)`
starting in PHP 7.4. PHP 8.0 and later report both as removed. PHP 8.5 also
warns on `(double)`, `(boolean)`, `(integer)` and `(binary)`. The editor
retains types and navigation through the cast operands. It offers quick fixes
for casts with canonical equivalents, such as replacing `(real)` with
`(float)`. Replacing `(unset)` with `null` would omit evaluation of the operand.

Through PHP 8.4, `void` can be a constant inside parentheses, including
`echo (void)`, `consume(void)` and `if (void)`. The editor resolves that
constant in those contexts. On the same target, a standalone `(void) consume()`
receives the PHP 8.5 requirement when the earlier grammar cannot parse it.
In files with many newer casts, bounded recovery can fall back to a generic
syntax error.

The editor recognizes older identifier uses of `fn` before PHP 7.4,
`match` before PHP 8.0 and `readonly` before PHP 8.1. This includes
declarations, types and calls such as a function named `match` in a PHP 7.4
project. When `fn(...)` can be a call used as an array key, the older
target takes precedence over arrow function syntax. The editor also parses
PHP 7 curly-brace offsets such as `$text{0}`, including in interpolation.
The PHP 7 name rules accept whitespace and comments between namespace
segments in declarations, imports and references. They also interpret
`new\Vendor\Item()` as object construction as PHP 7 did. Formatting retains
the written braces and namespace spacing. Symbol rename and namespace moves
preserve comments inside qualified names. These checks cover selected
historical grammar differences and language feature introductions.
Compile-time restrictions and other historical syntax still need coverage.

`storagePath` is an initialization-only option. When it is an absolute path,
the server stores its prepared workspace index below `storagePath/php-analyzer-index`
and reuses it after a restart. Clients should put this directory in their
workspace storage area rather than in the source tree.

The bundled editor extension exposes server settings under `phpAnalyzer.*`.
`phpAnalyzer.serverPath` selects the executable and is client-only; it is not sent to
the server. The remaining `phpAnalyzer.*` settings map to the server settings above.

## Workspace indexing

After `initialized` the server walks every workspace root with the configured
exclude list and extension set, and adds `vendor/` when `indexVendor` is on.
Background workers discover files across workspace directories in parallel
and queue shallow paths first, with a stable order at each depth. A walk that
reaches the configured cap uses the ordered traversal to select the same
subset of files. Discovery workers merge their local file lists at the end
of the walk. The priority queue stores one file inline per distinct stem and
releases stem and filename-alias entries as their files are dispatched.
Workers read and parse closed files and retain the facts and
UTF-16 ranges the index needs. They release source text and transient
analysis before constructing the symbol and reference posting tables.
Each background scan runs one source analysis at a time for uncached files
of at least 512 KiB. Smaller sources and cache hits use the normal worker
pool. Cold scans queue test files of that size after the first 128 source
files so their temporary parser allocations occur while the index is
small. On-demand navigation still raises the priority of requested files.
After the syntax tree is released, the index moves substantially
overallocated declaration and reference arrays into smaller buffers. Member
and receiver names use boxed strings, and a single literal string argument
fits directly in its shared record.
Clients can pass an absolute `initializationOptions.storagePath` in their
own workspace storage area to persist prepared disk files. On restart,
workers rediscover files, read current Composer metadata, and compare the
source contents, analysis options and build fingerprint before restoring
each snapshot. Open buffers are still analyzed from editor text. Missing,
unreadable or corrupt entries fall back to parsing. The client can remove
the `php-analyzer-index` subdirectory to reclaim the storage.
Snapshots preserve sharing between deferred types and callback expressions.
A bounded background queue appends batches to a private cache file. A
restart reads the complete batches, and the writer repairs a partial tail
before appending. At 256 MiB the writer keeps the latest snapshot per file
key and atomically replaces the pack. When those snapshots exceed the cap,
it evicts the oldest entries and leaves room for later edits. Existing
readers can finish using the previous pack. If the queue fills or another
process owns the writer lock for the same storage directory, the server can
skip cache writes and build those files from source next time. Clean exit
drains queued writes.
The message loop takes prepared files from a bounded queue and gives queued client
messages priority between publication slices. Large scans install at most 512
postings per slice, even if one symbol has many references. Requests see a
new file once all its postings are ready. The symbol table grows one shard at
a time as new keys arrive and reuses stored key hashes during growth. The
path lookup stores file IDs and uses the paths owned by the indexed files.
Reference spellings share short names with other indexed records, preserving
their original bytes in snapshots. Watched-file updates and fallback polling
prepare their changes off-thread and use the same queue.
Disk updates also count the shared posting lists affected by a replacement
or deletion. A small file can therefore be staged when it references a
frequently used symbol. At the switch, old records become invisible before
cleanup scans the affected lists in slices of at most 512 postings. A
superseded staged update uses the same cleanup path.
Open buffers are analyzed in notification order so subsequent requests see
the latest edits. Replacing a buffer with costly shared posting lists
publishes its new records immediately and queues cleanup of the old records
between requests. Closing a buffer hides its unsaved index records before the
disk version is loaded and can use the same deferred cleanup.
A ready disk update within the publication budget can publish between
cleanup slices without waiting for the old postings to be removed.
A workspace-folder notification applies all added and removed roots in one
rescan. The rescan reuses existing analyses for unchanged open buffers and
skips their saved copies in the scan queue. The worker retires the previous
index before building the replacement. Opening a document gives matching class filenames
priority in the remaining scan queue. Hints from open documents are merged
before the next scheduling pass, with a limit of 512 distinct classes per scan.
A match between the namespace segment
and parent directory raises that priority. When workers discover a prioritized
class's parents, interfaces or traits, they promote matching files as well.
The scan queue looks up candidate filenames for each new class hint and
preserves its current order among files of equal priority. Hyphen-separated
filenames can match underscore-separated class names, with optional
`class-`, `interface-`, `trait-`, or `enum-` prefixes. These matches rank
below exact filename matches. Composer autoload-file hints can also reorder files.
Composer classmaps and PSR-4 or PSR-0 paths take priority over filename
matches. During startup, unresolved function references can also promote
Composer's autoload files. The server reads root `composer.json` and the static
maps under `vendor/composer`. If the generated maps are present and multiple
workers are available, the server reads the maps alongside file discovery.
The maps guide scheduling for files accepted by the workspace scan. The
server parses the maps without executing PHP.
Navigation resolves declarations through the index. Definition and reference
requests use stored ranges for indexed disk files. Large range groups use
binary search and retain the original lookup order for overlaps. Reference ranges are
stored for files outside `vendor/`. Definition, Declaration, Implementation,
Find References and Rename can start from an indexed declaration or
reference in a closed file. Type Definition can use indexed declarations,
class names, property types and recorded function or method calls.
Type Hierarchy uses indexed inheritance edges and the stored full declaration
and selection ranges. Closed-file results check freshness once per destination
file. Preparation can use the stored cursor ranges in indexed project files.
The index packs common declaration ranges into 12 bytes per declaration.
Multiline bodies store their line offsets relative to the declaration name.
Large positions and spans retain their full UTF-16 coordinates.
Call Hierarchy reuses indexed calls and their ranges for closed project files.
Declaration preparation also uses stored ranges. Closed vendor files can
read the source once to recover ranges for direct call sites.
Zero-argument calls and calls whose return contracts are independent of
the supplied arguments can resolve from the index. For argument-dependent
calls and local variable operations in project files, a background worker
analyzes the requested file. The server reuses up to four recent analyses
covering at most 1 MiB of combined source, or one larger file within the
workspace file-size limit. A cached request can complete while another file
is being analyzed. Reuse checks the published index revision and disk stamp.
Local definition, references and rename follow lexical bindings and captures.
Renaming a non-variadic parameter in a named function, method or constructor
also edits explicit named arguments in indexed callers. It follows function
imports, first-class callables, inherited methods and constructors, and
attribute arguments. Prepare Rename and Rename can start on the parameter
or the named argument, in either an open buffer or an indexed closed file.
Every callable alternative must resolve to the same declaration or the same
workspace override group. Renaming an interface or overriding method's parameter
updates the corresponding slot throughout the group, including implementations
that use a different parameter name. A named argument can also start the
rename when it uses an implementation's spelling on an interface-typed
receiver. The server loads a closed target on the
background navigation worker, analyzes additional closed declarations during
rename, and checks the saved source versions before returning edits.
It requires the workspace scan and pending
disk refreshes to finish. It refuses edits when a caller would be
ambiguous, uses uneditable argument unpacking, belongs to a dependency, or already
supplies the destination name. The edit also updates parameter names in
the declaration's attached PHPDoc, including parameter and output tags,
assertions, and conditional return types. Trait parameters follow composition,
including `insteadof`, chained `as` aliases, and contextual calls on trait
receivers. A trait method or alias that implements an interface joins the
interface's parameter rename group. Groups with dependency declarations,
conflicting parameter slots, or dispatch outside the group are rejected.
Abstract trait requirements join the implementations that satisfy them,
including inherited methods and aliases of the requirement. Private
implementations join the requirement in their declaring scope, with private
method dispatch resolved in the call's scope or the first-class callable's
creation scope. A promoted constructor parameter renames its property,
local uses, and named arguments together. The server checks the class
hierarchy for property collisions and follows statically resolved property
accesses, including literal names in braces. It refuses ambiguous
property accesses and computed property names on a known related receiver.
Closure and arrow parameters can be renamed in open or indexed closed files,
including from an explicit named argument through a tracked local alias.
The edit includes the parameter's PHPDoc and captured uses of the binding.
Escaping or ambiguous closures, file-scope aliases, uneditable unpacking and
variadic parameters are outside this analysis. Related constructors with
separate parameter lists are outside the current parameter rename support.
In closed files, local rename rejects global bindings,
dynamic scopes and name collisions. Responses check the saved source version.
The four jump requests check their indexed destinations against disk.
Go to Definition on a named argument jumps to the exact parameter of a
project or builtin function, method or constructor, or a known closure. It
uses PHP's case-sensitive parameter names and returns each matching declaration
for union receivers. In closed project files the background worker resolves
the call. Builtin destinations point to the parameter token in the PHP stub.
Rename reads source spelling to preserve qualifiers and rejects the edit
if a hit file no longer matches
the indexed version. A document outline uses indexed declarations
when the closed file still matches the indexed disk metadata.
A file watch notification immediately hides the outdated definitions and
references of a closed file. Its new definitions and references become
available when the background refresh publishes the current disk snapshot.
The server cleans up old postings in slices between requests. An open
editor buffer keeps supplying its own symbols until it closes.
Literal `class_alias()` registrations in file-level statements resolve class
and member navigation through the original declaration. The index follows
alias chains in inheritance and checks for competing declarations and
namespace shadowing.
Both names may be `::class` expressions. The source may also be a plain
string passed to an explicitly resolved built-in call. Class renames update supported source
literals while keeping the published alias name. Calls using a computed
name, a conditional registration, or disabled autoload require runtime knowledge.
In a construction expression, definition on the `new` keyword opens the
resolved constructor when one is available. Definition on the class name
opens the class declaration.
Method completion, navigation, signature help and type inference resolve trait
`insteadof` and aliases, including aliases of methods passed through nested
traits. Completion inserts the alias spelling and shows the composed
signature. Visibility adaptations apply to completion and signature help
through nested traits and inheritance. Definitions open the original method
declaration. A method
selected with `insteadof` waits for its preferred trait to be indexed.
References and rename track each trait alias separately, including its
declaration, inherited calls, and the source side of forwarding clauses.
Rename checks for collisions and existing method contracts before editing.
Anonymous classes support constructor navigation, signature help, named
argument completion, argument diagnostics and call hierarchy. Their methods
are scoped to the file rather than exposed as workspace functions.
Anonymous objects also participate in member completion and navigation,
including inherited members, promoted properties and method return types.
The document outline groups their members under an anonymous class.
For functions and methods without a return annotation, the index can infer
returns from straight-line bodies, conditionals, loops, switches and
try/catch/finally blocks. It accounts for case fallthrough, nested jumps
and finally blocks that replace a pending return. Values that depend on
bindings changed across iterations or cases are inferred conservatively.
The same rules apply when a factory returns an anonymous object from a
closed file.
For local-variable receivers, the index preserves the type at the member
access. References, rename and incoming calls can follow those assignments
in closed files and resolve deferred method returns against the live index.
Reference searches look up resolved class, function and constant names in
the index. Member searches use indexed names to find candidates, then resolve
each candidate's receiver to distinguish same-name members. Indexed call chains
keep their inferred receiver expressions so definitions, references and rename
can resolve methods after the rest of the workspace is indexed. Repeated
uses of a receiver within the same flow state share deferred type data.
Progress is reported through `$/progress` when the
client supports work-done progress, otherwise through `window/logMessage`; a
`maxIndexFiles` truncation raises `window/showMessage`.

- **Open documents are authoritative.** Their in-memory analysis overrides the
  index; a closed document is re-read from disk (and dropped from the index if
  it no longer exists).
- **Vendor files** contribute declarations to navigation, hover and
  completion, and forward calls to exception inference. Find References,
  Rename and incoming call hierarchy skip uses inside `vendor/`.
- **Incoming call hierarchy** indexes calls with known targets and their receiver types
  and source spans. Receiver types that depend on other files are resolved
  against the live index. Trait aliases and constructor aliases are traced
  to their original method, and `insteadof` determines which call sites
  belong to each implementation. Creating a first-class callable is a symbol
  reference. Invoking it through a local variable is a call when its target
  can be resolved. The server reads source for matching call
  sites to calculate their UTF-16 ranges.
- **Multiple roots** may be added and removed at runtime.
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
build.rs      builtin symbol table from pinned declaration stubs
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
cargo test -p php-analyzer                        # the server alone
cargo fmt --all --check
cargo build --release 2>&1 | grep -c warning   # must print 0
```

`crates/php-analyzer/tests/protocol.rs` drives the server through
`Connection::memory()`: initialize, open clean and broken documents, assert
diagnostics, completion, cross-file definition/references/rename, hover and
semantic token round trips. `tests/fixtures/project/` is a small namespaced
project with traits, inheritance, enums, closures, promoted properties and a
vendor-like directory.

The server is also checked end to end with scripted JSON-RPC sessions over
stdio. The [CI workflow](../.github/workflows/ci.yml) checks formatting and runs
a `-Dwarnings` release build and the language server tests on branch pushes,
version tag pushes, and pull requests. The job covers `php-analyzer` and the frontend
crates. When the shared lexer, parser or AST changes, also run
`tests/run.sh` and `scripts/diff_parser.py` with the
[pinned PHP reference](php-8.5.14-upgrade.md).

### Builtin definitions

The server embeds the PHP stubs used to build its symbol tables. Go to
Definition writes the requested stub into a private, per-server directory
under the system temporary directory and returns an ordinary file URI.
The server removes this directory on shutdown.
The build checkout is unnecessary at runtime.

### Formatting

Document and range formatting normalize PHP indentation and spacing. The
parser distinguishes ternary operators from nullable types, bitwise operators
from references and compound types, and return-type and named-argument colons
from statement labels. The formatter also normalizes closure signatures and
spacing before call and declaration parameter lists. It indents switch case
bodies and colon-delimited control structures, including across PHP tag
boundaries in templates. Formatting reuses grammar roles collected during
open-buffer analysis. Disk indexing skips this collection.
The default preserves token text and source line numbers. Set
`phpAnalyzer.formattingLayout` to `true` to place declaration braces and split
block bodies and adjacent statements across lines. Layout also separates the
opening tag, a file-level docblock, simple declare statements, namespace
declarations, and groups of class, function and constant imports with blank
lines. It also separates adjacent statements around block comments while
keeping trailing comments with the preceding code. Import statements retain
their source order. The formatter normalizes
spacing within grouped imports, around declare directives and after
declaration modifiers. Calls and declarations with an already split argument
or parameter list put each item on its own line. A newline inside a nested
array or closure leaves the outer list inline. Already split control
headers place the first expression and closing delimiter on separate
lines, and multiline `for` headers place their clauses on separate lines.
Mixed Boolean operator breaks use a consistent side within a control condition
when adjacent comments allow it. A range edit moves a break only when the
selection includes both gaps around the operator.
Wrapped interface lists indent one name per line, with the opening brace
on its own line for named and anonymous types. Layout can change diagnostic
and backtrace line numbers. Buffers with `__LINE__` or PHP closing tags use
line-preserving formatting. Range edits stay inside the requested selection.
Set `phpAnalyzer.formattingEmbedded` to `true` to normalize HTML tag spacing,
format static CSS in `<style>` and `style` attributes, and format JavaScript
in static `<script>` blocks. Static unquoted CSS values are quoted when
formatted. This changes template output whitespace.
Script and style blocks can also format around PHP short echoes whose output
can be determined statically. This includes quoted strings and integer literals,
string concatenation, and integer arithmetic with `+`, `-`, `*` and `%`
whose intermediate values fit both PHP integer widths. The formatter
substitutes the result for analysis and maps its edits to the selected
static text. JavaScript blocks can also format around a PHP short echo that
emits one value through the builtin `json_encode()` with `JSON_HEX_TAG` and
`JSON_THROW_ON_ERROR` on PHP 7.3 or later. The formatter checks that the output
occupies a complete JavaScript value position, such as an initializer, object
property value, array element or argument. Range edits preserve each echo
and target only the selected script text. This mode expects the encoding call
to emit the JSON value alone. CSS echoes still require statically known text.
CSS and JavaScript range formatting can apply changes inside a partial
selection. The formatter works on the full block for context and checks that
the projected changes preserve the full formatter result. Partial selections
and regions with PHP echoes have a 256 KiB limit on formatter input and output.
Quoted `style` values also support partial selections and statically known
short echoes. Unquoted style values need to be selected in full. Buffers with
`__LINE__` or `__halt_compiler()` skip embedded formatting.

### Namespace rename and PSR-4 file moves

Clients that advertise rename resource operations receive versioned text edits
followed by a file move when the class is alone in a file matching the
workspace Composer PSR-4 mapping. Case-only changes use two ordered moves
through an unused sibling path. Existing destinations are rejected.
Other clients receive the symbol edits through the ordinary workspace edit.

Rename a namespace at its declaration to move the classes, functions and
constants declared in that block. Other declarations in the same namespace
stay in place. The server updates native references and imports, including
function and constant aliases and mixed grouped imports. Calls that used a
global fallback keep that binding when the new namespace has a local symbol
with the same name.

For a single class-like declaration in a matching PSR-4 file, the server
uses Composer's destination mapping and sends the file move after the
versioned text edits. The client applies the move and creates missing parent
directories when its rename operation supports that. The server rejects
occupied destinations, ambiguous declarations, moves outside the workspace,
and required file moves when the client lacks rename resource operations.
Namespace refactoring needs a complete index and valid syntax in the files
it edits. PHPDoc type spellings and dynamically resolved names still require
separate edits.

### Implement abstract methods

The code action generates missing project interface and abstract method
skeletons. It resolves types in the contract's namespace, preserves static,
reference and variadic signatures, and uses a throwing body until implemented.
Conflicting signatures and defaults that depend on declaration context can
suppress the action.

### Generate PHPDoc

The Generate PHPDoc code action is available on undocumented classes, methods
and functions. Functions and methods use declared parameter and return types
when available, infer types from explicit return expressions, and include
known exception types from throw expressions and explicit `@throws`
annotations on resolved functions, methods and constructors. When a
declaration lacks an exception annotation, the action follows its indexed
throw expressions and calls, including recursive calls across closed
project and vendor files. Each call site applies its own catch and finally clauses.
Catch clauses suppress matching exceptions and their subtypes inside their
try bodies. A finally block that always exits suppresses pending exceptions
from the try and catch bodies. Call graph analysis is bounded to keep the
action responsive. Resolved callable targets include invokable objects
and alternatives from conditional expressions, match expressions, and
branch assignments. Unknown targets can leave exceptions unresolved.

### Workspace symbol search

Search by short name or by namespace and name, such as
`Symfony\Component\HttpFoundation\Req`. The name accepts prefixes,
substrings and camel-case or underscore initials. A trailing backslash
lists symbols in that namespace and its children. A leading backslash on
a short name, such as `\WP_Query`, restricts the search to global symbols.
Results include their namespace so clients can distinguish same-name symbols.
Builtin results open the bundled PHP stub when a source location is available.
Use `Class::member` to search declarations on a class, trait, interface or
enum. `Class::` lists its declarations, and `Class::$name` filters to
properties.

### PHPDoc methods

Class-level `@method` annotations provide static and instance method
completion, parameter signatures and named argument completion, hover,
definition jumps to the annotation, and return types for subsequent calls.
They follow inheritance and generic bindings in the declaring class context.
Concrete declarations take precedence. Annotations remain separate from the
declarations that participate in rename and override resolution.

### PHPDoc mixins

Class-level `@mixin` declarations contribute members to completion, signature
help, hover, navigation and member diagnostics. The name is resolved using
the declaring class's namespace and imports. Declared and inherited members
take precedence, and mixin cycles are handled.
Type inference substitutes the receiver's template bindings into mixins such
as `@mixin Repository<T>` and `@mixin T`. The projected types carry through
method returns, property reads, contextual callback parameter hints, member
completion and definition lookups.

### PHPDoc type aliases

Class-scoped `@phpstan-type` and `@psalm-type` aliases can describe generic
types and array shapes, including shapes written across several lines.
`@phpstan-import-type` and `@psalm-import-type` resolve the source class in
the importing class's namespace and accept an optional `as` name. Classes
and aliases inside the imported type resolve in the source class's context.

The server expands aliases in method returns and return-value diagnostics,
property reads, parameter types inside documented callback signatures, and
generic argument checks.
Within a method body, aliases can refine `@param` and assignment-local
`@var` types. This includes nullable parameters, variadics and alias
projections into array shapes. Parameter refinements must fit any native
type. If the annotation resolves to an unknown type, the server uses the
native parameter type or the inferred assignment type where available.
The server reads the current indexed declaration, including unsaved changes
to open providers, for open and closed consumers.

A callback parameter can name an entire signature alias, such as a local
`@phpstan-type Mapper callable(Item): Output` referenced by `@param Mapper
$callback`. The method's `@template Output` can bind to the callback result.
Imported signatures use the provider's namespace, imports and local alias
types. An annotation may include a nullable alternative, and inference
requires one unambiguous callable signature.

Calling a parameter or assignment-local variable typed with a callable
alias propagates its documented return type. Signature help displays declared
names, optional parameters and variadics. With `diagnostics.typeErrors`
enabled, argument checking uses the documented signature to identify
binding errors and proven type mismatches. Name-based binding checks require
the parameter names to be present in the annotation.

With `diagnostics.typeErrors` enabled, passing a known callable to a
documented signature also checks whether it requires too many arguments,
requires references the contract does not provide, rejects a documented
input type, or returns an incompatible type. The check can resolve closures,
function names, method references and invokable objects. It reports a
mismatch for alternative callback targets only when each target is known to
violate the signature.

The check follows documented signatures inside callback parameters and
return types. For example, `callable(callable(int): string): void` promises
to supply a callback that accepts an integer. A consumer that invokes the
supplied callback with a string needs a different signature. Nested checks
also compare return alternatives, optional parameters, references and
variadics. A class-scoped alias can supply an inner signature and is read
from its current defining file.

The input check is contravariant and the return check is covariant. A
callback that accepts only a child class cannot satisfy a contract that
may supply any parent instance. A callback returning the child can
satisfy a contract that expects the parent. The comparison accounts for
known interface inheritance, boolean and string literals, constrained
class names, generic containers and declared template variance. A
compatible PHPDoc refinement can narrow the native type used in the
comparison. Unresolved declarations can leave compatibility unknown.

Array-shape contracts distinguish required keys from optional keys. For
example, a callback that needs `array{id: int}` cannot satisfy a caller
that may pass `array{id?: int}`. Return types are checked in the opposite
direction. Field contracts also apply inside shapes and generic containers.
Additional keys are accepted. An open shape marker (`...`) does not
guarantee the presence of any named key.

For class and interface intersections, every member of the expected
intersection must hold. A concrete class in the workspace can establish a
gap when it satisfies the supplied type and fails the expected type. For a
union of intersections, that class must fail every alternative.

For a factory with a known body, the server can infer an inner signature
from a returned closure, arrow function or first-class callable. It
follows local aliases and reachable return paths, including returns
replaced by `finally`, and reads factory bodies from the workspace index.
Explicit nested PHPDoc signatures take precedence. An unresolved return
target or an overridable factory method can leave the signature unknown.

Factory inference follows calls to other functions, closures and methods
whose implementation can be determined. It carries callable arguments
through parameters and local aliases, including reordered named arguments
and calls on forwarded factory arguments. It can bind a statically known
array passed with `...`, including literal array spreads and unions.
Integer keys supply positional arguments in array order. String keys
supply named arguments according to the configured PHP version. The
server follows local arrays through assignments, nested blocks and
`if`/`elseif`/`else` branches. At a join, the paths that can continue
must agree on the tracked argument order, names and callable values.
Assignments from ternary expressions can also retain an agreed array.
The server resolves global or class constants from the current index,
including constant offsets and arrays of callable strings or public static
method pairs. For PHP 8.5, it also reads the signatures of static anonymous
functions and first-class function and static method callables in constants.
It uses the declaring file's imports and the method capture's lexical scope.
Trait method captures bind to the class that composes the trait. When the
configured PHP target predates 8.5, the editor reports the constant
expression's minimum release and keeps the buffer navigable.
[PHP 8.5 feature guide](https://www.php.net/releases/8.5/en.php)

Calls and writes that can change a local array can leave its contents unknown,
as can recursive calls and dispatch that depends on the runtime class.

The same factory inference applies to ordinary calls such as
`$handler = make(); $handler(value: 'draft')` and
`make()(value: 'draft')->preview()`. Signature help and named-argument
definition use the returned callable. Its result supplies type definitions
and member completion, including the available members of each inferred
return type when the factory can return several callables. A supported
PHPDoc return signature supplies parameter and result types. Navigation to
a parameter requires a concrete declaration.

`Closure::fromCallable` preserves the signature of a resolved function,
method, invokable object or existing closure. This applies to known callable
strings and arrays, named and unpacked arguments, and wrappers that forward
the callable. Method access is checked in the scope that executes the
conversion. An existing closure keeps the target it already captured.
The first-class callable expression `$object(...)` also retains the
signature of a resolved invokable object, including one returned by a factory.

Indexed constants also retain callable signatures for ordinary calls,
such as `(HANDLER)($value)` and `$handler = HANDLERS['save']; $handler($value)`.
Signature help and named-argument navigation use the original declaration,
and the returned type feeds completion and type-definition requests. A local
copy remains usable while its assignment can be followed without an intervening
write or call that may change it through a reference.

Find All References and incoming and outgoing call hierarchy follow invocations
through indexed constants and factory results to their function or method
declarations. Find All References also includes calls at file scope. A
reference search from a parameter includes its argument labels across files.
Rename works from the parameter or an argument label when the affected
declarations can be edited together. These queries work with closed callers
and follow unsaved changes in factories and constant providers. Parameter
rename checks that indexed dependencies are current and rejects ambiguous
bindings. An unpacked argument blocks a rename when it may contain an old name
or the proposed name. Literal arrays and current constant arrays supply exact
keys where they can be resolved. The fully qualified builtin `\func_get_args()`
supplies positional values. Calls through unresolved targets participate in the
same check.
On PHP 8 and newer, builtin `call_user_func` and `call_user_func_array` calls
carry the named-argument binding to their callback. Go to Definition and rename
work from explicit labels and editable keys in inline array literals. The
index resolves function imports and namespace fallback before treating a call
as builtin forwarding. A chain of known builtin forwarders carries those same
source keys to the final target. Constants and factory results can supply the
forwarder when all resolved branches identify the same builtin. The server
also follows `[$closure, '__invoke']` and explicit `->__invoke()` calls when it
can verify the captured callable. This includes local aliases and callable
arrays returned by indexed factories. It checks the current index before
navigating or editing those keys. A changed provider, a write to a callable
array, an ambiguous hop, an opaque intermediate array or the analysis limit
can block rename when the chain might supply an affected key.
Renaming a parameter of a public instance `__invoke` updates matching parameter
slots in interfaces and implementations and named arguments in direct object
calls, explicit method calls, first-class callable captures and
`Closure::fromCallable` results. Renaming a function captured with `first(...)`
updates the capture or its import. An indirect call through a name written as a
string requires editing that spelling with the declaration.
For `__invoke` parameter renames, a native `string` parameter or a current
native `string` return can establish that a dynamic call uses a function or
static method name. This includes a string captured by a closure when the
index can verify that intervening calls preserved it. Unknown writes, stale
providers and object-valued branches keep the caller in the rename check.

### PHPDoc value projections

`value-of<T>` projects the union of value types from a closed array shape
or the value slot from a generic array or iterable. The operand can be a
template bound by a call. `value-of<Class::ARRAY_CONST>` and ordinary array
offset reads use indexed constant expressions. This includes nested arrays,
constant references, integer arithmetic and string concatenation, and
array spread. String keys keep their position when a later value overwrites
them, and spread renumbers integer keys according to the selected PHP release.
The workspace resolves these expressions against current declarations, including
closed files. Unknown spreads and circular references leave types unresolved.
`value-of<BackedEnum>` uses known integer or string backing values and falls
back to the declared backing type. The projections participate in return
inference and opted-in argument and explicit return checks.

### Workspace metadata

The index reads `.phpstorm.meta.php` files and PHP files in directories with
that name. Within `namespace PHPSTORM_META`, `override()` can refine a
function or method return using an argument type, a homogeneous array's
element type, or a map from a literal argument to a return type. Map keys
can be strings, integers, `::class` expressions, or references to indexed
global and class constants. A global constant can be declared with `const`
or with an unconditional, top-level `define()` and a literal name.
Constant keys are compared by their statically known value, so a literal
argument or an inherited constant with the same value can select the entry.
Values can be `::class` expressions or type patterns, including unions and
empty-key fallbacks.
Patterns can substitute the literal argument for `@`. Maps on
`__get()`, `__call()` and `__callStatic()` can use the requested member name.

These rules are read statically and constrained by the target's native return
type. Conflicting rules for one target leave ordinary inference in effect.
Unresolved constant keys or competing return patterns for the same key
leave ordinary inference in effect.

`expectedArguments()` suggests string and integer literals, global constants,
and class constants in the specified argument slot. Named arguments use the
declared parameter order. Comma-separated lists and bitwise flag lists can
include `argumentsSet()` references to `registerArgumentsSet()` declarations
elsewhere in the workspace. Suggestions preserve the active string quote
style and edit only the selected value or flag operand. The index refreshes
rules and sets independently as their files change.

`expectedReturnValues()` uses the same literal, constant, and named-set
syntax. For a direct comparison, completion suggests values declared for
the function or method call on the other side. This works with the call on
either side, including parenthesized calls and an unfinished value.
The directive supplies editor suggestions while return type inference
continues to use the declaration and its return contracts.

`exitPoint()` declares that a resolved function or method call terminates its
path. An optional list of literal arguments or constant references limits the
rule to matching calls. Named arguments match their declared parameter slots.
With `diagnostics.unreachableCode` enabled, statements after a guaranteed exit
receive an unnecessary-code hint. Native `never` returns and explicit PHP
exits also participate. Loop bodies and exception handlers are checked within
their own statement blocks. The diagnostic currently treats nullsafe calls
and paths crossing loops or exception handlers conservatively.

### HTML completion

PHP templates offer HTML start- and end-tag completion and common global and
element-specific attribute names. Attribute suggestions exclude names already
written earlier in the tag. Common enumerated values such as form methods,
input types and image loading modes also complete. PHP expressions, comments
and script or style bodies are excluded from HTML suggestions.

Embedded CSS in `<style>` blocks and `style` attributes offers completion
for common properties and selected keyword values. CSS completion and
selector navigation use the output of statically known PHP short echoes,
including selectors and values built from several written or echoed parts.

JavaScript script bodies offer keyword, browser global, and selected
`document` and `console` member completion before and after PHP interpolation.
Known short echoes can supply part of a browser method name or DOM selector.
Navigate from either written side of a selector to an HTML ID or class. A
class name in a mixed attribute can be resolved when written whitespace
separates the name from the PHP. Completion edits affect only the written
CSS or JavaScript suffix, preserving the echo and its contribution. For
example, `display: <?= 'gr' ?>i` can complete to `grid` by replacing `i`
with `id`. Comments, selectors with unknown PHP output and JSON script
bodies are outside these requests.

### Document links

Link targets include quoted local `@see` paths and static include or require
expressions using string literals, concatenation, parentheses, `__DIR__`,
`__FILE__`, or `$_SERVER['DOCUMENT_ROOT']`. Set `documentRoot` to an absolute
path or a path relative to the containing workspace root. The workspace root
is used by default.

Static HTML `href` and `src` attributes in PHP templates link to existing
local files. Relative URLs use the template directory, and root-relative
URLs use `documentRoot`. Query strings and fragments are excluded from the
filesystem lookup.

### Debugger inline values

The server provides case-sensitive variable lookups for a client's stopped
stack frame. It uses the source scope at the stop position and suggests the
last visible occurrence of each variable within the requested range. The
debugger supplies the runtime values.

Clients with the `editor.inlineValues` setting can enable it with
`"editor.inlineValues": "on"` alongside a PHP debug adapter session. A Lua
debugger integration can combine the LSP lookups with the frame's debug
adapter variables and display them as virtual text.

### Code Lens

Set `codeLensCommand` to an editor command that takes the source URI, source
position and an array of target locations. Lenses resolve reference counts,
implementations, overrides, parent methods and trait users on demand. For
the bundled extension, enable `phpAnalyzer.codeLens`. The default is off.

With the Lua LSP client, add `codeLensCommand = 'phpAnalyzer.showLocations'` to `init_options`
and register a handler that opens the targets in the quickfix list.

```lua
vim.lsp.commands['phpAnalyzer.showLocations'] = function(command, context)
  local client = vim.lsp.get_client_by_id(context.client_id)
  local items = vim.lsp.util.locations_to_items(command.arguments[3], client.offset_encoding)
  vim.fn.setqflist({}, 'r', { title = command.title, items = items })
  vim.cmd.copen()
end
```

Run `vim.lsp.codelens.run()` with the cursor on a declaration.

### Stdio benchmark

```bash
cargo build --release -p php-analyzer
python3 tests/bench/lsp.py
```

To compare two binaries, set `LSP_COMPARISON_COMMAND` to the second server's
stdio command and `LSP_COMPARISON_VERSION` to the version recorded in its
results.

Use the same framework checkouts for both servers. The benchmark results
refer to these corpora by the labels below. The selectors are the literal
arguments accepted by `--corpus`.

| Corpus label | Selector | Source revision |
|---|---|---|
| Collections | `laravel` | `v12.0.0` (`bd8aeb64`) |
| Components | `symfony` | `v7.3.0` (`5babe8da`) |
| CMS | `wordpress` | `6.8` (`6ba3d560`) |
| MVC | `codeigniter` | `v4.7.6` (`37bf5856`) |
| Module files | `drupal` | `11.4.14` (`2d587c53`) |

Prepare the collections, components and CMS checkouts under
`target/lsp-corpora/`, then run both servers.

```bash
mkdir -p target/lsp-bench-results
for workload in classes calls chains framework recovery middle-recovery edits; do
  python3 tests/bench/lsp.py --runs 5 --queries 50 --timeout 90 \
    --workload "$workload" --all-startup-probes \
    --corpus laravel target/lsp-corpora/laravel \
    --corpus symfony target/lsp-corpora/symfony \
    --corpus wordpress target/lsp-corpora/wordpress \
    --command 'target/release/php-analyzer --stdio' --command-version 0.1.0 \
    --command "${LSP_COMPARISON_COMMAND:?set a comparison command}" \
    --command-version "${LSP_COMPARISON_VERSION:?set a comparison version}" \
    > "target/lsp-bench-results/$workload.jsonl" || break
done
```

The MVC and module-file workloads use pinned source checkouts.

```bash
git clone --depth 1 --branch v4.7.6 https://github.com/codeigniter4/CodeIgniter4.git target/lsp-corpus-codeigniter-4.7.6
git clone --depth 1 --branch 11.4.14 https://github.com/drupal/drupal.git target/lsp-corpus-drupal-11.4.14
python3 tests/bench/lsp.py --workload framework --all-startup-probes --restart --runs 6 --queries 104 --timeout 50 \
  --corpus codeigniter target/lsp-corpus-codeigniter-4.7.6 \
  --corpus drupal target/lsp-corpus-drupal-11.4.14 \
  --command 'target/release/php-analyzer --stdio' --command-version php-analyzer \
  --command "${LSP_COMPARISON_COMMAND:?set a comparison command}" \
  --command-version "${LSP_COMPARISON_VERSION:?set a comparison version}"
```

Each run starts a fresh process and temporary server storage. The JSON records
the checkout commit, the machine and runner settings, and the SHA-256 digest
of each command's resolved entry point. Add `--command-version` once per
command to record the version or build identifier, in command order. When
the entry point is a launcher, pin the server it loads as well.
The JSON also records server-reported queue and indexed counts, sampled
cross-file class definitions per framework, startup and warm request percentiles,
and per-run peak RSS measured with the platform's `/usr/bin/time`.
`peak_rss_mib.runs` lists the individual peaks in the same run order as the
startup timings. File counts
follow each server's indexing rules. The mixed workloads check the target URI
and require the returned UTF-16 range to contain the entire expected
identifier. References and probes marked exact require the identifier's
range. Warm latency includes successful probes only.
Add `--workload calls` to exercise direct and inherited method calls and
global function lookup in the CMS corpus. Add `--workload chains` to check
declaration jumps through fluent APIs, generic collections and a nullable
static factory.
Use `--workload framework --all-startup-probes` to run the mixed framework
probes for definitions, type definitions, references, completion, hover and
inlay hints. The probes use a temporary subdirectory in each checkout so the
editor document and the indexed source share a workspace. The JSON reports
the first correct definition per run measured from process launch and from
the initialize response, the time and coverage for each probe,
and aggregate and per-method request latency during startup and after indexing. For php-analyzer
it also records when the initial file queue is announced, including launch,
file discovery and loading Composer metadata. Startup samples include misses so they show the cost of
requests served while the index is incomplete. Warm samples include only
probes that return the expected result. Use `--require-coverage` to exit with
an error when any probe misses after indexing. LSP request errors are recorded
with the probe.
For the mixed workloads, successive runs rotate the command order and
reverse its direction after a complete rotation.
The JSON includes each command's positions and per-probe startup percentiles.
`common_warm` reports latency over the probes that match on every run of every
command, using the same number of samples per probe in each run. Use it for
cross-command warm latency comparisons. Each command's `warm_ms` includes its
own set of successful probes.

For a same-machine regression check, pass `--max-regression-percent 20` to
`--workload framework` with the baseline binary first and candidate second.
The gate checks index completion P50, matched warm-request P95 and maximum
RSS separately for each corpus and storage phase. The allowance for each
metric is the larger of the chosen percentage and the absolute tolerance
of 25 ms, 0.1 ms or 8 MiB respectively. Missing timing samples or a drop in
hits for any probe fail the gate. The candidate JSON records each limit and
the baseline binary hash. Use repeated runs on the same machine with pinned
checkouts when comparing builds.

Add `--restart` to the `framework` or `composer` workload to measure two process launches
per command and run. The cold launch starts with an empty storage directory.
After a clean shutdown, the restart uses the same directory, workspace and
unchanged probe files. Each command gets its own storage directory, and the
probe files and absolute paths are shared across the commands in that run.
The output adds a `storage_phase` of `cold` or `restart` to each summary.
The OS file cache is left in place in both phases. php-analyzer reports the
number of snapshots reused as `server_reported_index_counts[].cachedFiles`.
Use `--workload recovery` to measure definition, hover and signature help
while an editor buffer ends inside an unfinished member expression. Use
`--workload middle-recovery` to exercise navigation and the document
outline after a syntax error earlier in the buffer. Use `--workload composer`
with one or more `--corpus NAME ROOT` arguments to measure projects with
installed dependencies. Each root needs its `composer.lock` and
`vendor/composer/installed.json`. The components corpus uses `TypeInfo`,
`Serializer`, `HttpFoundation`, `DependencyInjection` and `PropertyAccess`.
The CMS probes recognize the nested document-root layout and installations
with `johnpbloch/wordpress-core`. Use `--corpus composer ROOT` for the six
standalone autoload probes.
The JSON records the lock, manifest and installed registry hashes and the
installed package count. `--max-regression-percent 20` also works for installed
projects when comparing two php-analyzer builds in baseline-first order.
For the classes, calls and chains workloads, use `--target-check declaration-range`
to require the returned range to cover the declaration's identifier, or
`--target-check declaration-start` to require the jump to start on that line.
Use `--workload edits` with the same framework checkouts to measure changes
after the initial indexing and warm queries. Each process runs
`--edit-cycles` sequences, eight by default. A sequence updates an open buffer
incrementally, closes it without saving, updates its closed file on disk, then
deletes and recreates that file. The workspace contents used for these edits
live in the temporary probe directory.

The editing section reports the first expected definition or deletion, the
time until the replacement matches and its predecessor is absent, and the
number of obsolete answers observed. Replacement definitions must point to the
expected file and method declaration line and cover the method name.
Measurements include sending the change and polling at 5 ms intervals, with
a per-edit `--edit-timeout` of two seconds by default. A definition request for a
real framework class runs between polls to record latency and coverage
under editing. The final check looks for any superseded revision that still
resolves. `--require-coverage` also checks these editing results.

With multiple commands, `editing.common` pairs each sequence and phase by
run number. Convergence timings include edits that converge on every server.
Control timings compare the same poll numbers, keeping only polls where
every server finds the correct definition. `first_control_ms` uses just the
first poll of each edit, giving each edit equal weight even when convergence
takes different numbers of polls. The regular editing results retain misses,
timeouts and all control timings.

Use `tests/bench/lsp_diagnostic_edits.py` with the same `--corpus NAME ROOT`
and `--command` arguments to send incremental edits and definition requests
during a workspace pull. It records indexing time, completion or
cancellation, request latency, report counts, and peak RSS. It retains the
individual definition timings during the pull for comparisons over equal
edit windows. It verifies the open-buffer report
against its version and compares closed reports with a fresh pull after
editing. Add `--parse-closed` to enable undefined-variable checks.
For changes to diagnostic coverage, add `--allow-diagnostic-changes` and
`--include-closed-diagnostics` to compare the messages from each command.
Index and file coverage must still match, and reports must be stable across
repeated runs within each command.

Run `python3 tests/bench/lsp_correctness.py --command 'target/release/php-analyzer --stdio'`
for a framework-independent correctness check. Repeat `--command` for another
server. The script saves the raw responses in JSON lines and reports missing
and unexpected completion labels, exact reference ranges, and
document diagnostic lines. Use `--require-clean` to fail on a difference.
Pass one `--command-version` per command to record the tested versions.

Run `python3 tests/bench/lsp_edit_correctness.py --require-clean --command 'target/release/php-analyzer --stdio'`
to check rename edits and file moves, the selection ranges returned by
implementation and declaration navigation, type hierarchy, and the source
produced by code actions and formatting. Mixed-template probes verify
document and range formatting, including idempotence, CRLF preservation
and selection containment. Fixtures include unsaved references, a UTF-16
position after a supplementary character, and an interface satisfied by a
trait alias or a method inherited from a parent. The JSON records advertised
capabilities and reports unavailable methods and skipped dependent checks
separately from mismatches. Use `--command-version` and `--license-mode`
to record the tested version and a verified license state.

The process startup measurements include OS file caches and launcher overhead.
The JSON includes each run's subprocess creation, initialize round trip,
didOpen send and first correct definition timings. The subprocess timestamp
marks creation of the timing wrapper. The initialize round trip can also
include the time the wrapper takes to launch the server.

Run `python3 tests/bench/lsp_indexed_cursor.py --require-coverage --command 'target/release/php-analyzer --stdio'`
to measure navigation near the end of a large closed file. The fixture checks
exact definition ranges for class references, method references and declarations
after index completion. The script reports per-probe request percentiles, index
completion time and peak RSS. Repeat `--command` to compare binaries or
`--declarations` to vary the source size.
`--type-definition` alternates ordinary function and method calls with
arguments across two closed files to measure the cost of cold navigation.
`--argument-dependent` measures the same sequence with generic contracts
that resolve a different return type in each file.

Run `python3 tests/bench/lsp_type_hierarchy.py --require-coverage --command 'target/release/php-analyzer --stdio'`
to verify the full and selection ranges returned by type hierarchy in closed
files. The benchmark measures prepare, direct subtypes and direct supertypes
while varying the number of unrelated files and the size of the parent file.
Use `--calls 64` to measure prepare, outgoing calls and incoming calls
with 64 call sites in a closed file.

### Comparison status and next work

The comparison server at version 1.18.5 and php-analyzer both cover core
navigation, completion, signature help and formatting. The protocol and
editor tests also exercise symbol rename, implementations, type hierarchy and
code actions. Access to paid features was unverified in the comparison
profile. Benchmark reports record the command, version and binary digest.
Editor runs use two VSIX hosts and a Lua LSP client.

| Area | Comparison server | php-analyzer |
|---|---|---|
| Syntax diagnostics | Reports independent errors in an open file | Reports independent errors when statement recovery succeeds, including in workspace pulls for closed files |
| PHP version targeting | Configures a PHP version for syntax, diagnostics and suggestions | Checks syntax introductions, recognizes selected older syntax, and switches builtin symbols and signatures for PHP 5.3–8.5. Symbols in newer syntax stay navigable. |
| Invokable objects | Preserves the parameter types in direct calls and first-class captures in the tested fixture. `Closure::fromCallable` produced a generic signature. | Preserves the parameter types after conversion and updates named arguments across files in supported `__invoke` parameter renames. |
| Builtin callable forwarding | Matched zero of seven definitions in the captured-Closure fixture | Resolves forwarded labels and inline array keys through known builtin chains, indexed factories and callable arrays. Matched all seven definitions and eight rename requests in the captured-Closure fixture. |
| User-defined array forwarding | Matched zero of eleven definitions in the exception fixture | Matched all eleven definitions and key references through project wrappers and updated eleven array keys in one parameter rename. |
| Parameters of factory-returned anonymous closures | Matched zero of five definition ranges and zero of ten complete reference sets in the four-file fixture | Matched all five definition ranges and all ten reference sets on cold start and cache restart. Rename updates named arguments and literal unpacked keys when a named function returns a fresh closure and every use invokes it directly or through verified native forwarders. |
| PSR-4 refactoring | Namespace rename can move the declaration file and update its callers | Namespace rename updates indexed native references and imports and moves matching files across Composer directories |
| Editor distribution | Installs and updates through the editor's extension catalog | Platform-specific VSIX bundles the server and installs from release assets or a local build |

Workspace discovery, Composer scheduling, file analysis and disk snapshot
preparation run in background workers. The request loop publishes prepared
records in bounded slices. Open-buffer analysis still runs in notification
order for read-after-edit consistency. Inherited template bindings and
callback return inference drive `Collection::map()` through ordinary PHPDoc
contracts. Use the collections corpus, the components corpus and the CMS
corpus as regression corpora and derive new behavior from PHP, PHPDoc,
Composer and LSP rules.

The November 2026 macOS arm64 run compared php-analyzer `d4424713` with the
comparison server on clean copies of the pinned checkouts. The run used
`--workload framework --all-startup-probes --restart --runs 8 --queries 104
--timeout 60` and validated identifier ranges. Cells show php-analyzer first and
the comparison server second. First jump is the median from process launch.
Request percentiles are in milliseconds. The warm columns use `common_warm`,
and peak RSS is the highest observed run in MiB.

| Corpus | Storage | Hits | First jump | Startup P95, P99 | Warm P95, P99 | Peak RSS |
|---|---|---:|---:|---:|---:|---:|
| Collections | Cold | 104 vs 48 of 104 | 31.482 / 401.943 | 0.785, 2.039 / 2.866, 7.495 | 0.121, 0.130 / 0.211, 0.240 | 175.219 / 578.906 |
| Collections | Restart | 104 vs 48 of 104 | 31.159 / 259.525 | 0.787, 1.585 / 12.238, 12.325 | 0.120, 0.129 / 0.265, 0.323 | 116.734 / 314.688 |
| Components | Cold | 56 vs 48 of 56 | 6.266 / 193.649 | 0.211, 0.699 / 2.864, 5.389 | 0.386, 0.414 / 1.959, 2.305 | 273.578 / 777.656 |
| Components | Restart | 56 vs 48 of 56 | 6.015 / 300.471 | 0.505, 0.696 / 68.551, 70.870 | 0.384, 0.408 / 2.145, 2.565 | 219.625 / 408.422 |
| CMS | Cold | 48 vs 40 of 48 | 30.264 / 545.955 | 0.157, 0.472 / 4.940, 9.589 | 0.139, 0.151 / 5.118, 6.041 | 105.547 / 511.078 |
| CMS | Restart | 48 vs 40 of 48 | 30.653 / 227.468 | 0.452, 0.542 / 109.435, 110.424 | 0.139, 0.150 / 5.097, 5.660 | 61.828 / 355.938 |

Both servers reported that they handled all the files they queued on cold
start. php-analyzer queued 2,480 files from the collections corpus, 9,894 files
from the components corpus and 1,651 files from the CMS corpus. The
comparison server queued 2,629, 10,033 and 1,791 respectively. The queue
counts reflect each server's file selection rules. The hit column counts
correct responses to the common probe suite.

The MVC corpus 4.7.6 and the module-file corpus 11.4.14 source checkouts were
pinned at `37bf5856b8bbfa05cfd7feb9d9a5c6cf0ba20ff7` and
`2d587c53511e71c16663b4b9d5ef12e67f18e1be`. The stdio comparison used default
file associations and six runs per checkout and storage phase. Each server
had the same eight definition probes per checkout. Each cell lists php-analyzer
followed by the comparison server. Index completion is P50 from process
launch. Warm P95 uses only probes that both servers answered correctly on
every run.

| Checkout | Storage | Definition hits | Index P50, ms | Matched warm P95, ms | Peak RSS, MiB |
|---|---|---:|---:|---:|---:|
| MVC | Cold | 48 / 48 of 48 | 175 / 964 | 0.084 / 0.158 | 86 / 459 |
| MVC | Restart | 48 / 48 of 48 | 62 / 261 | 0.085 / 0.170 | 68 / 284 |
| Module files | Cold | 48 / 30 of 48 | 1051 / 2756 | 0.122 / 0.140 | 478 / 435 |
| Module files | Restart | 48 / 30 of 48 | 360 / 459 | 0.120 / 0.172 | 329 / 407 |

The previous php-analyzer build found six of eight definitions per run in the
module-file corpus. Default discovery of `.module` and `.install` covered
the two missing probes. The comparison server's other default miss was a
definition in `.inc`. An isolated follow-up using the same three source files
found all three definitions after configuring the comparison server's file
associations. The VSIX clients verified closed-file jumps and unsaved module
edits with the packaged php-analyzer extension. Stdio checks also exercised the
index store on restart, watched file edits and deletions, and a `.theme` file
switching between PHP and non-PHP contents.

#### Composer-installed projects

The macOS arm64 run compared php-analyzer and the comparison server on five
projects with production dependencies installed. The collections starter
13.11.0 used framework 13.45.0. The components demo at
`fe7df848585e029f9385d9c36a7bdbfc0d2e9f2f` added the serializer at 8.1.13.
The CMS starter 1.31.9 used core 7.1.5. The MVC and module-file starters
used versions 4.7.6 and 11.4.14, respectively. Composer 2.11.3 installed
packages with plugins and project scripts disabled. The probes open temporary
PHP consumers inside each app root. Their library declarations come from the
installed package paths. The setup does not require a running application.

The run used `--workload composer --all-startup-probes --restart --runs 6
--queries 156 --timeout 60`. Each cell lists php-analyzer followed by the
comparison server. Warm P95 uses only the probes both servers answered
correctly on every run. Paid-feature access was unverified for the comparison
server.

| Project | Storage | Hits | Index P50, ms | Matched warm P95, ms | Peak RSS, MiB |
|---|---|---:|---:|---:|---:|
| Collections | Cold | 78 / 36 of 78 | 432 / 2002 | 0.148 / 0.193 | 181 / 618 |
| Collections | Restart | 78 / 36 of 78 | 129 / 357 | 0.146 / 0.245 | 141 / 370 |
| Components | Cold | 42 / 30 of 42 | 486 / 2054 | 0.119 / 0.351 | 161 / 671 |
| Components | Restart | 42 / 30 of 42 | 139 / 348 | 0.119 / 0.429 | 129 / 362 |
| CMS | Cold | 36 / 30 of 36 | 284 / 1288 | 0.083 / 0.728 | 109 / 502 |
| CMS | Restart | 36 / 30 of 36 | 49 / 277 | 0.078 / 1.130 | 66 / 302 |
| MVC | Cold | 48 / 48 of 48 | 78 / 650 | 0.083 / 0.143 | 48 / 357 |
| MVC | Restart | 48 / 48 of 48 | 31 / 234 | 0.081 / 0.161 | 35 / 266 |
| Module files | Cold | 48 / 30 of 48 | 1299 / 2078 | 0.124 / 0.135 | 417 / 395 |
| Module files | Restart | 48 / 30 of 48 | 464 / 381 | 0.125 / 0.174 | 342 / 366 |

Multiline return annotations retain their source offsets for parameter
rename. Resolving disjoint PHPDoc type tests restores the value and key types
in the nested `groupBy()` result and applies an inherited `@param-out`
contract after property writes in the components corpus.
PHP 8.5.14-dev and php-rs produced identical output and exit status for both
installed-package examples. The packaged editor extension passed all three
installed `groupBy()` probes and both serializer and property-access probes.
The 20 percent same-machine gate improved coverage
from 228/252 to 252/252 in both phases on the installed projects, and held
252/252 on the source checkouts. Every indexed file in the installed projects
was reused on restart.

The indexing follow-up for the module-file corpus walks the installed `vendor` tree
without building ignore state for each directory. Cache restores overlap
reads while still checking source content, analysis options, and snapshot
integrity. Cache misses use a separate parse limit, with at most one large
source parsed at a time. Declarations share their class names, and closed
files build their cursor lookup tables when navigation first needs them.

Six cold and six restart runs per binary used the same installed module-file
corpus root and eight probes per run. Peak RSS P50 is the median of the
per-process peaks. The warm latency uses the five probes all three binaries
answered correctly in every run.

| Build | Storage | Hits | Index P50, ms | Matched warm P95, ms | Peak RSS P50 / Max, MiB |
|---|---|---:|---:|---:|---:|
| Previous php-analyzer | Cold | 48/48 | 1298 | 0.124 | 412 / 421 |
| Updated php-analyzer | Cold | 48/48 | 1257 | 0.125 | 409 / 446 |
| Comparison server | Cold | 30/48 | 2082 | 0.147 | 390 / 393 |
| Previous php-analyzer | Restart | 48/48 | 463 | 0.125 | 341 / 342 |
| Updated php-analyzer | Restart | 48/48 | 401 | 0.125 | 331 / 333 |
| Comparison server | Restart | 30/48 | 381 | 0.163 | 366 / 367 |

Both php-analyzer builds indexed 14,222 files and reused all 14,222 valid snapshots
on every restart. Median restart indexing time fell by 13%. The comparison
server still indexed 20 ms faster on restart and had lower cold peak RSS. The
updated build passed the 20% same-machine gate and hit 252/252 probes per
phase on both the installed projects and the source checkouts. On a closed
file with 26,000 generated functions, median first definition lookup rose
from 0.163 to 0.226 ms. Steady-state P95 stayed below 0.08 ms for the three
definition probes.

The next run shared identical member names, receiver names and literal
argument strings within a file, including in restored snapshots. Snapshot
postings decode directly into a list of grouped entries. A fresh file adds
those entries to the workspace index. Replacing a live file also matches
them with the previous postings for that file.

Eight cold and eight restart runs per binary used the same installed
module-file corpus root and eight probes per run. Warm latency uses the five
probes all three binaries answered correctly in every run.

| Build | Storage | Hits | Index P50, ms | Matched warm P95, ms | Peak RSS P50 / Max, MiB |
|---|---|---:|---:|---:|---:|
| Previous php-analyzer | Cold | 64/64 | 1288 | 0.127 | 420 / 426 |
| Updated php-analyzer | Cold | 64/64 | 1275 | 0.124 | 402 / 428 |
| Comparison server | Cold | 40/64 | 2072 | 0.134 | 387 / 390 |
| Previous php-analyzer | Restart | 64/64 | 403 | 0.125 | 329 / 331 |
| Updated php-analyzer | Restart | 64/64 | 397 | 0.125 | 314 / 316 |
| Comparison server | Restart | 40/64 | 381 | 0.168 | 365 / 367 |

Both php-analyzer binaries reused all 14,222 indexed files on every restart.
In a separate six-run repeat, median cold peak RSS fell from 426 to
416 MiB, and the highest cold peak fell from 449 to 435 MiB.
In eight separate cold traces, the highest sampled resident memory arrived
within 15 ms of index completion. A trial with ten restore readers and
concurrent catalog loading reached a restart median of 429 ms, compared
with 404 ms for its control in the same run.
The updated build passed the 20% same-machine gate on both sets of five
projects, with 252/252 probe results correct per phase on installed projects
and on source checkouts.

The next follow-up shares short names and literal strings between files
during each workspace scan. Cache readers can reuse those names while
decoding a snapshot. A receiver inferred from a call or property read
stores the shared result directly, removing a second heap allocation.
Snapshots still validate source content before reuse.

Eight cold and eight restart runs per binary used the same installed
module-file corpus project. The matched request latency covers the five
probes that all three servers answered correctly on every run.

| Build | Storage | Hits | Index P50, ms | Matched warm P95, ms | Peak RSS P50 / Max, MiB |
|---|---|---:|---:|---:|---:|
| Previous php-analyzer | Cold | 64/64 | 1317 | 0.134 | 406 / 411 |
| Updated php-analyzer | Cold | 64/64 | 1351 | 0.139 | 382 / 402 |
| Comparison server | Cold | 40/64 | 2295 | 0.161 | 388 / 391 |
| Previous php-analyzer | Restart | 64/64 | 454 | 0.137 | 312 / 317 |
| Updated php-analyzer | Restart | 64/64 | 434 | 0.136 | 299 / 303 |
| Comparison server | Restart | 40/64 | 407 | 0.213 | 366 / 368 |

The two php-analyzer builds indexed 14,222 files and reused every snapshot on each
restart. The comparison server reported 8,052 files at cold startup. The
updated build brought median cold peak RSS below the comparison server in
this run. The comparison server completed restart indexing 27 ms sooner and
recorded a lower maximum cold peak. Its license state was unverified. The
updated build passed the 20 percent same-machine gate on the five installed
projects and their source checkouts, with 252/252 correct startup probes in
each storage phase for each set.

The restart follow-up checks the open file's kind, size and modification
time on Unix when restoring an index. It reads and hashes the source
before reusing a snapshot. Snapshot-local object IDs use bounded dense
slots for common cases. The scan advances through its default file order
with a cursor and uses the priority tree for files whose rank changes.

Ten cold and ten restart runs per binary used the same installed module-file
corpus project and the same five successful probes for matched request
latency.

| Build | Storage | Hits | Index P50, ms | Matched warm P95, ms | Peak RSS P50 / Max, MiB |
|---|---|---:|---:|---:|---:|
| Previous php-analyzer | Cold | 80/80 | 1288 | 0.129 | 384 / 400 |
| Updated php-analyzer | Cold | 80/80 | 1277 | 0.129 | 385 / 401 |
| Comparison server | Cold | 50/80 | 2101 | 0.148 | 389 / 391 |
| Previous php-analyzer | Restart | 80/80 | 399 | 0.128 | 300 / 303 |
| Updated php-analyzer | Restart | 80/80 | 375 | 0.128 | 301 / 303 |
| Comparison server | Restart | 50/80 | 384 | 0.182 | 365 / 367 |

The updated build finished indexing sooner than the comparison server in all
ten paired restart runs. Both php-analyzer builds reused all 14,222 snapshots on
every restart. The comparison server reported 8,052 files at cold startup and
recorded a lower maximum cold peak. Its license state was unverified. The
updated build also passed the 20 percent performance gate on the five
installed projects and their source checkouts. Each set kept 252/252 startup
probes correct in both storage phases.

The posting table follow-up stores key text in compact owned slices and
keeps one copy of each indexed path. The reference index shares written
name bytes within a file and across a scan, including when a restart
restores snapshots.

Twelve cold and twelve restart runs per binary used the same Composer
installation of the module-file corpus, with eight probes per run. The
matched request latency covers the five probes that all three binaries
answered correctly on every run.

| Build | Storage | Hits | Index P50, ms | Matched warm P95, ms | Peak RSS P50 / Max, MiB |
|---|---|---:|---:|---:|---:|
| Previous php-analyzer | Cold | 96/96 | 1265 | 0.127 | 388.6 / 400.2 |
| Updated php-analyzer | Cold | 96/96 | 1246 | 0.129 | 374.2 / 399.5 |
| Comparison server | Cold | 60/96 | 2090 | 0.140 | 388.8 / 397.2 |
| Previous php-analyzer | Restart | 96/96 | 372 | 0.130 | 300.0 / 302.0 |
| Updated php-analyzer | Restart | 96/96 | 373 | 0.132 | 285.7 / 287.2 |
| Comparison server | Restart | 60/96 | 383 | 0.183 | 365.0 / 367.4 |

Both php-analyzer builds indexed 14,222 files and reused all 14,222 snapshots on
every restart. The comparison server reported 8,052 files when starting cold.
Its license state was unverified. The updated build reduced median peak RSS
by about 14 MiB in both phases. Its largest cold peak was 2.4 MiB higher than
the comparison server's. In a second set of twelve pairs, cold peak RSS P50 /
max was 396.2 / 401.1 MiB for the previous build, 382.8 / 406.2 MiB for the
updated build, and 389.2 / 396.0 MiB for the comparison server. Restart
indexing P50 was 376, 374, and 383 ms, respectively. Coverage was the same as
in the first set. The build passed the 20 percent gate on the five installed
projects and their source checkouts, with 252/252 probes correct in both
storage phases for each set.

In twelve instrumented cold scans of the installed module-file corpus, the
last large fixture finished analysis 216–293 ms before indexing completed.
Files entering publication in the last 20 ms had at most 20 postings each.
The cache writer recorded at most 0.52 MiB queued or writing at each batch
start in the last 50 ms. The eventual high-RSS runs began to diverge when the
largest fixtures finished parsing. In some runs RSS fell by about 50 MiB at
that point. In the highest runs it stayed elevated as the live index
continued to grow. Releasing each statement's parse tree during AST
construction left high peaks around 406 MiB. That trial was discarded.

The cold scan now schedules large fixtures after an initial batch of source
files. The following comparison used twelve cold/restart pairs per binary on
the same Composer installation of the module-file corpus. Warm latency covers
the five probes that all three binaries answered correctly on every run.

| Build | Storage | Hits | Index P50, ms | Matched warm P95, ms | Peak RSS P50 / Max, MiB |
|---|---|---:|---:|---:|---:|
| Previous php-analyzer | Cold | 96/96 | 1253 | 0.129 | 379.2 / 408.9 |
| Updated php-analyzer | Cold | 96/96 | 1266 | 0.125 | 366.4 / 378.1 |
| Comparison server | Cold | 60/96 | 2105 | 0.136 | 388.9 / 392.8 |
| Previous php-analyzer | Restart | 96/96 | 372 | 0.131 | 285.7 / 287.7 |
| Updated php-analyzer | Restart | 96/96 | 374 | 0.128 | 287.1 / 289.2 |
| Comparison server | Restart | 60/96 | 384 | 0.189 | 364.6 / 366.8 |

The updated build reduced the highest cold peak by 31 MiB compared with the
previous php-analyzer and by 15 MiB compared with the comparison server. The first
correct cold jump took 216 ms at the median, up from 205 ms for the previous
php-analyzer. The comparison server took 972 ms. Both php-analyzer binaries indexed
14,222 files and reused all snapshots on each restart. The comparison server
reported 8,052 files at cold startup. Its license state was unverified.

The same binary repeated the comparison in twelve more pairs. Maximum cold
RSS was 401.8 MiB for the previous build, 378.1 MiB for the updated build,
and 396.7 MiB for the comparison server. Restart indexing P50 was 372, 374,
and 384 ms, respectively. Coverage and cache reuse matched the first
comparison. The updated build passed the 20 percent gate on the five
installed projects and their source checkouts, with 252/252 correct probes in
each storage phase for both sets.

In an earlier comparison on source checkouts, php-analyzer passed the 20%
same-machine gate against its predecessor on the collections corpus, the
components corpus, the CMS corpus, the MVC corpus and the module-file corpus
in both storage phases. Probe coverage rose from 240/252 to 252/252 per
phase. The module-file corpus's cold peak RSS reached 478 MiB, compared with
460 MiB for the preceding build and 435 MiB for the comparison server.

The cold-memory follow-up ran eight cold/restart pairs per binary on the same
the module-file corpus checkout and machine. RSS P50 is the median of the
per-process peaks. The columns for warm requests use the probes that passed
on all runs for all three binaries.

| Build | Storage | Definition hits | Index P50, ms | Peak RSS P50 / Max, MiB | Matched warm P95, ms |
|---|---|---:|---:|---:|---:|
| Previous php-analyzer | Cold | 64/64 | 1054 | 477 / 482 | 0.125 |
| Updated php-analyzer | Cold | 64/64 | 1113 | 390 / 433 | 0.125 |
| Comparison server | Cold | 40/64 | 2816 | 432 / 436 | 0.141 |
| Previous php-analyzer | Restart | 64/64 | 365 | 325 / 326 | 0.127 |
| Updated php-analyzer | Restart | 64/64 | 364 | 320 / 323 | 0.126 |
| Comparison server | Restart | 40/64 | 463 | 405 / 407 | 0.177 |

Both php-analyzer builds indexed 11,531 files and reused all of their cached
entries on each restart. Direct reference probes found
`Database::getConnection()` in all four large the module-file migration
fixtures after cold indexing and a cache restart. The updated build passed
the five-checkout gate with 252/252 definition and analysis probes in both
storage phases. Median cold peak RSS went from 183 to 170 MiB on the
collections corpus, 287 to 264 MiB on the components corpus, 113 to 110 MiB
on the CMS corpus, and 86 to 80 MiB on the MVC corpus in the gate comparison.

The sustained edit comparison ran 24 cycles per process, twice for each
server and checkout. With a two-second deadline per phase, php-analyzer converged
in 480/480 phases and the comparison server converged in 384/480. The 96
misses were all on closing an unsaved buffer. Both servers passed all 292
final definition checks. Across the two checkouts, the P95 for an unsaved
buffer edit ranged from 0.55 to 0.68 ms for php-analyzer and from 1,017 to 1,019 ms
for the comparison server.

The compared release binary passed 116 core checks and 84 editing checks.
Both suites run in CI. On the seven alias checks added to the core suite,
php-analyzer passed seven, the previous build passed one and the comparison server
passed zero in this stdio configuration. Paid-feature access was unverified.
These counts refer to the checked
responses and source ranges.

The recovery and Composer runs also checked the full expected identifier
range. The sustained edit run checked exact
method declarations for edits and used the earlier line-based control
probe for unrelated framework class navigation.

| Workload | php-analyzer | Comparison server |
|---|---:|---:|
| Unfinished member or call | 28/28 | 12/28 |
| Recovery after an earlier syntax error | 64/64 | 28/64 |
| Composer autoload, cold | 24/24 | 24/24 |
| Composer autoload, cached restart | 24/24 | 24/24 |
| Edit phases converged within two seconds | 480/480 | 384/480 |
| Final edit verification | 300/300 | 300/300 |

The edit workload ran eight cycles per process, four times per server and
framework. php-analyzer returned no obsolete definitions during polling. The
comparison server timed out on all 96 attempts to restore the saved
definition immediately after closing an unsaved buffer. Both servers
advertised incremental document sync. The Composer fixture used the lockfile
SHA-256 `9d7a36d1d849f2af9900026fd80fd5885cdca3c202fa55517969b727460f71cb`.

The next stage added method-body alias inference, callable signature
aliases, direct invocation and argument checks, and `value-of` projections.
After integrating upstream `af36aec2`, the release binary passed 147 core
checks and 84 editing checks. The same three framework checkouts hit
104/104 in each of the cold and cached-restart phases using four runs.

The December 2026 macOS arm64 run used the worktree based on `f59f98d7` with
multi-error diagnostics and the same pinned checkouts. It used `--workload
framework --all-startup-probes --restart --runs 4 --queries 104`. Across the
three checkouts, php-analyzer hit 104/104 in each storage phase and the comparison
server hit 68/104. Paid-feature access was unverified. The table compares
only matched warm probes, and peak RSS is the maximum observed per corpus on
cold start.

| Corpus | Cold warm-request P95, ms | Restart warm-request P95, ms | Cold peak RSS, MiB |
|---|---:|---:|---:|
| Collections | 0.129 / 0.211 | 0.126 / 0.287 | 178.5 / 497.4 |
| Components | 0.406 / 2.046 | 0.402 / 2.253 | 281.6 / 780.2 |
| CMS | 0.144 / 5.383 | 0.147 / 5.295 | 107.3 / 508.4 |

Each cell lists php-analyzer first. A separate stdio probe used an invalid
assignment and an invalid call in an open buffer. The earlier php-analyzer binary
reported the assignment error. Both the updated binary and the comparison
server reported both errors at the same UTF-16 ranges. The version-target
probe configured the comparison server through `workspace/configuration`.
With PHP 7.4 it excluded `str_contains` from completion and reported an
undefined call. With PHP 8.5 it offered the completion and accepted the call.
The updated php-analyzer matched both outcomes over stdio. The earlier php-analyzer
offered the completion and accepted the call at both target versions. The
php-analyzer protocol test exercises the same completion and diagnostic in one
session. It also checks availability of `fputcsv`'s `$eol` parameter in
signature help, updated workspace diagnostics for a closed file, and an open
stub left over from a previous release. The restart test checks that cached
file analyses are reused only for the matching release line. Both VSIX hosts
also refreshed completion and diagnostics when switching from 7.4 to 8.5 and
back while keeping the same server process. A separate stdio probe used a
`match` expression and an enum. With PHP 7.4, the comparison server reported
five parser errors and could not jump to the enum definition from a parameter
type. php-analyzer reported two compatibility errors at the keywords and resolved
the definition. With PHP 8.0, the comparison server reported three parser
errors for the enum, while php-analyzer reported one compatibility error and
resolved the definition. Both accepted the code and resolved the definition
with PHP 8.1 and 8.5. Protocol tests also cover switching targets,
diagnostics for recovered syntax in an incomplete buffer, and report reuse
after a cached restart. A historical-syntax probe used valid `fn` calls in
PHP 7.3, a `match` function and curly-brace offsets in PHP 7.4, and a class
named `readonly` in PHP 8.0. The corresponding PHP CLIs accepted the
fixtures. Both updated php-analyzer and the comparison server resolved the old
definitions and reported no errors. Adding a genuine `match` expression to
the PHP 7.4 fixture kept navigation working in both servers. php-analyzer reported
the required release at the keyword. The comparison server reported two
parser errors in the expression. Another PHP 7.4 probe checked five
qualified-name fixtures. They covered spaces around namespace separators, an
import with a comment and newline, a mixed group import, a namespace-relative
name, and `new\Library\Item()`. The updated php-analyzer resolved the definition
and reported zero errors on each fixture. The comparison server resolved one
definition and reported 17 errors across the five fixtures. The reference PHP
7.4 CLI ran every fixture successfully. PHP 8.0 rejected the first four and
resolved `new\Library\Item()` as a function call.

The cast comparison covered eleven combinations of casts and target releases.
Both servers resolved the definition inside the operand in all eleven probes.
On a PHP 8.0 target, php-analyzer reported both `(real)` and `(unset)` as errors,
matching their removal in native PHP. The comparison server reported both as
deprecation hints on the same target. Both servers reported deprecations for
`(double)`, `(integer)`, `(boolean)` and `(binary)` on a PHP 8.5 target.

Six older uses of parenthesized `void` ran successfully in each of PHP 7.4
and 8.4. The probes covered constant expressions, compact arguments and
conditions, dynamic calls, subscripts and arithmetic. Across the twelve
release-and-fixture pairs, php-analyzer resolved the constant every time with zero
errors. The comparison server resolved no definitions and reported sixteen
errors. PHP 8.5 parsed `(void)(42)` as a cast and discarded `42` in the
dynamic-call fixture. The older CLIs called the function named by the `void`
constant.

The mixed-template comparison used one PHP file with CSS declarations, a
style attribute, a JavaScript block, and PHP expressions embedded in each.
php-analyzer matched all eight completion labels and all five definition targets
over stdio and through its editor extension. The comparison server matched
six labels and the PHP variable definition in both setups. The previous
php-analyzer build matched two labels and one definition over stdio. The four
embedded definition probes checked exact HTML ID and class ranges. DOM
selector completions checked the literal ID and class names supplied by the
HTML in the template.

Four JavaScript formatting probes covered JSON-emitting PHP echoes in an
initializer, a nested value, a function argument and a CRLF range selection.
php-analyzer passed all four over stdio and through its editor extension. The
comparison server matched the three document-formatting probes. Its range
edits also changed lines outside the selection. A differential run rendered
the four fixtures with PHP 8.5.14-dev and executed their scripts with Node
before and after formatting. All 36 cases produced the same JavaScript output
and exit status or the same PHP exception and exit status.

The constant-array probes covered inherited numeric spread, a global array
spread from another file, integer renumbering, an overwritten computed key, a
nested array alias and member completion. Both php-analyzer and the comparison
server passed those six probes over stdio and in the first VSIX host. After
an unsaved edit to the global array, php-analyzer resolved both callers to the new
member definition. Neither the comparison server query reached that
definition within the two-second observation window. php-analyzer repeated the
eight results after a restart that reused the stored index, and reported a
new type mismatch after the provider changed an integer constant to a string.
Native PHP 8.5.14-dev confirmed the values before and after the edit.

The nested callable probes checked 15 call sites, including nine with
incompatible documented arguments or factory returns and six controls. The
updated php-analyzer diagnosed all nine incompatibilities and left the six controls
clear over stdio, in both VSIX hosts. The previous php-analyzer and the comparison
server each matched six of the 15 probes over stdio. The comparison server
matched the same six in the first VSIX host and reported separate PHPDoc
compatibility warnings on the factory declarations. In both VSIX hosts, an
unsaved edit to an imported alias cleared two php-analyzer diagnostics in the
caller. The reference PHP CLI confirmed representative argument, arity and
return failures from invoking the callbacks.

The inferred callable probes exercised 25 factory call sites with PHPDoc on
the receiving parameter and known source bodies for the factories. The
updated php-analyzer flagged all 13 incompatible call sites and kept the 12
controls clear over stdio, in both VSIX hosts. The previous php-analyzer and the
comparison server each matched 12 of the 25 probes over stdio. The comparison
server matched the same 12 in the first VSIX host. The fixture includes
first-class functions and methods, nested closures, union and nullable
callback results, and reachable branches with a `finally` override. php-analyzer
recovered the cross-file factory signature after a cache restart. An unsaved
factory-body edit cleared the caller's diagnostic over stdio and in both
editors. Representative runtime probes matched PHP 8.5.14-dev.

Six paired framework runs per checkout passed all 156 cold-start probes and
all 156 restart probes. Median cold index completion for the updated and
previous binaries was 273 and 270 ms on the collections corpus, 833 and 824
ms on the components corpus, and 274 and 273 ms on the CMS corpus.

The delegated factory probes exercised 26 higher-order call sites, with 15
incompatible returned callables and 11 controls. php-analyzer matched all 26 over
stdio, in both VSIX hosts. The previous binary and the comparison server each
matched 11 over stdio. The comparison server matched the same 11 in the first
VSIX host. An imported delegate resolved through a three-file index after
restarting from cache. Editing the final factory body without saving cleared
both the direct and delegated caller diagnostics over stdio and in both
editors. Representative calls covered named forwarding, generic passthrough,
and fixed and virtual dispatch on PHP 8.5.14-dev.

The conditional unpacking fixture exercises 17 higher-order call sites.
php-analyzer reported the nine incompatible callback signatures and passed all
eight controls over stdio, in both VSIX hosts. The previous php-analyzer binary and
the comparison server passed the eight controls in the same stdio fixture.
The comparison server gave the same results in the first VSIX host, with
paid-feature access unverified. In separate two- and three-file workspaces,
diagnostics cleared after an unsaved edit to the factory body or constant
provider and returned when the editor discarded the change. Both workspaces
reused all indexed files after restart. The unsaved constant-provider edit
also cleared the diagnostic in both VSIX hosts. Sixteen runtime probes
produced matching output and exit status in php-rs and PHP 8.5.14-dev. Six
paired runs per checkout passed all 252 cold-start probes and all 252 restart
probes across the collections corpus, the components corpus, the CMS corpus,
the MVC corpus and the module-file corpus, within the 20 percent performance
gate.

The ordinary factory-call fixture covers signature help, named-argument
definitions, type definitions and chained completion. php-analyzer matched all 17
probes over stdio, in both VSIX hosts, including four controls for unresolved
calls. The previous build matched four over stdio. The comparison server
matched six over stdio and in the first VSIX host, with paid-feature access
unverified. The three-file workspace reused all indexed files after restart.
An unsaved edit to its constant provider changed the named parameter, result
type and members reported at the caller in the stdio harness and both
editors. Discarding the edit over stdio restored the saved result. Ten
corresponding calls in php-rs and PHP 8.5.14-dev produced matching output and
exit status. The release build passed 252 cold-start and 252 restart probes
across the five checkouts within the 20 percent performance gate. The CMS
corpus cold index completion had a median of 286.8 ms in the final build and
288.7 ms in the previous build. An initial version took 357.7 ms. The final
build reuses the variable reads when checking whether a call could have
changed a callback.

The `Closure::fromCallable` fixture exercises 30 requests for signature help,
named-argument definitions, type definitions and completion. php-analyzer passed
all 30 over stdio, in both VSIX hosts. The previous build passed six over
stdio. The comparison server passed four over stdio and in the first VSIX
host, with paid-feature access unverified. Both files were reused on restart.
An unsaved change to the indexed callback updated the parameter, result type
and members at the caller in all three clients. Discarding the change over
stdio restored the saved result. Four additional requests on the pinned
components corpus checkout resolved existing EventDispatcher and Messenger
methods, including an invokable Messenger handler's `$command` declaration.
The previous build and the comparison server passed zero of those four
requests. Seventeen runtime observations matched output and exit status
against PHP 8.5.14-dev. Across the five framework checkouts, the release
build passed all 252 cold-start and 252 restart probes within the 20 percent
performance gate.

The indirect factory-call fixture covers workspace references, incoming and
outgoing calls, and rename from a closed named-argument label. php-analyzer passed
all 13 stdio probes on cold start and on restart, with four files reused from
the cache. The previous build passed two. The comparison server passed one of
the six reference probes available in its tested configuration. Its
paid-feature access was unverified. Editing either the factory body or the
constant provider in memory retargeted the closed callers. Discarding the
edit restored their original target. Both VSIX hosts and the Lua client
exercised reference lookup and applied a parameter rename after an unsaved
provider change. The same rename and the symbol rename preserved output and
exit status on the PHP 8.5.14-dev CLI and php-rs. On the pinned components
corpus checkout, a call through `Closure::fromCallable` on an existing
Messenger handler appeared in references and both hierarchy directions. The
release build passed the 20 percent gate with 252 cold-start and 252 restart
probes. The initial cold run on the components corpus had a matched warm
P95 of 1.03 ms. Caching candidate calls for the current workspace snapshot lowered
it to 0.42 ms and kept freshness checks on matching callers and their
dependencies.

The invokable-parameter fixture passed all 12 stdio probes on cold start and
on restart, with three files reused from the cache. The previous build passed
one. php-analyzer matched all six signature probes in the first VSIX host. The
comparison server matched four over stdio and in the first VSIX host. Its
tested configuration provided generic signatures after
`Closure::fromCallable` and omitted rename support. Its paid-feature access
was unverified. Changing a capture to an unrelated object in an unsaved
buffer excluded that call from the edit. Both VSIX hosts and the Lua client
applied all 18 edits from a named argument on a first-class callable. PHP
8.5.14-dev and php-rs preserved output and exit status after applying the
edit. The same operation updated the declaration and three calls using three
message-dispatch source files. The release build passed all 252 cold-start
and 252 restart probes across the five checkouts within the 20 percent
performance gate.

Two additional workspaces forward named arguments through a string returned
by either a native `string` declaration or the builtin normalization used by
`ExpressionFunction::fromPhp`. php-analyzer produced all 18
expected edits in both workspaces. The preceding build rejected both renames.
Changing the provider to return an invokable object in an unsaved buffer
blocked the edit. Restoring its original return type restored the edit. PHP
8.5.14-dev and php-rs produced the same output and exit status for both
original and edited sources.

In the opaque-unpack reproduction, the previous build approved a rename that
left the old key in an argument array. PHP 8.5.14-dev and php-rs both raised
`Unknown named parameter` after those edits. The updated build rejects that
rename. It allows an explicit named argument to be renamed alongside an
unpack whose constant array supplies a different parameter. That workspace
produces 19 edits in both VSIX hosts and the Lua client and preserves output
and exit status on both runtimes. A new key that matches the proposed name
blocks the edit after a disk change or unsaved update.

Quoted keys in directly unpacked array literals support parameter definition
and rename in open and closed files. Rename keeps the quotes and edits the
written key, even when it contains escapes. Nested literal spreads keep the
source locations of their keys. If a later key overwrites an earlier key of
the same name inside the array, rename updates both locations and preserves
the overwrite. Shared arrays that may provide the old or new name still
block the edit.

The stdio comparison added eight probes for definition, the exact selection
range, open and closed callers, mixed unpack operands, duplicate keys, and
local closure parameters. The updated php-analyzer passed all eight and all 106
editing probes. The preceding build passed the shared-array safety probe. The
comparison server missed the definition range in the tested session. Rename
capability was absent in that session, where paid-feature access was
unverified. Applying three returned renames preserved output and exit status
in PHP 8.5.14-dev and php-rs, both after cold indexing and after a restart
that reused both indexed files.

The full components and collections probes still encounter calls with
runtime-selected targets and argument arrays. In the components corpus, the
service factory in `ContainerBuilder::createService` and the controller call
in `HttpKernel::handleRaw` are examples. The collections corpus forwards the
argument array to collection items from `InvokeQueuedClosure::failed` through
the higher-order proxy.

The native forwarding fixture covers five invocations, including explicit
labels, unpacked literals, callable arrays, a converted closure and a
function import. php-analyzer passed all 11 definition and rename probes on cold
start and after reusing three cached files. The previous build passed zero.
The comparison server matched zero of the five definition probes over stdio
and in the first VSIX host. Its paid-feature access was unverified. Both VSIX
hosts and the Lua client applied all eight edits. PHP 8.5.14-dev and php-rs
preserved output and exit status after the edit. Both reported `Unknown named
parameter` after the previous build's edit. A live edit to the file defining
a namespaced function retargeted the formerly shadowed call to the builtin
and included its label. An escaped string key also followed a first-class
capture of the builtin, with the original spelling used to validate the edit.
Opaque callbacks or argument arrays that may supply an affected name block
the rename. `call_user_func` reserves `callback` on the outer invocation. The
release build passed 252 cold-start and 252 restart probes across the five
framework checkouts within the 20 percent performance gate.

The nested forwarding fixture covers five paths through combinations of
`call_user_func` and `call_user_func_array`, including a captured builtin and
an escaped literal key. The updated server passed all 11 definition and
rename probes on cold start and on restart with two cached files. The
previous build passed zero and left the original keys in place. PHP
8.5.14-dev and php-rs both rejected its edited program with `Unknown named
parameter`. The updated edits preserved output and exit status on both
runtimes. Both VSIX hosts and the Lua client applied all eight edits. The
comparison server matched zero of the five definition probes over stdio and
in the first VSIX host. The release build passed 252 cold-start and 252
restart probes across five frameworks within the 20 percent gate.

The previously unsafe `call_user_func('call_user_func_array', $handler, $args)`
case now blocks rename when the target and array cannot be resolved. Known
chains use the final builtin's binding of `callback`. A workspace function
shadowing an intermediate builtin keeps its own parameter binding.

An array initialized from a literal in a straight-line function or method
can also supply named arguments to multiple native forwarding calls. The server
follows local copies and combines consumers of the same key, including
calls through `call_user_func` to `call_user_func_array`. Find All
References reports the key once. Rename edits it once when all consumers
bind to the parameter being renamed. A competing parameter, an additional
array use, or a declaration shadowing a forwarder blocks the rename.

The comparison used a copied array with an escaped key, one direct
`call_user_func_array` call, and one nested native forwarding call. php-analyzer
found the parameter, reported the key once, and renamed both the key and the
parameter on cold startup and after reusing all three cached files. The
previous build and the comparison server returned no definition for the key
over stdio. Both VSIX hosts and the Lua client followed the key and applied
all three edits with php-analyzer. The comparison server also missed the definition
in the first VSIX host. Its license state was unverified. The edited files
produced the same output and exit status on PHP 8.5.14-dev and php-rs. All
132 editing probes and the five-framework performance gate passed. In a
twelve-pair the installed module-file corpus repeat, the updated build peaked
at 377 MiB during cold startup. The comparison server peaked at 391 MiB.
Restart indexing medians were 373 and 382 ms, respectively.

The shared-array analysis also follows `if`, `elseif` and `else` in
functions and methods. It keeps every known literal origin at a join when
the variable is defined on every continuing path. Branches that return
record their calls and leave the join. Rename updates each written key when
all of its consumers bind to the parameter being renamed. Missing bindings,
array mutations, and branches that inspect a tracked array still require
opaque treatment. Native callbacks such as `compact` and `extract` can
inspect or overwrite the caller's locals by name, so the proof rejects them
even when they receive another array.

The branch fixture shares four written keys across direct and nested
forwarding calls. php-analyzer matched all four definition ranges, found the four
key references, and applied the six expected parameter and key edits both on
cold start and after reusing both cached files. The preceding php-analyzer build
and the comparison server matched zero of the four definitions in that stdio
setup. Both VSIX hosts matched all four definitions with php-analyzer, and all
three clients applied the six edits. The comparison server matched zero
definitions in the first VSIX host. Its license state was unverified. PHP
8.5.14-dev and php-rs produced the same output and exit status before and
after the branch rename. The preceding server also allowed two unsafe
renames. One changed the key in `compact`'s result. The other left an old key
inserted by `extract` and caused an unknown named parameter error on both
runtimes. The updated server rejects both edits.

All 145 editing probes passed. The five installed frameworks and their source
checkouts passed the 20 percent gate with 252/252 correct startup probes per
storage phase in each set. In a twelve-pair the installed module-file corpus
repeat, the highest cold RSS was 370 MiB for php-analyzer and 397 MiB for The
comparison server. Median restart indexing was 372 and 383 ms, respectively.

Direct calls can also resolve keys in an array literal passed to a
project function that forwards its sole required, by-value array
parameter through `call_user_func_array`. The proof includes local
copies of that parameter. The indexed summary is read from the currently
selected wrapper declaration, including when the call uses an import
alias or passes the array by its parameter name. Rename verifies the
indexed callers before editing their keys. Opaque arguments, callable
references that can escape, or changed workspace files block the edit.

Several project functions can forward the same unmodified array before
the final native call. Each intermediate call must pass the array as
the sole argument and bind it to the next function's array parameter.
Definition follows the current declarations and stops on a cycle.
References and rename follow the calls back to the written array keys.
Before returning an edit, rename checks for indirect and unresolved
callers of every wrapper along those paths.

Within a function or method, the same analysis follows a literal
array assigned to a local and copied to other locals before a call.
At an `if` join, each possible literal keeps its own key locations.
A single array can feed both a native forwarding function and a
project wrapper chain. The key resolves when all of its consumers
reach the same parameter. An ordinary consumer that could read or
mutate the array breaks that proof. Rename checks the incoming calls
again before editing the key.

The same analysis covers `while`, `do/while`, `for`, and by-value
`foreach` over a separate input. It tracks the distinct written arrays
that can reach each call, including values carried between iterations
and paths that continue or break out of nested loops. A pre-test loop can
run zero times. A post-test loop enters the body before the first test.
Reads of a tracked array in a loop condition and by-reference iteration
fall outside this analysis.

The five-file loop fixture matched all eight definition ranges and key
references and returned ten edits in both storage phases. The preceding
php-analyzer build and the comparison server matched zero definitions over stdio.
PHP 8.5.14-dev and php-rs both printed `[6,13,13,16,19,21,27,33]` with exit
status zero before and after the edits. The fixture runs loops with zero,
one, and several trips and exercises a two-level break and continue. A key in
an unreachable loop body received no definition or edit. Another fixture
passes a local to a by-reference function before replacing its array. The
preceding server's rename changed the key observable through the retained
reference. The updated server rejects the rename. Both VSIX hosts matched all
eight definitions and applied all ten edits. The Lua client followed a key
and applied the same edits. The comparison extension in the first VSIX host
matched none of the eight definitions.

Within a supported body, `try`, `catch`, and `finally` preserve the
array origins on both normal and exceptional paths. An exception while
evaluating the right-hand side of an assignment leaves the old array
available to the catch. A catch variable replaces any previous binding
with that name. A catch without a variable can throw when releasing the
exception object. Finally runs with the array values at each pending
return, exception, break, or continue. Its normal completion preserves
that exit, and a new exit from finally replaces it.

The five-file exception fixture matched all eleven definition ranges and all
eleven key references. Rename from a key returned thirteen edits in both
storage phases, with all five snapshots reused on restart. The preceding
php-analyzer build and the comparison server matched zero definitions over stdio.
PHP 8.5.14-dev and php-rs both printed `[25,2,32,37,39,43,55,61,62]` with
exit status zero before and after the edits. The fixture covers an exception
in an array value, a finally that replaces a return, a finally that throws a
new exception into an outer catch, loop exits that run finally, and an
exception raised by a discarded exception's destructor. It also checks that
an overwritten array key gets no definition or edit. Both VSIX hosts matched
all eleven definitions and applied thirteen edits. The Lua client followed a
key and applied the same edits. The comparison extension in the first VSIX
host matched none of the eleven definitions.

In twelve paired the installed module-file corpus runs, php-analyzer matched 96/96
startup definitions in each storage phase and the comparison server matched
60/96. The highest cold RSS was 374 MiB for this build, 379 MiB for the
preceding php-analyzer build, and 391 MiB for the comparison server. Median restart
indexing was 387, 389, and 396 ms, respectively.

In twelve paired the installed module-file corpus runs with the loop
analysis, php-analyzer matched 96/96 startup definitions in each storage phase and
the comparison server matched 60/96. The highest cold RSS was 379 MiB for
this build, 380 MiB for the prior php-analyzer build, and 392 MiB for the
comparison server. Median restart indexing was 389, 385, and 395 ms,
respectively.

The five-file variable-array fixture exercises two branches, a local copy, a
named wrapper argument, and method callers. php-analyzer matched all four
definition ranges and all four key references over stdio, including when the
references request started at a key. It applied six edits on cold startup and
after restoring all five cached files. The preceding php-analyzer build and the
comparison server matched none of the four definitions. PHP 8.5.14-dev and
php-rs both printed `[4,9,12,13]` with exit status zero before and after the
edits. Changing the intermediate wrapper invalidated its old route. Opening
the new version made keys with a single target resolve to the new parameter
and stopped offering a definition for keys still shared with the old target.
Both VSIX hosts matched all four definitions and applied all six edits. The
Lua client followed a key and applied the same edits. The comparison
extension in the first VSIX host matched none of the four definitions.

In twelve paired the installed module-file corpus runs, php-analyzer matched 96/96
startup definitions in each storage phase. The comparison server matched
60/96. The highest cold RSS was 379 MiB for this build, 384 MiB for the
preceding php-analyzer build, and 391 MiB for the comparison server. Median restart
indexing for the three builds was 372, 371, and 382 ms, respectively.

Find All References can start at a named argument or a resolved array
key, including a key forwarded through project wrappers. It returns the
same locations as a request at the parameter declaration and honors
`includeDeclaration`. Both ends can be open buffers or closed files.
For a uniquely resolved local closure, the result also includes its
direct named calls and literal unpacked keys. An unrelated array key
or a call with multiple possible parameter bindings yields no references
from that key.

The same reference lookup works for an anonymous closure returned by
a factory in another file. Its identity includes the source path and
declaration offset. Named arguments and literal unpacked keys can
resolve through a direct invocation, a local callable variable,
`call_user_func`, or `call_user_func_array`. The lookup rechecks
the intermediate factory files before using their return declarations.
Rename works from the declaration, an explicit argument label, or an
editable literal unpacked key when a named function returns a fresh
closure or arrow function and every indexed caller sends that result
straight to an invocation. This includes `make()(width: 2)`,
`make()(...['width' => 4])`, and a callback such as
`call_user_func_array(make(), ['width' => 4])`. Parameter edits include
the body and matching PHPDoc. The workspace proof resolves function
imports, first-class captures and namespace fallback, checks every native
forwarding hop, and checks closed files for changes. A rename to
`callback` is rejected when it would change binding to
`call_user_func`'s own parameter.
An escaping result, an ambiguous or indirect use of the factory, an
unknown unpacked array, or an include outside the index blocks the
operation. Navigation also follows a closure stored in a local variable.

In a four-file rename fixture, php-analyzer prepared and applied the same four
edits across three files from each of the three starting positions. Both cold
startup and cache restart passed all three requests. The preceding build
passed zero, and the tested the comparison server stdio session did not
advertise rename. Both VSIX hosts and the Lua client applied the edits with
php-analyzer. The comparison extension in the first VSIX host returned no complete
edit in the tested profile, where paid-feature access was unverified. PHP
8.5.14-dev and php-rs both printed `3 4 11` and exited successfully before
and after applying the edits. The cache restart also verified that editing a
closed file on disk or opening a new use that stores the closure blocks the
rename.

The native-forwarding fixture mixed direct calls, an imported alias, a
first-class forwarder, a nested native chain and literal unpacking. php-analyzer
generated the same nine edits from all eight starting positions, both on cold
start and after restoring four cached files. The preceding build returned no
complete edit for the mixed fixture. The tested the comparison server stdio
session did not advertise rename, and its editor extension returned no
complete edit. Paid-feature access was unverified. Both VSIX hosts and the
Lua client applied all nine edits with php-analyzer. PHP 8.5.14-dev and php-rs
agreed on output and exit status before and after the edit.

In a four-file fixture, two factories deliberately declare closures at the
same byte offset. In both storage phases, php-analyzer matched all five definition
ranges and all ten reference sets across the two declaration settings. The
preceding build matched three definitions and no complete reference sets. The
comparison server matched none of these definitions or complete reference
sets. The updated php-analyzer withheld results after an intermediate factory file
changed on disk. Opening the modified file made the four calls resolve to the
other closure. A call that could use either closure had no unique reference
set. Both VSIX hosts and the Lua client returned the complete reference set
from all four tested calls to the first closure. From its declaration, the
comparison server in the first VSIX host returned two of the six locations.

In twelve paired the installed module-file corpus runs, php-analyzer matched 96/96
startup definitions in each phase and the comparison server matched 60/96.
Cold peak RSS was 379 MiB for this build, 374 MiB for the preceding php-analyzer
build, and 392 MiB for the comparison server. Median restart indexing was
401, 398, and 398 ms, respectively.

The reference fixture starts at a direct named label, an unpacked array key,
a native forwarding key, and a key passed through two project wrappers.
php-analyzer matched the complete parameter reference set in all 64 stdio requests
across cold startup, cache restart, both declaration settings, and all four
open/closed file combinations. The preceding php-analyzer build and the comparison
server matched none of the complete sets. Two local-closure keys also matched
their parameter reference sets on both starts. After a bridge file changed on
disk, the old references were withheld. Opening the new buffer resolved the
key's new target. Both VSIX hosts and the Lua client matched the parameter's
reference set from all four call sites with php-analyzer. In the first VSIX host,
the comparison server returned three of the six expected locations from the
declaration and never returned the complete set from a call site.

The five-file chain fixture has three keys passed through multiple wrappers
and one passed directly to the native forwarding wrapper. php-analyzer matched all
four definition ranges, returned all four keys as references to the target
parameter, and applied six edits when rename started from a key. Cold startup
and restart produced the same results, with all five snapshots reused on
restart. The single-wrapper build matched one of the four definitions. The
comparison server matched zero over stdio. Its paid-feature license state was
unverified. PHP 8.5.14-dev and php-rs both printed `[4,9,12,13,15]` with exit
status zero before and after the edits. Changing a middle file on disk
invalidated the result. Opening the modified file sent the same key to the
new target. The updated build rebuilt the previous build's cache in the same
storage directory and reused all five new snapshots on its next restart. Both
VSIX hosts matched all four definitions and applied all six edits. The Lua
client followed a key and applied the same edits. The comparison extension in
the first VSIX host matched none of the four definitions.

The index looks up incoming array arguments by their call reference.
In a synthetic file with 8,192 wrappers, rename returned all 8,194 edits.
The median of four warmed requests was 44.5 ms. The intermediate build
that scanned the wrapper declarations for each call took 64.0 ms.

In twelve paired the installed module-file corpus runs with the chain index,
php-analyzer matched 96/96 startup definitions in each storage phase and the
comparison server matched 60/96. Median time from launch to the first correct
definition was 237 ms cold and 203 ms on restart for php-analyzer, compared with
1,033 and 313 ms for the comparison server. The highest cold RSS was 380 MiB
for php-analyzer, 383 MiB for the preceding build, and 392 MiB for the comparison
server.

The three-file wrapper probe uses a local copy, a positional array, and a
named array argument. php-analyzer matched both definition ranges, found both key
references, and returned four edits on cold start and after reusing all three
snapshots. The preceding build and the comparison server matched zero
definitions over stdio. PHP 8.5.14-dev and php-rs both printed `[4,9,12]`
with exit status zero before and after the edits. A disk edit invalidated the
old route, and opening the edited wrapper retargeted the same key to the new
declaration. Both VSIX hosts matched both definition ranges and applied all
four edits. The Lua client followed a key and applied the same edits. The
comparison extension in the first VSIX host matched zero definitions. Its
paid-feature access was unverified.

The 147 navigation and 145 editing checks passed. The five installed
frameworks and their source checkouts passed the 20 percent
performance gate with 252/252 correct startup probes per storage phase
in each set.

In twelve paired the installed module-file corpus runs, php-analyzer matched 96/96
startup definitions in each storage phase. The comparison server matched
60/96. The highest cold RSS was 384 MiB for this build, 375 MiB for the
preceding php-analyzer build, and 395 MiB for the comparison server. The median
time from process launch to the first correct definition was 210 ms cold and
181 ms after a cache restart for this build, compared with 964 and 295 ms for
the comparison server. Median restart indexing was 372 and 382 ms,
respectively. php-analyzer reused all 14,222 snapshots on each restart.

The index-resolved fixture uses a constant, two cross-file factories and a
branch with two forms of the same native callable. php-analyzer matched all five
definitions and returned the expected edits for all six rename requests over
stdio on cold start and after reusing three cached files. The previous build
matched zero. Find All References returned all five argument locations, and
each supported Prepare Rename. The comparison server matched zero of the five
definitions and did not advertise rename in the tested session. Its
paid-feature access was unverified. Both VSIX hosts and the Lua client
applied all eight edits. The comparison extension in the first VSIX host
matched zero of the five definitions. PHP 8.5.14-dev and php-rs gave
identical output and exit status before and after applying the edits, with
both sides of the branch exercised. A stale factory or a branch leading to an
ordinary callable blocks rename if it leaves the forwarder ambiguous. Unsaved
factory changes update the binding without reopening the caller. The release
build passed 252 cold-start and 252 restart probes across five frameworks
within the 20 percent gate.

The callable-array fixture covers direct and aliased pairs, a cross-file
factory, named forwarding slots, explicit `->__invoke()` and
`Closure::fromCallable`. php-analyzer matched seven definitions and the expected
edits for eight rename requests on cold start and after reusing three cached
files. Find All References found all seven keys and each supported Prepare
Rename. The previous build matched one definition and zero rename requests.
The comparison server matched zero of the seven definitions and did not
advertise rename in the tested stdio session. Its paid-feature access was
unverified. Both VSIX hosts and the Lua client applied all ten edits. The
comparison server in the first VSIX host also matched zero of the seven
definitions. PHP 8.5.14-dev and php-rs preserved output and exit status after
the edits. The release build passed 252 cold-start and 252 restart probes
across five frameworks within the 20 percent gate.

Six same-machine runs per build and framework matched all 156 cold
startup probes and all 156 restart probes for each build. The optimized
build groups callback assignments by variable name. It still resolves
lexical scope at lookup time and checks earlier records when the
walker has already recorded a later write.

| Cold index completion median | Before delegated inference | Delegated inference | Indexed assignment history |
|---|---:|---:|---:|
| Collections | 267 ms | 280 ms | 273 ms |
| Components | 818 ms | 838 ms | 829 ms |
| CMS | 263 ms | 296 ms | 272 ms |

The callable coverage probes exercise 37 call sites, with 18 incomplete
contracts and 19 controls. The updated php-analyzer matched all 37 over stdio, in
both VSIX hosts. The previous build and the comparison server each matched 19
over stdio. The comparison server matched the same 19 in the first VSIX host.
The previous php-analyzer build flagged one real gap and one equivalent
class-string signature. The fixtures cover class and interface ancestry,
closed boolean unions, container keys and values, covariant templates, and
native `Closure` declarations. An unsaved import change that widened the
provider's callback parameter cleared the consumer warning over stdio and in
both editors. The same warning was available when starting with a cached
provider. Representative input and return cases matched PHP 8.5.14-dev.

Both builds passed all 156 cold startup probes and all 156 cache restart
probes. Across six runs per framework, median cold indexing was 270 ms on the
collections corpus, 827 ms on the components corpus, and 271 ms on the CMS
corpus for the coverage build, compared with 273, 828, and 272 ms for its
predecessor.

The array-shape and intersection probes exercise 44 callback call sites, with
21 incompatible contracts and 23 controls. The updated php-analyzer matched all 44
over stdio, in both VSIX hosts. The preceding build and the comparison server
each matched the 23 controls over stdio. The comparison server matched the
same controls in the first VSIX host. The cases cover optional and required
fields, nested and open shapes, native arrays, intersections and unions of
intersections. The cache test covers rebuilding a snapshot from the preceding
build, recovering the diagnostic from the new snapshot on restart, and
clearing it after an unsaved edit to an imported shape alias. The same edit
cleared the diagnostic in both VSIX hosts. Twelve representative runtime
checks matched PHP 8.5.14-dev.

Both php-analyzer builds passed all 156 cold startup probes and all 156 cache
restart probes. Across six runs per framework, median cold indexing was 274
ms on the collections corpus, 833 ms on the components corpus, and 273 ms on
the CMS corpus for the updated build, compared with 270, 825, and 274 ms for
the preceding build.

The delegated unpacking probes cover 38 call sites. php-analyzer reported all 22
incompatible callbacks and passed all 16 controls over stdio, in both VSIX
hosts. The preceding build and the comparison server each passed the 16
controls over stdio. The comparison server matched the same results in the
first VSIX host. The fixtures cover numeric and named keys, ordering across
unpack operands, overwrites within an array, array union, and forwarding
through functions and methods. A cache restart preserved the cross-file
diagnostic, and an unsaved edit to the unpacked callback cleared it over
stdio and in both VSIX hosts. Thirty-three runtime checks matched PHP
8.5.14-dev. The configured-version tests cover the introduction of unpacking
inside an array in PHP 7.4, string keys in argument unpacking in PHP 8.0, and
named arguments after unpacking and string keys inside array spreads in PHP
8.1. [PHP argument
rules](https://www.php.net/manual/en/functions.arguments.php) · [PHP array
rules](https://www.php.net/manual/en/language.types.array.php)

Both php-analyzer builds passed all 156 cold startup probes and all 156 cache
restart probes. Across six runs per framework, median cold indexing was 270
ms on the collections corpus, 828 ms on the components corpus, and 273 ms on
the CMS corpus for the updated build, compared with 273, 830, and 274 ms for
the preceding build.

The local and indexed unpacking probes cover 36 call sites. php-analyzer reported
all 17 incompatible callbacks and passed all 19 controls over stdio, in both
VSIX hosts. The preceding build and the comparison server each passed the 19
controls over stdio. The comparison server matched the same controls in the
first VSIX host. The fixtures cover local assignments and copies, mutation
barriers, constant offsets and imports, cyclic constants, and callable
strings and public static method pairs. All 36 runtime checks matched PHP
8.5.14-dev. After a workspace cache restart, php-analyzer reused snapshots of the
constants file, the relay and the consumer. Changing only the constant in an
unsaved buffer cleared the consumer diagnostic over stdio and in both
editors.

Both php-analyzer builds passed all 156 cold startup probes and all 156 cache
restart probes. Across six runs per framework, median cold indexing was 273
ms on the collections corpus, 830 ms on the components corpus, and 273 ms on
the CMS corpus for the updated build, compared with 273, 828, and 272 ms for
the preceding build.

The PHP 8.5 callable constant probes cover 33 call sites. php-analyzer reported all
23 incompatible callbacks and passed all ten controls over stdio, in both
VSIX hosts. The preceding build and the comparison server each passed the ten
controls over stdio. The comparison server matched the same controls in the
first VSIX host. The fixture covers namespace imports and fallback, static
anonymous functions, method visibility at capture, and trait composition and
inheritance. All 33 runtime checks matched PHP 8.5.14-dev. The two upstream
constant-expression suites passed 65 tests with one OPcache test skipped
because the reference build lacked that extension. The cross-file cache test
preserves the diagnostic after restart. An unsaved change to the closure's
declaring import clears it over stdio and in both VSIX hosts.

Both php-analyzer builds passed all 156 cold startup probes and all 156 cache
restart probes. Across six runs per framework, median cold indexing was 273
ms on the collections corpus, 825 ms on the components corpus, and 275 ms on
the CMS corpus for the updated build, compared with 274, 833, and 274 ms for
the preceding build.

The direct constant call probes cover 34 call sites. php-analyzer reported all 20
argument problems and passed the 14 controls over stdio, in both VSIX hosts.
The preceding build reported none of the 20 problems. The comparison server
reported two over stdio and in the first VSIX host, an unknown named argument
and a missing required argument. It also reported an undefined constant on a
control where the target could not be resolved. That diagnostic is
independent of the argument checks. Runtime output and exit status matched
PHP 8.5.14-dev for all 34 cases. The cross-file fixture checks signatures,
named-argument navigation, return type definitions and member completion
after an unsaved provider edit. The Lua client verified all four paths using
the release server.

Both php-analyzer builds passed all 156 cold startup probes and all 156 cache
restart probes. Across six runs per framework, median cold indexing was 273
ms on the collections corpus, 833 ms on the components corpus, and 275 ms on
the CMS corpus for the updated build, compared with 272, 825, and 274 ms for
the preceding build.

The constant call index passed all 12 reference, call hierarchy and rename
probes at cold startup and after reusing the three cached source files. The
preceding build passed two. The comparison server found the direct-call
control with the declaration open and the caller closed. It returned no
indirect invocations in the function, private method, and named parameter
reference probes, including after an unsaved target change. The tested the
comparison server session did not advertise call hierarchy or rename.
Paid-feature access was unverified.

Both VSIX hosts and the Lua client found references in a closed caller,
followed an unsaved constant provider edit and applied the parameter rename
to the new target. PHP 8.5.14-dev and php-rs produced identical output and
exit status across the five original, renamed, and retargeted fixture
variants. Both php-analyzer builds passed all 156 cold startup and 156 cache
restart probes on the three frameworks. Across six cold runs per framework,
median indexing was 273 ms on the collections corpus, 829 ms on the
components corpus and 275 ms on the CMS corpus for the updated build,
compared with 274, 837 and 277 ms for the preceding build.

The mixed-template edit session checks CSS values, browser members, selector
navigation on both sides of an echo, and range formatting inside a quoted
`style` attribute. It also checks completion after an unsaved edit leaves a
selector unfinished. The updated php-analyzer passed all 11 probes over stdio. The
preceding build passed two. The comparison server matched none of the 11
expected results. Its browser member completion inserted `querySelector`
after an echo already emitting `query`. Its range edit crossed the selected
attribute fragment. PHP 8.5.14-dev and php-rs agreed on the emitted output
and exit status for all five original or edited template variants. The
packaged php-analyzer extension passed all 10 checks in both VSIX hosts. The
comparison extension in the first VSIX host matched none of the eight shared
completion, navigation, and formatting probes. Both php-analyzer builds passed
156/156 framework probes at cold startup and after a cache restart. Median
cold indexing increased from 273 to 275 ms on the collections corpus, 833 to
840 ms on the components corpus, and 280 to 283 ms on the CMS corpus across
six runs per framework.

CSS and JavaScript selector lookup now resolves HTML IDs and classes whose
values include known PHP short echoes. Navigation selects the source that
contributes to the rendered name. Literal echo text can be selected within
its quotes, while a computed part maps to its whole echo. The HTML scanner
uses the rendered attribute boundaries, so spaces from an echo can separate
class names or terminate an unquoted attribute. Unknown output still leaves
partially known names unresolved.

CSS and DOM requests share the selector index for the current file analysis.
An edit rebuilds the analysis, so the next query builds an index for the new
text. On a synthetic 1,600-row template, median repeated definition latency
for a static control selector was 0.31 ms, compared with 0.47 ms on the
preceding release build and 6.7 ms when rendering the template for each query.

The updated server passed all 18 selector probes over stdio and in both
VSIX hosts. They check navigation ranges, completion edits, replacement
selectors after an unsaved attribute change, and rejection of obsolete or
dynamic names. The preceding build and the comparison server passed the four
negative controls over stdio. The comparison server passed the same four in
the first VSIX host. PHP 8.5.14-dev and php-rs rendered identical output and
exit status for six saved, unsaved, and completion-edit variants.

The namespace move probes cover preparation, a closed provider file and an
open provider with an unsaved caller. The updated php-analyzer passed all three and
all 87 editing probes. The earlier binary passed the 84 existing editing
probes. The comparison server did not advertise rename in the tested session,
where paid-feature access was unverified. Applying the ordered edits in both
VSIX hosts and the Lua client preserved changes in two unsaved buffers. The
PHP 8.5 reference CLI produced matching output and exit status before and
after moving the fixture. Dry runs on the pinned collections corpus and the
components corpus checkouts returned the expected class file operation and
generated native edits in 47 files for the collections corpus's `Stringable`
and 500 files for the components corpus's `Request`.

The first VSIX host 1.149.0 passed 19 checks and the Lua client 0.12.7 passed
20. Both clients applied the import quick fix, the method implementation
action and the PHPDoc action. They found the direct parents and children in
the type hierarchy, included an unsaved subclass and returned the expected
incoming and outgoing call ranges. The first VSIX host executed the packaged
Code Lens command, and the Lua client ran its Code Lens command to open the
reference in quickfix. Both clients returned the expected PHP and HTML
document links. A Command-click on the HTML link in the first VSIX host
opened the CSS target, and the Lua client opened it from the returned URI.
The applied edits produced identical output and exit status with the pinned
PHP 8.5.14-dev CLI and php-rs.

The debug adapter stopped both clients at a breakpoint. The first VSIX host
requested inline lookups for the stopped frame. The Lua client displayed the
matching values as virtual text. The debugger supplied `$input = 5`, `$value
= 7` and `$Value = 4`. The lookups excluded a variable in another scope and
an assignment after the breakpoint.

The comparison extension in the first VSIX host resolved the definition
control with reference lenses and undefined type diagnostics enabled. It
matched none of the ten shared assertions for applied actions, call and type
hierarchy, the resolved reference lens and the document link targets. The
license state of that session was unverified.

The preceding php-analyzer build returned an empty outgoing call hierarchy in the
Lua client when a workspace was reported under macOS `/var` and its documents
under `/private/var`. The server now reconciles resolved paths at the
workspace root and keeps each open buffer's URI for diagnostics and edits.
Protocol tests cover a symbolic-link root, unsaved calls, closed-file updates
sent under the resolved spelling, versioned class rename and workspace-folder
changes. They also exercise a client that explicitly opens both URI spellings
as separate buffers.

The packaged extension passed 20 checks in the first VSIX host with that
split in path spelling. The Lua client passed 25 checks, including a PSR-4
file rename that preserved a dirty caller and updated a closed subclass. The
files saved by the Lua client produced matching output and exit status on PHP
8.5.14-dev and php-rs.

In a stdio definition probe, all three servers resolved the saved class
before opening it and after closing it. With its declaration moved by an
unsaved edit, the updated php-analyzer returned one target at the live range and
URI. The preceding build and the comparison server both kept a stale disk
target alongside the live target. The comparison profile's license state
was unverified.

Both php-analyzer builds passed 48/48 the installed module-file corpus startup
probes in each storage phase, with six runs per build. Median cold indexing
was 1,313 ms before the change and 1,310 ms after it. Median restart indexing
was 418 and 421 ms. Each restart reused all 14,222 snapshots, and the build
passed the 20 percent same-machine gate.

Resume in this order.

1. Extend delegated unpacking to additional control flow. Track uses of
   factory-returned anonymous closures through local aliases so parameter
   rename can prove those calls safe to edit.
   Follow shared argument arrays through more call forms and refine
   catch matching when the thrown type is known.
   Extend callable-array inference to pairs whose
   receiver type and closure identity are both discovered only at request time.
   Bind trait closures to their composing classes and test projections in
   libraries that combine several constant providers.
2. Keep peak RSS comparisons for the installed module-file corpus.
   Record per-run peaks together with coverage, matched-probe latency,
   binary hashes and corpus revisions. Verify license state when comparing
   paid features.

### Editing incomplete PHP

During analysis of an open buffer, php-analyzer can finish missing trailing
punctuation to recover the current expression and enclosing scopes. It can
also recover after an indented missing semicolon, a stray byte or a malformed
expression statement with clear boundaries. When a call or array expression
is left open immediately before a declaration, a statement terminator or a
closing brace, analysis can skip the interrupted statement and continue.
Later declarations retain their
original positions and appear in the document outline. Hover and definition
prefer an existing property or constant when a bare member name could be a
method. Diagnostics and formatting use the original buffer.

## Limits

- Name resolution uses namespace and import rules and the indexed
  declarations. Composer maps guide scan order. A project class needs an
  indexed declaration or a builtin stub.
- Type inference is best effort: literals, `new`, casts, concatenation,
  arithmetic (following the operand types), `??`, ternaries, typed
  parameters, catch types and `static` initializers are tracked, as are
  declared return types of functions, including indexed cross-file functions,
  same-file and builtin methods, and
  declared property types. Method returns follow inherited declarations, chained
  calls, and `static` resolved against the receiver; property reads follow
  inherited, static and promoted properties, with `self` bound to the declaring
  class. `void`/`never` returns are not values. `match` arms and the declared
  return types of closures/arrow functions called through variables are
  tracked, including a later reassignment. When a callable has multiple
  resolved targets, its result joins their return types after applying the
  call's arguments. This includes named arguments and literal closure
  argument unpacking. A target with a proven native `never` return does not
  contribute a value to that union. When every target stops execution, the
  call can also mark subsequent code unreachable. Same-file docblock `@return`,
  `@param` on untyped parameters and a `/** @var T */` immediately before an
  assignment refine these types. For indexed named functions, native return
  types and simple `@return` types are resolved in the declaration's namespace
  and import context. Generic PHPDoc types preserve their arguments. Callable
  `@param` signatures can infer untyped parameters in inline closures and
  arrow functions, including templates nested inside arrays, array shapes,
  and nullable types. A documented `static` return preserves the receiver's generic
  arguments through a chain such as `filter()->map()`. These types feed inlay hints, variable hover,
  type definition and direct member completion. Member navigation and reference
  searches inside callbacks also use these types, including in closed files.
  The hint toggle is
  `inlayHints.closureParameterTypes` (default `true`). Explicit
  `@extends Parent<...>` mappings pass template bindings through class
  inheritance, including when an inherited method returns a template directly.
  Template, inheritance, and callable parameter tags with `@phpstan-*` and
  `@psalm-*` prefixes participate in the same mappings across multiple
  inheritance levels. When a parameter has multiple annotations,
  `@phpstan-param` takes precedence over `@psalm-param` and `@param`.
  Instance and static property reads substitute inherited templates into PHPDoc.
  A compatible native type constrains that refinement, and nullsafe reads
  preserve null in callback outputs. Instance reads and completion also use
  inherited `@property` and `@property-read` annotations. Go to Definition
  opens the annotation when the class has no declared property of that name.
  A callable's output template can be inferred from a declared return type,
  a first-class callable, a literal function or method name, a two-element
  callable array, an object with `__invoke()`, or a closure body. Callbacks can be passed
  directly or through a local variable. Mapping users to names yields `Collection<int, string>`.
  Conditional expressions, `match` arms and closure `if` returns contribute
  their value types to the output template. Local assignments from branches
  that continue are joined when the paths meet. A path with no return adds `null`.
  In closure bodies with supported statements, returns from `try` and
  potentially reachable `catch` blocks contribute to the result. A return
  or throw from `finally` replaces a pending return on that path. Reads in
  `catch` and `finally` remain conservative for locals written before
  exceptional control flow.
  Closure return inference also follows `while`, `do/while` and `for`
  with simple conditions and loop updates. It retains the types of bindings
  untouched by the loop and treats bindings that can change across repeated
  iterations conservatively. By-value `foreach` supplies keys and values
  from arrays and generic iterables, retains the path where the iterable may
  be empty, and supports nested, positional and keyed destructuring.
  Destructuring assignments and loop bindings resolve literal keys and
  side-effect-free keys with known alternatives. Later slots can read locals
  assigned by earlier slots. When a key and
  value target write the same local, the key is the final value.
  In a `switch` with a side-effect-free subject and labels, closure inference follows
  direct case entry, default selection and fallthrough. It narrows known
  integer cases and boolean switches using PHP's comparison and truthiness
  rules.
  Literal `break` and `continue` levels carry locals to the target loop or switch,
  including through `finally`. A return or throw in `finally` cancels a
  pending jump on that path. Reference iteration, reference slots and
  destructuring keys with side effects remain outside callback analysis.
  A callback that runs `new $class()` with a `class-string<T>` input carries
  `T` into the mapped collection and subsequent reads such as `first()`.
  Both generic return branches are preserved for Eloquent's `Collection::map()`.
  An inherited `static<TKey, TResult>` return projects back to the subclass's
  template slots, including reordered parameters, fixed keys, and branches
  inside parenthesized or nullable returns. If the mapped
  type cannot be expressed by the subclass's template mapping, the result
  keeps the declaring collection's mapped types. For a union of generic
  receivers, callback parameter hints combine the inherited types from each
  branch. The mapped result keeps each branch's key and callback return type
  together. Method completion and signature help offer the members and
  call signatures from those branches. Hover displays distinct native,
  builtin and PHPDoc member declarations with their documentation. Definition
  can open multiple method declarations, and rename requires a single
  declaration identity. Chained calls preserve the deduced return types from
  each branch, including builtin methods. A short-circuited `?->` branch
  skips later method calls, property reads and array dereferences in the same
  chain, including through grouping parentheses. Assignments materialize the
  result as an ordinary nullable value.
  `@param-out`, `@phpstan-param-out` and `@psalm-param-out` refine the
  type of a variable after it is passed to a documented reference parameter.
  This includes positional and named arguments, inherited method contracts,
  and output types that depend on PHPDoc templates or call arguments.
  For a union receiver, php-analyzer combines the outputs of all documented branches.
  A union with an output contract on only some branches is treated as mixed.
  `@phpstan-assert` refines a local variable passed to a documented function or
  method after it returns. `@phpstan-assert-if-true` and
  `@phpstan-assert-if-false` refine the branches of a direct call used as a
  condition, including in short-circuit expressions. Assertions support
  negated types, one-sided assertions marked with `=`, inherited method
  contracts, and types inferred from template arguments.
  Assertions on a method's `$this->property` or zero-argument `$this->getter()`
  apply to direct calls on a local variable or `$this` in statements and
  conditions.
  For example, `Collection::isNotEmpty()` refines `first()` and `last()`
  to the collection's item type. A write to the receiver or a
  potentially mutating operation discards those refinements.
  Built-in predicates such as `is_null()`, `is_string()`, `is_array()` and
  `is_object()` also refine local variables in their true and false branches.
  `is_a()` and `is_subclass_of()` accept a class constant or literal class name
  as the target. Where PHP allows class strings, the narrowed type carries
  through dynamic construction and static method calls. Function imports
  and workspace declarations participate in lookup before built-in fallback.
  `isset()` refines local variables and repeated reads of array offsets
  and accessible instance properties, including nested paths. Multiple
  operands are evaluated left to right and share facts on the successful
  path. Reassignment of the receiver or offset key invalidates the fact.
  Reads through hooks, magic properties and `ArrayAccess` retain the
  declared type. The surviving path after `?? throw` uses the same facts.
  Generic arrays, lists and `T[]` propagate element types through indexed reads.
  PHPDoc array shapes preserve field types for literal keys and for computed
  offsets with a finite set of known keys. This includes indexed constants,
  local string and integer literals across assignments and branches, PHPDoc
  literal unions, conditional expressions, `match`, and boolean callback
  parameters used as array keys. Callback results can carry those field
  types into a generic return. Shape annotations can refine matching native
  array returns on methods.
  PHPDoc `key-of<T>`, `value-of<T>`, and `T[K]` specialize generic function and method
  returns from the actual array and key, including inherited templates
  and nested offsets. A sealed shape supplies its known keys. An open
  shape allows additional keys, so reads of unlisted fields stay unknown.
  Assignments and `foreach` support keyed, positional, and nested array
  destructuring. Loop keys and values inherit generic iterator contracts
  through `IteratorAggregate`, `Iterator`, and `Traversable`. When a contract
  leaves a type open, the server can use `getIterator()`, `key()`, or
  `current()` declarations.
  Within conditional branches, `instanceof` and strict comparisons with
  `null` narrow local variables. After the conditional, inference joins the
  local types from paths that can reach the following statement. Guards
  that return, throw, break or continue can therefore narrow the remaining
  path.
  For `&&` and `||`, right-hand operands see the types guaranteed by the
  left-hand outcome that evaluates them. Assignments in a short-circuited
  operand only contribute types on paths where that operand runs.
  Ternary arms keep separate local types, and `?? throw` removes the null
  branch. An expression guard such as `$value instanceof T || throw ...`
  carries its surviving type to subsequent statements.
  Trait use annotations (`@use Trait<...>`) pass template bindings into
  trait methods. Callback outputs can infer templates inside arrays and
  generic collection alternatives, including `Collection::flatMap()`. Method
  arguments can also bind templates such as `class-string<T>`, so
  `mapInto(User::class)` carries `User` into later callbacks. Static methods
  such as `Collection::times()` also infer template arguments from callbacks.
  Small array literals carry their key and element types into generic iterable
  parameters, for example `Collection::make([new User()])`. Callback parameter
  hints also use template bindings from sibling arguments and inferred callback
  return types for named functions and methods, as in `Collection::reduce()` with an explicit initial value or the default `null`. Literal boolean defaults
  also participate in binding. Calls with unpacked arguments skip default
  inference.
  Callable signatures also handle parameter names, reference markers, optional
  and variadic parameters, and `$this` as the full generic receiver type.
  Functions and methods called inside a callback infer their own templates
  from the callback inputs and named arguments. Nested callbacks propagate
  return types through their enclosing calls. They can use their own
  parameters, arrow captures and explicit by-value closure captures.
  Callbacks can supply template inputs to later parameters in the declared
  signature, including when arguments are named. Alternative callback outputs
  can bind the same template to a union, as in `Collection::when()` and
  `Collection::unless()`. A `$this` return branch preserves the receiver's type arguments.
  Conditional PHPDoc returns are evaluated at call sites, including nested
  branches and `@phpstan-return` or `@psalm-return`. Class-string tests can
  bind a class template. Boolean and integer literal tests select known
  branches, including through indexed literal class constants used as
  arguments or defaults. Unresolved conditions preserve the possible return
  types. Conditions inside generic arguments also use the call's argument
  types. `Collection::groupBy()` uses the callback's return type for the outer
  key and the value of `preserveKeys` for the keys of each nested collection.
  First-class function and method callables select the closure branch even
  through a local alias or inside another collection callback.
  Implementations without a return annotation can inherit one from a parent
  method or interface. Call arguments and defaults follow the implementation's
  parameter list, and inferred types must fit its native return declaration.
  Inherited callable parameter annotations also supply closure parameter
  types, unless the implementation provides its own callable signature.
  Generic `@method` signatures use the receiver's template arguments in
  hover, signature help and member completion, including through inheritance
  and documented mixins.
  For missing properties and methods, return inference can use the receiver's
  real `__get()`, `__call()` or `__callStatic()` contract. Conditional PHPDoc
  can match the exact member name, and method arguments are available as the
  handler's argument array. Native return types constrain the refinement.
  Unbounded shape keys and complex callback control flow remain limited.
  Unknown types leave analysis conservative.
- With a dangling `->` or `?->`, the server attempts a position-preserving
  repair. For incomplete input at EOF it may parse the preceding complete
  prefix. Recovered declarations retain source positions and the original
  syntax diagnostic remains visible. Other errors fall back to token-level
  features such as completion, folding and semantic tokens.
- Files that are not valid UTF-8 are not indexed: LSP positions are UTF-16 in
  a UTF-8 document, so their ranges cannot be served accurately.
- Local-variable analysis skips scopes whose names can be created dynamically.
