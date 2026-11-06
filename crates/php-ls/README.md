# php-ls

A PHP 8.5 language server built on the workspace's own lexer and parser
(`php-lexer`, `php-parser`). It speaks the Language Server Protocol over
stdin/stdout and has no runtime dependency on `php-engine` or on a `php`
binary.

## Build

```bash
cargo build --release        # target/release/php-ls
```

The build reads `../php-engine/stubs/*.stub.php` at compile time to generate
the builtin symbol table (functions, classes, constants and their signatures).
Building the crate outside this workspace therefore requires those stubs; the
generated table is cached and regenerated only when the stubs or the parser
change.

## Features

- Lifecycle, incremental `didOpen`/`didChange`/`didClose`/`didSave`, including
  `untitled:` buffers.
- Diagnostics: parser errors, plus optional undefined-class,
  undefined-function, undefined-member, undefined-variable,
  undefined-property, undefined-constant, undefined-class-constant and
  argument-type warnings, pushed
  (`textDocument/publishDiagnostics`) or pulled (`textDocument/diagnostic`).
- Symbols: `textDocument/documentSymbol`, `workspace/symbol`.
- Navigation: definition, declaration, type definition, implementation,
  references, document highlight.
- Rename (variables, functions, constants, classes, members) with
  `prepareRename`.
- Hover, completion (locals, globals, functions, classes, members, namespaces;
  camel/underscore matching; a class picked from another namespace carries the
  `use` statement as an additional edit), signature help (including active
  argument and named arguments).
- Folding ranges, selection ranges, semantic tokens (full and range).
- Inlay hints (parameter names on by default, return types opt-in).
- Document links for `include`/`require` with literal paths.
- Code actions: import an unresolved class, organize imports.
- Call hierarchy and type hierarchy.
- Workspace: multiple roots (added/removed folders are indexed incrementally),
  watched-file registration with a periodic re-stat fallback, bounded batched
  indexing reported through `$/progress` (or `window/logMessage`), and a
  warning when `maxIndexFiles` truncates the walk. Long scans honour
  `$/cancelRequest`.

Formatting is intentionally not implemented; use an external PHP formatter.
Code lens is intentionally not implemented: every useful lens needs a
client-side command, and a lens that cannot navigate is worse than no lens.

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

`lspconfig` users can register it as a custom server:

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

The server is a plain stdio LSP server, so any generic LSP client can launch
it. With `vscode-languageclient`, use a server command of
`/path/to/rust-php/target/release/php-ls`, argument `--stdio`, and a document
selector for `php` files. The server advertises pull diagnostics, incremental
sync, and UTF-16 positions.

## Configuration

Settings arrive through `initializationOptions` or
`workspace/didChangeConfiguration` under the same names:

| Setting | Default | Meaning |
| --- | --- | --- |
| `indexVendor` | `true` | index `vendor/` as a declarations-only dependency root |
| `exclude` | `[".git", "node_modules"]` | directory names skipped while walking |
| `extensions` | `["php", "inc", "phtml"]` | indexed file extensions |
| `maxIndexFiles` | `20000` | cap on indexed files |
| `maxFileSize` | `2097152` | larger files are open-document only |
| `shortOpenTag` | `true` | treat `<?` as an open tag |
| `diagnostics.undefinedClass` | `false` | report unresolved class references |
| `diagnostics.undefinedFunction` | `false` | report calls to unresolved functions |
| `diagnostics.undefinedMember` | `false` | report method calls missing from a known receiver |
| `diagnostics.undefinedVariable` | `false` | report reads no binding declares |
| `diagnostics.undefinedProperty` | `false` | report property reads missing from a known class |
| `diagnostics.undefinedConstant` | `false` | report constant fetches missing from project and builtins |
| `diagnostics.undefinedClassConstant` | `false` | report `Class::CONST` fetches missing from a known class |
| `diagnostics.typeErrors` | `false` | report argument types that cannot match the declared parameter type |
| `inlayHints.parameterNames` | `true` | parameter-name hints at call sites |
| `inlayHints.returnTypes` | `false` | return-type hints on declarations |
| `builtins` | `true` | offer builtin functions, classes and constants |

## Limits

- Name resolution follows Zend's namespace and `use` rules, but resolution is
  per file and query time; Composer's autoloader is not consulted.
- Type inference is best effort and per file. A variable's type at a use is
  the nearest assignment written before it (literals, `new`, casts, `.`,
  operand-aware arithmetic, `??`, typed parameters, catch types, `static`
  initializers, return types of same-file and builtin functions and methods
  (including inherited methods and `self`/`static`), and declared property types
  (including inherited and promoted properties), `match` expressions and the
  declared return types of closures/arrow functions called through variables
  are tracked), so a later assignment never rescues an earlier use. Same-file
  docblock `@return`, `@param` on untyped parameters and a `/** @var T */`
  immediately before an assignment refine these types; `@return void`/`never`
  is not a value. Cross-file return types, generics and array element types
  are not inferred; unknown types simply produce no completion or navigation.
  `diagnostics.typeErrors` checks function, constructor, method and static
  method arguments against declared scalar, class, union, intersection and
  nullable parameter types, resolving `self`/`static`/`parent` and
  `\Global`/`namespace\` names at the declaration site. It follows PHP's
  coercive scalar conversions by default (including numeric string literals)
  and the exact rules of a call site's `declare(strict_types=1)`, where only
  `int` widens to `float`. `mixed`, `object` and `callable` are accepted where
  they could match, and an unknown side always stays quiet.
- `diagnostics.undefinedVariable` skips a whole file that uses `include`/
  `require`, `eval`, `extract()` or variable variables, because those can
  define locals the analysis cannot see. Within a checked file a read is
  reported only when no write precedes it in source order; reads under
  `isset`/`empty`/`??`/`??=`/`@`/`unset`, superglobals, by-ref output
  parameters and captured variables are not reported. `global $x` and
  `use ($x)` define the name from their statement onward; compound
  assignments (`.=`, `++`) read the old value before writing.
- `diagnostics.undefinedProperty` is skipped for `stdClass` and its
  subclasses, for classes marked `#[AllowDynamicProperties]`, and for classes
  with `__get` or `__set`. Reads through a variable whose class cannot be
  inferred are never reported.
- `diagnostics.undefinedConstant` is skipped for a file that calls `define()`,
  since the call can create any constant at runtime. Constants defined in
  another file through `define()` are not visible to the index.
- `diagnostics.undefinedClassConstant` resolves inherited constants and enum
  cases, and skips enum `cases()`; unknown classes are never reported.
- Uses inside `vendor/` are never reported by find-references or rename;
  declarations there are still available for definition, hover and completion.
- The first query after startup may see a partially built index; the indexer
  advances in bounded batches between messages.
- Files that are not valid UTF-8 are not indexed: LSP positions are UTF-16 in
  a UTF-8 document, so their ranges cannot be served accurately.
