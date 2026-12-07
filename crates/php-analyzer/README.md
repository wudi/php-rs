# php-analyzer

A PHP 8.5 language server built on the workspace's own lexer and parser
(`php-lexer`, `php-parser`). It speaks the Language Server Protocol over
stdin/stdout and has no runtime dependency on `php-engine` or on a `php`
binary.

## Build

```bash
git submodule update --init
cargo build --release --locked -p php-analyzer
```

Run these commands from the workspace root. The build generates builtin
functions, classes, constants and signatures from the pinned stubs submodule.
The resulting `target/release/php-analyzer` embeds the stubs for definition lookup.

## Features

See the [feature guide](../../docs/php-analyzer-features.md) for the complete
feature list, examples and limits.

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

Document and range formatting support PHP indentation and spacing.
Code Lens is available with a configured editor navigation command.

## Editor setup

### Lua LSP configuration

```lua
vim.lsp.start({
  name = 'php-analyzer',
  cmd = { '/path/to/rust-php/target/release/php-analyzer', '--stdio' },
  root_dir = vim.fs.root(0, { 'composer.json', '.git' }),
  init_options = {
    indexVendor = true,
    inlayHints = { parameterNames = true, returnTypes = false },
  },
})
```

`lspconfig` users can register it as a custom server:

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

### VSIX extension clients

The server is a plain stdio LSP server, so any generic LSP client can launch
it. With `vscode-languageclient`, use a server command of
`/path/to/rust-php/target/release/php-analyzer`, argument `--stdio`, and a document
selector for `php` files. The server advertises pull diagnostics, incremental
sync, and UTF-16 positions.

To enable Code Lens in an extension client, register a command adapter
and pass its ID as `initializationOptions.codeLensCommand`:

```typescript
context.subscriptions.push(vscode.commands.registerCommand(
  "phpAnalyzer.showLocations", (uri, position, locations) => {
    const point = (p) => new vscode.Position(p.line, p.character);
    return vscode.commands.executeCommand(
      "editor.action.showReferences",
      vscode.Uri.parse(uri),
      point(position),
      locations.map(({ uri, range }) => new vscode.Location(
        vscode.Uri.parse(uri),
        new vscode.Range(point(range.start), point(range.end)),
      )),
    );
  },
));
```

Use `phpAnalyzer.showLocations` as the configured command ID.

## Configuration

Settings arrive through `initializationOptions` or
`workspace/didChangeConfiguration`. See the
[configuration reference](../../docs/php-analyzer.md#configuration) for all settings
and defaults. Common settings include the following.

| Setting | Default | Meaning |
| --- | --- | --- |
| `indexVendor` | `true` | index `vendor/` as a declarations-only dependency root |
| `exclude` | `[".git", "node_modules"]` | directory names skipped while walking |
| `extensions` | `["php", "inc", "phtml", "module", "install", "profile", "theme", "engine"]` | indexed file extensions |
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

- Name resolution follows Zend's namespace and `use` rules using both the
  file's imports and the workspace index. Static Composer maps guide
  background scan order.
- Type inference is best effort. A variable's type at a use can depend on
  the nearest assignment written before it (literals, `new`, casts, `.`,
  operand-aware arithmetic, `??`, typed parameters, catch types, `static`
  initializers, return types of same-file and builtin functions and methods
  (including inherited methods and `self`/`static`), and declared property types
  (including inherited and promoted properties), `match` expressions and the
  declared return types of closures/arrow functions called through variables
  are tracked), so a later assignment never rescues an earlier use. Same-file
  docblock `@return`, `@param` on untyped parameters and a `/** @var T */`
  immediately before an assignment refine these types; `@return void`/`never`
  is not a value. Indexed functions provide cross-file return types. Generic
  receiver arguments and PHPDoc callable signatures can infer inline closure
  and arrow-function parameters. Explicit `@extends` maps class templates,
  and simple callback returns can instantiate generic method results.
  Generic arrays, lists and `T[]` propagate indexed element types.
  `diagnostics.typeErrors` checks function, constructor, method and static
  method arguments against declared scalar, class, union, intersection and
  nullable parameter types, resolving `self`/`static`/`parent` and
  `\Global`/`namespace\` names at the declaration site. It follows PHP's
  coercive scalar conversions by default (including numeric string literals)
  and the exact rules of a call site's `declare(strict_types=1)`, where only
  `int` widens to `float`. `mixed`, `object` and `callable` are accepted where
  they could match, and an unknown side always stays quiet.
- `diagnostics.undefinedVariable` skips the scope containing `include`/
  `require`, `eval`, a possible call to the built-in `extract()`, or a variable
  variable, because those can define locals the analysis cannot see. In a
  checked scope a read is reported only when no write precedes it in source order. Reads under
  `isset`/`empty`/`??`/`??=`/`@`/`unset`, superglobals, by-ref output
  parameters and captured variables are not reported. `global $x` and
  `use ($x)` define the name in their respective scopes. Array dimension
  assignments can initialize a local, and `use (&$x)` can initialize the
  outer binding. For a dynamic function call with a known set of names,
  the server recognizes an output parameter when every candidate takes
  that argument by reference. Compound assignments (`.=`, `++`) read the
  old value before writing.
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
