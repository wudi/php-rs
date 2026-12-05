# php-ls: the PHP language server

`php-ls` is a PHP 8.5 language server that speaks LSP 3.17 over stdin/stdout.
Syntax comes from this repository's own `php-lexer` and `php-parser`, so the
server needs no `php` binary and no Composer autoloader at runtime. Positions
use UTF-16, documents sync incrementally, and every feature works on unsaved
buffers.

The crate lives at `crates/php-ls`; the binary is `target/release/php-ls`.


## Build and run

```bash
git submodule update --init
cargo build --release --locked -p php-ls
target/release/php-ls        # LSP over stdin/stdout
target/release/php-ls --stdio  # same; accepted for editor configs that pass it
```

The build reads the [JetBrains/phpstorm-stubs](https://github.com/JetBrains/phpstorm-stubs)
submodule in `crates/php-ls/third_party/phpstorm-stubs` and generates builtin
functions, classes, constants and signatures. It selects PHP 8.5 signatures
using the upstream `PhpStormStubsElementAvailable` and `LanguageLevelTypeAware`
attributes. To update the stubs, check out the desired upstream revision in the
submodule and stage the submodule path in the parent repository.

Protocol logs and error output go to stderr. Nothing is written to stdout
except framed LSP messages.

## Editor setup

### Neovim

For Neovim 0.11 and newer, register the server with the built-in LSP
configuration API:

```lua
vim.lsp.config('php_ls', {
  cmd = { '/path/to/php-rs/target/release/php-ls', '--stdio' },
  filetypes = { 'php' },
  root_markers = { 'composer.json', '.git' },
  init_options = {
    indexVendor = true,
    inlayHints = { parameterNames = true, returnTypes = false },
  },
})
vim.lsp.enable('php_ls')
```

With older Neovim versions and `nvim-lspconfig`, register it as a custom
server:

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

### VS Code and Cursor

The repository includes a production-ready VS Code client in
`tools/php-ls-vscode`. It supports VS Code and Cursor, starts the server over
stdio, persists the workspace index, forwards configuration changes, and
provides status, restart, output, cache, and Code Lens commands. VS Code does
not start arbitrary LSP servers from `settings.json` alone, so install this
client instead of adding a generic LSP setting.

Build the server and package the client from the repository root:

```bash
cargo build --release --locked -p php-ls
cd tools/php-ls-vscode
npm install
npm run vscode:prepublish
npx @vscode/vsce package --allow-missing-repository \
  --out php-rs-language-server.vsix
cd ../..
```

Install the generated `.vsix` from the Extensions view, or use the matching
editor CLI:

```bash
code --install-extension tools/php-ls-vscode/php-rs-language-server.vsix --force
cursor --install-extension tools/php-ls-vscode/php-rs-language-server.vsix --force
```

The client resolves `php-ls` in this order:

1. `phpLs.serverPath`, if configured;
2. `target/release/php-ls` under the first workspace folder;
3. `php-ls` on `PATH`.

The workspace setting is portable and works for a checkout at any path:

```json
{
  "phpLs.serverPath": "${workspaceFolder}/target/release/php-ls"
}
```

The client appends `--stdio` automatically when using stdio transport. Do not
add `--stdio` to `phpLs.serverPath`; doing so would pass the flag twice and
make `php-ls` exit with an argument error. If the executable is missing, the
client offers a **Download php-ls** button linking to
<https://github.com/wudi/php-rs>, and an **Open Settings** button for changing
the path.

Available commands include:

- `php-rs: Restart Server`
- `php-rs: Show Server Output`
- `php-rs: Clear Index Cache`

Set `phpLs.codeLens` to `true` to enable reference, implementation, override,
and trait-user Code Lens. The client registers the command adapter required by
`initializationOptions.codeLensCommand`.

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
| View | `foldingRange`, `selectionRange`, `semanticTokens/full`, `semanticTokens/range`, `inlayHint`, `documentLink`, `codeLens` + `codeLens/resolve`, `inlineValues` |
| Hierarchy | `prepareCallHierarchy` + incoming/outgoing calls, `prepareTypeHierarchy` + supertypes/subtypes |
| Workspace | `didChangeConfiguration`, `didChangeWatchedFiles`, `didChangeWorkspaceFolders`, `$/progress`, `$/cancelRequest` |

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
  synthetic path under `/__php-ls-untitled__/` and back.

## Diagnostics

Parser errors are always reported. Semantic diagnostics are opt-in:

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
| `diagnostics.returnTypes` | `false` | return values that conflict with a native declaration and paths that can reach its end without a value |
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
and `@var` on typed properties. They also read the PHPStan and Psalm forms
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
| `formattingLayout` | `false` | allow PHP block and statement formatting to move source lines |
| `formattingEmbedded` | `false` | format static HTML tag spacing, CSS and JavaScript in PHP templates |
| `diagnostics.*` | all `false` | semantic diagnostics (table above) |
| `inlayHints.parameterNames` | `true` | parameter-name hints at call sites |
| `inlayHints.closureParameterTypes` | `true` | inferred parameter types for closures and arrow functions |
| `inlayHints.returnTypes` | `false` | return-type hints on declarations |
| `builtins` | `true` | offer builtin functions, classes and constants |
| `documentRoot` | workspace root | base path for document links |
| `codeLensCommand` | unset | client command receiving Code Lens locations |

Changing an index-affecting setting (`exclude`, `extensions`, `indexVendor`,
`maxIndexFiles`, `maxFileSize`, `shortOpenTag`) rescans the roots. A change to
`shortOpenTag` also re-analyzes open documents.

`storagePath` is an initialization-only option. When it is an absolute path,
the server stores its prepared workspace index below `storagePath/php-ls-index`
and reuses it after a restart. Clients should put this directory in their
workspace storage area rather than in the source tree.

The bundled VS Code/Cursor client exposes server settings under `phpLs.*`.
`phpLs.serverPath` selects the executable and is client-only; it is not sent to
the server. The remaining `phpLs.*` settings map to the server settings above.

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
Clients can pass an absolute `initializationOptions.storagePath` in their
own workspace storage area to persist prepared disk files. On restart,
workers rediscover files, read current Composer metadata, and compare the
source contents, analysis options and build fingerprint before restoring
each snapshot. Open buffers are still analyzed from editor text. Missing,
unreadable or corrupt entries fall back to parsing. The client can remove
the `php-ls-index` subdirectory to reclaim the storage.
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
a time as new keys arrive and reuses stored key hashes during growth. Watched-file updates and
fallback polling prepare their changes off-thread and use the same queue.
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
ambiguous, uses argument unpacking, belongs to a dependency, or already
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
Escaping or ambiguous closures, file-scope aliases, unpacked invocations and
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
build.rs      builtin symbol table from JetBrains/phpstorm-stubs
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
stdio. The [CI workflow](../.github/workflows/ci.yml) checks formatting and runs
a `-Dwarnings` release build and the language server tests on branch pushes,
version tag pushes, and pull requests. The job covers `php-ls` and the frontend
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
`phpLs.formattingLayout` to `true` to place declaration braces and split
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
Set `phpLs.formattingEmbedded` to `true` to normalize HTML tag spacing,
format static CSS in `<style>` and `style` attributes, and format JavaScript
in static `<script>` blocks. Static unquoted CSS values are quoted when
formatted. This changes template output whitespace.
Script and style blocks can also format around PHP short echoes whose output
can be determined statically. This includes quoted strings and integer literals,
string concatenation, and integer arithmetic with `+`, `-`, `*` and `%`
whose intermediate values fit both PHP integer widths. The formatter
substitutes the result for analysis and maps its edits to the selected
static text. It skips blocks with dynamic echoes, text nodes and
non-JavaScript script bodies.
CSS and JavaScript range formatting can apply changes inside a partial
selection. The formatter works on the full block for context and checks that
the projected changes preserve the full formatter result. Partial selections
and blocks with PHP echoes have a 256 KiB limit on formatter input and output.
Style attributes still need to be selected in full. Buffers with `__LINE__`
or `__halt_compiler()` skip embedded formatting.

### PSR-4 class file rename

Clients that advertise rename resource operations receive versioned text edits
followed by a file move when the class is alone in a file matching the
workspace Composer PSR-4 mapping. Case-only changes use two ordered moves
through an unused sibling path. Existing destinations are rejected.
Other clients receive the symbol edits through the ordinary workspace edit.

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

### PHPDoc value projections

`value-of<T>` projects the union of value types from a closed array shape
or the value slot from a generic array or iterable. The operand can be a
template bound by a call. `value-of<Class::ARRAY_CONST>` reads indexed literal
class-constant arrays, and `value-of<BackedEnum>` uses known integer or string
backing values. If a backing expression cannot be evaluated, the declared
backing type provides a conservative bound. Dynamic constant arrays and
unknown value types leave diagnostics conservative. The projection participates
in return inference and opted-in argument and explicit return checks.

### PhpStorm metadata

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
for common properties and selected keyword values. CSS declarations that
cross into PHP are skipped.

Static JavaScript script bodies offer keyword, browser global, and selected
`document` and `console` member completion. JSON script blocks, comments,
strings, and script regions spanning PHP are excluded.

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

### Code Lens

Set `codeLensCommand` to an editor command that takes the source URI, source
position and an array of target locations. Lenses resolve reference counts,
implementations, overrides, parent methods and trait users on demand. For
VS Code, configure the command adapter described in the crate README. The default is off.

### Stdio benchmark

```bash
cargo build --release -p php-ls
python3 tests/bench/lsp.py
python3 tests/bench/lsp.py --command 'target/release/php-ls --stdio' \
  --command 'intelephense --stdio'
```

For the framework comparison, prepare shallow checkouts of Laravel Framework
`v12.0.0` (`bd8aeb64`), Symfony `v7.3.0` (`5babe8da`), and WordPress
`6.8` (`6ba3d560`) under `target/lsp-corpora/`. Run both stdio servers on the
same checkouts:

```bash
npm install --prefix target/lsp-bench-tools --no-audit --no-fund intelephense@1.18.5
mkdir -p target/lsp-bench-results
for workload in classes calls chains framework recovery middle-recovery edits; do
  python3 tests/bench/lsp.py --runs 5 --queries 50 --timeout 90 \
    --workload "$workload" --all-startup-probes \
    --corpus laravel target/lsp-corpora/laravel \
    --corpus symfony target/lsp-corpora/symfony \
    --corpus wordpress target/lsp-corpora/wordpress \
    --command 'target/release/php-ls --stdio' --command-version 0.1.0 \
    --command 'target/lsp-bench-tools/node_modules/.bin/intelephense --stdio' --command-version 1.18.5 \
    > "target/lsp-bench-results/$workload.jsonl" || break
done
```

Each run starts a fresh process and temporary server storage. The JSON records
the checkout commit, the machine and runner settings, and the SHA-256 digest
of each command's resolved entry point. Add `--command-version` once per
command to record the version or build identifier, in command order. When
the entry point is a launcher, pin the server it loads as well.
The JSON also records server-reported queue and indexed counts, five sampled
cross-file class definitions per framework, startup and warm request percentiles,
and per-run peak RSS measured with the platform's `/usr/bin/time`. File counts
follow each server's indexing rules. The mixed workloads check the target URI
and require the returned UTF-16 range to contain the entire expected
identifier. References and probes marked exact require the identifier's
range. Warm latency includes successful probes only.
Add `--workload calls` to exercise direct and inherited method calls and
WordPress's global function lookup. Add `--workload chains` to check
declaration jumps through fluent APIs, generic collections and a nullable
static factory.
Use `--workload framework --all-startup-probes` to run the mixed framework
probes for definitions, type definitions, references, completion, hover and
inlay hints. The probes use a temporary subdirectory in each checkout so the
editor document and the indexed source share a workspace. The JSON reports
the first correct definition per run measured from process launch and from
the initialize response, the time and coverage for each probe,
and aggregate and per-method request latency during startup and after indexing. For php-ls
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
Add `--restart` to the `framework` or `composer` workload to measure two process launches
per command and run. The cold launch starts with an empty storage directory.
After a clean shutdown, the restart uses the same directory, workspace and
unchanged probe files. Each command gets its own storage directory, and the
probe files and absolute paths are shared across the commands in that run.
The output adds a `storage_phase` of `cold` or `restart` to each summary.
The OS file cache is left in place in both phases. php-ls reports the
number of snapshots reused as `server_reported_index_counts[].cachedFiles`.
Use `--workload recovery` to measure definition, hover and signature help
while an editor buffer ends inside an unfinished member expression. Use
`--workload middle-recovery` to exercise navigation and the document
outline after a syntax error earlier in the buffer. Use `--workload composer`
with `--corpus composer ROOT` on an installed Symfony Demo checkout containing
Nette Utils, Symfony String and Symfony Deprecation Contracts. This workload
checks four classmap entries and two functions from Composer autoload files.
The result records a SHA-256 digest of `composer.lock`.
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

Run `python3 tests/bench/lsp_correctness.py --command 'target/release/php-ls --stdio'`
for a framework-independent correctness check. Repeat `--command` for another
server. The script saves the raw responses in JSON lines and reports missing
and unexpected completion labels, exact reference ranges, and
document diagnostic lines. Use `--require-clean` to fail on a difference.
Pass one `--command-version` per command to record the tested versions.

Run `python3 tests/bench/lsp_edit_correctness.py --require-clean --command 'target/release/php-ls --stdio'`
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

Run `python3 tests/bench/lsp_indexed_cursor.py --require-coverage --command 'target/release/php-ls --stdio'`
to measure navigation near the end of a large closed file. The fixture checks
exact definition ranges for class references, method references and declarations
after index completion. The script reports per-probe request percentiles, index
completion time and peak RSS. Repeat `--command` to compare binaries or
`--declarations` to vary the source size.
`--type-definition` alternates ordinary function and method calls with
arguments across two closed files to measure the cost of cold navigation.
`--argument-dependent` measures the same sequence with generic contracts
that resolve a different return type in each file.

Run `python3 tests/bench/lsp_type_hierarchy.py --require-coverage --command 'target/release/php-ls --stdio'`
to verify the full and selection ranges returned by type hierarchy in closed
files. The benchmark measures prepare, direct subtypes and direct supertypes
while varying the number of unrelated files and the size of the parent file.
Use `--calls 64` to measure prepare, outgoing calls and incoming calls
with 64 call sites in a closed file.

### Comparison status and next work

Workspace discovery, Composer scheduling, file analysis and disk snapshot
preparation run in background workers. The request loop publishes prepared
records in bounded slices. Open-buffer analysis still runs in notification
order for read-after-edit consistency. Inherited template bindings and
callback return inference drive `Collection::map()` through ordinary PHPDoc
contracts. Use Laravel, Symfony and WordPress as regression corpora and
derive new behavior from PHP, PHPDoc, Composer and LSP rules.

The November 2026 macOS arm64 run compared php-ls `d4424713` with
Intelephense `1.18.5` on clean copies of the pinned checkouts. The run used
`--workload framework --all-startup-probes --restart --runs 8 --queries 104
--timeout 60` and validated identifier ranges. Cells show php-ls first and
Intelephense second. First jump is the median from process launch. Request
percentiles are in milliseconds. The warm columns use `common_warm`, and
peak RSS is the highest observed run in MiB.

| Corpus | Storage | Hits | First jump | Startup P95, P99 | Warm P95, P99 | Peak RSS |
|---|---|---:|---:|---:|---:|---:|
| Laravel | Cold | 104 vs 48 of 104 | 31.482 / 401.943 | 0.785, 2.039 / 2.866, 7.495 | 0.121, 0.130 / 0.211, 0.240 | 175.219 / 578.906 |
| Laravel | Restart | 104 vs 48 of 104 | 31.159 / 259.525 | 0.787, 1.585 / 12.238, 12.325 | 0.120, 0.129 / 0.265, 0.323 | 116.734 / 314.688 |
| Symfony | Cold | 56 vs 48 of 56 | 6.266 / 193.649 | 0.211, 0.699 / 2.864, 5.389 | 0.386, 0.414 / 1.959, 2.305 | 273.578 / 777.656 |
| Symfony | Restart | 56 vs 48 of 56 | 6.015 / 300.471 | 0.505, 0.696 / 68.551, 70.870 | 0.384, 0.408 / 2.145, 2.565 | 219.625 / 408.422 |
| WordPress | Cold | 48 vs 40 of 48 | 30.264 / 545.955 | 0.157, 0.472 / 4.940, 9.589 | 0.139, 0.151 / 5.118, 6.041 | 105.547 / 511.078 |
| WordPress | Restart | 48 vs 40 of 48 | 30.653 / 227.468 | 0.452, 0.542 / 109.435, 110.424 | 0.139, 0.150 / 5.097, 5.660 | 61.828 / 355.938 |

Both servers reported that they handled all the files they queued on cold
start. php-ls queued 2,480 Laravel files, 9,894 Symfony files and 1,651
WordPress files. Intelephense queued 2,629, 10,033 and 1,791 respectively.
The queue counts reflect each server's file selection rules. The hit column
counts correct responses to the common probe suite.

The compared release binary passed 116 core checks and 84 editing checks.
Both suites run in CI. On the seven alias checks added to the core suite, php-ls passed
seven, the previous build passed one and Intelephense 1.18.5 passed zero in
this stdio configuration. The Intelephense run has no verified Premium license
state. These counts refer to the checked responses and source ranges.

The recovery and Composer runs also checked the full expected identifier
range. The sustained edit run checked exact
method declarations for edits and used the earlier line-based control
probe for unrelated framework class navigation.

| Workload | php-ls | Intelephense |
|---|---:|---:|
| Unfinished member or call | 28/28 | 12/28 |
| Recovery after an earlier syntax error | 64/64 | 28/64 |
| Composer autoload, cold | 24/24 | 24/24 |
| Composer autoload, cached restart | 24/24 | 24/24 |
| Edit phases converged within two seconds | 480/480 | 384/480 |
| Final edit verification | 300/300 | 300/300 |

The edit workload ran eight cycles per process, four times per server and
framework. php-ls returned no obsolete definitions during polling.
Intelephense timed out on all 96 attempts to restore the saved definition
immediately after closing an unsaved buffer. Both servers advertised
incremental document sync. The Composer fixture used the lockfile SHA-256
`9d7a36d1d849f2af9900026fd80fd5885cdca3c202fa55517969b727460f71cb`.

The next stage added method-body alias inference, callable signature
aliases, direct invocation and argument checks, and `value-of` projections.
After integrating upstream `af36aec2`, the release binary passed 147 core
checks and 84 editing checks. The same three framework checkouts hit
104/104 in each of the cold and cached-restart phases using four runs.

Resume in this order.

1. Broaden the same-machine comparison to additional repositories and
   longer edit sessions. Add performance regression thresholds on a fixed
   machine. Preserve the separate coverage and matched-probe latency
   metrics, the binary hashes and corpus revisions, and a verified license
   state for Premium features.
2. Extend callable compatibility checks to nested signatures and overlapping
   input and return types. Expand value projections to class constants built
   through spread, references to other constants and computed expressions.
   Verify exact targets and diagnostics after editing a provider, including
   closed buffers and cached restarts.
3. Extend completions, navigation and formatting across PHP holes in HTML,
   CSS and JavaScript. Start with a script and a style declaration containing
   PHP interpolation. Check cursor mapping on either side of the hole,
   incomplete input, selection containment and formatting idempotence.
4. Run the original capability checklist in VS Code and Neovim. Start with
   PSR-4 file moves with unsaved edits, then apply code actions and verify
   hierarchy, Code Lens, document links and Xdebug inline values. Record
   capabilities exercised in each client, and compare Premium features
   with the corresponding license state verified.

### Editing incomplete PHP

During analysis of an open buffer, php-ls can finish missing trailing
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
  Template, inheritance, and callable parameter tags with PHPStan and Psalm
  prefixes participate in the same mappings across multiple inheritance
  levels. PHPStan parameter types take precedence over Psalm and plain PHPDoc
  types when a parameter has multiple annotations.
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
  For a union receiver, php-ls combines the outputs of all documented branches.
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
  For example, `Collection::isNotEmpty()` refines Laravel's `first()` and
  `last()` to the collection's item type. A write to the receiver or a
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
  generic collection alternatives, including Laravel's `flatMap()`. Method
  arguments can also bind templates such as `class-string<T>`, so Laravel's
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
  can bind the same template to a union, as in Laravel's `when()` and
  `unless()`. A `$this` return branch preserves the receiver's type arguments.
  Conditional PHPDoc returns are evaluated at call sites, including nested
  branches and `@phpstan-return` or `@psalm-return`. Class-string tests can
  bind a class template. Boolean and integer literal tests select known
  branches, including through indexed literal class constants used as
  arguments or defaults. Unresolved conditions preserve the possible return
  types. Conditions inside generic arguments also use the call's argument
  types. Laravel's `groupBy()` uses the callback's return type for the outer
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
