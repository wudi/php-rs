# Getting started with php-analyzer

php-analyzer adds PHP completion, navigation, diagnostics and refactoring to
editors that support the Language Server Protocol (LSP). It uses the PHP 8.5
parser from php-rs and analyzes source as you edit, without running the
application or needing a PHP executable.

[![asciicast](https://asciinema.org/a/1275980.svg)](https://asciinema.org/a/1275980)

## Editor setup

| Editor | How to get started |
| --- | --- |
| VS Code or Cursor | Install the [bundled VSIX](#vsix-editor-extension), then open a PHP project folder. |
| Neovim | [Build the server](#build-and-run) and add the [Lua configuration](#neovim). |
| Other LSP clients | [Build the server](#build-and-run) and launch it as a stdio language server for PHP files. Set the workspace root to your PHP project. |

### VSIX editor extension

1. Download the `.vsix` for your platform when available. Look for
   `php-analyzer-` or, in earlier releases, `php-rs-language-server-` packages for
   macOS arm64, Linux arm64 and Linux x64. [php-rs release assets](https://github.com/wudi/php-rs/releases)
2. In the editor, run **Extensions: Install from VSIX…** and select the file.
3. Open your project folder and a `.php` file. The extension starts the
   included server automatically.

To use a locally built binary with the extension, set
`phpAnalyzer.serverPath` to the absolute path of that executable in your
editor settings. The extension handles stdio. For local packaging, see
[Build a bundled VSIX](php-analyzer-reference.md#build-a-bundled-vsix).

### Build and run

With Rust and Cargo installed, run these commands from the root of your
php-rs checkout. The submodule supplies the PHP builtin declarations used
during the build.

```bash
git submodule update --init
cargo build --release --locked -p php-analyzer
```

Point your editor at the resulting `target/release/php-analyzer` executable.
The editor starts it and exchanges LSP messages over stdin and stdout. The
server accepts `--stdio` and writes logs to stderr.

### Neovim

In Neovim 0.11 or later, add this to `init.lua` and replace the executable path
with your own. [Neovim LSP documentation](https://neovim.io/doc/user/lsp/#lsp-new-config)

```lua
vim.lsp.config('php_analyzer', {
  cmd = { '/path/to/php-rs/target/release/php-analyzer', '--stdio' },
  filetypes = { 'php' },
  root_markers = { 'composer.json', '.git' },
})
vim.lsp.enable('php_analyzer')
```

Open a PHP file under a project with either root marker and run
`:checkhealth vim.lsp` to check that the client attached. For the older
`lspconfig` API, use the
[legacy configuration](php-analyzer-reference.md#legacy-neovim-configuration).

## Try it on two files

Use a scratch folder as your project. If you use the Neovim configuration
above, run `git init` in that folder so the client can find the root. Save
the following as `greet.php`.

```php
<?php
function greet(string $name): string
{
    return 'Hello, ' . $name;
}
```

Save this as `index.php` in the same folder and open it in your editor.

```php
<?php
require __DIR__ . '/greet.php';

echo greet('Ada');
```

| Try this in `index.php` | What to expect |
| --- | --- |
| Hover over `greet`. | The signature includes the `string` parameter and return type. |
| Run **Go to Definition** on `greet` after indexing. | The editor jumps to the function in `greet.php`. |
| Remove the final semicolon and leave the edit unsaved. | A syntax diagnostic appears in the open buffer. Restore the semicolon to clear it. |

In Neovim, place the cursor on `greet` and run `:lua vim.lsp.buf.hover()`
or `:lua vim.lsp.buf.definition()`.

## Features

| When you want to… | Use |
| --- | --- |
| Write a call or access an object member | [Completion, hover and signature help](php-analyzer-features.md#completion-hover-and-signatures) |
| Follow a symbol across files | [Definition, references and symbol search](php-analyzer-features.md#navigation-and-symbols) |
| Change a name or fix an import | [Rename](php-analyzer-features.md#rename-and-refactoring) and [quick fixes](php-analyzer-features.md#diagnostics-and-quick-fixes) |
| Format PHP or work with a template | [Formatting](php-analyzer-features.md#formatting) and [HTML, CSS and JavaScript support](php-analyzer-features.md#php-templates-html-css-and-javascript) |

## Architecture

```mermaid
flowchart TD
    editor["Editor with an open PHP file"] <-->|"LSP over stdio"| server["php-analyzer"]
    server -->|"Open buffers and edits"| analysis["PHP lexer, parser and analysis"]
    disk["Project and vendor files on disk"] -->|"Background scan"| analysis
    analysis -->|"Declarations and references"| index["Workspace index"]
    index -->|"Cross-file symbols"| server
    stubs["Bundled PHP builtin stubs"] --> server
```

### Workspace indexing

The server uses the current text of open files, including unsaved edits.
The background scan makes declarations in closed files available for
cross-file requests. Composer maps help prioritize files, and installed
`vendor/` dependencies contribute declarations by default. Cross-file
results fill in as indexing progresses. Wait for the scan to finish before
starting a workspace-wide rename.
[Workspace indexing reference](php-analyzer-reference.md#workspace-indexing)

## Configuration

Use `phpAnalyzer.*` in VS Code or Cursor settings. For Neovim, pass the server
options without that prefix in the `init_options` table. Other clients
can pass the same options through LSP `initializationOptions`.

| Server option | Default | When to change it |
| --- | --- | --- |
| `phpVersion` | `"8.5"` | Match your project's PHP release so syntax checks and builtin signatures use the right target. |
| `diagnostics.typeErrors` | `false` | Enable argument type and binding checks. Syntax diagnostics are already enabled. |
| `indexVendor` | `true` | Turn off dependency indexing if you only need project symbols. |
| `exclude` | `[".git", "node_modules"]` | Add generated or unrelated directories to skip during indexing. |
| `formattingLayout` | `false` | Allow formatting to move PHP statements and braces onto new lines. |

For example, add these entries to your VS Code or Cursor workspace settings
to target PHP 8.4 and enable argument checks.

```json
{
  "phpAnalyzer.phpVersion": "8.4",
  "phpAnalyzer.diagnostics.typeErrors": true
}
```

See [all settings and defaults](php-analyzer-reference.md#configuration) and
[diagnostics](php-analyzer-reference.md#diagnostics).

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| The editor cannot start the server. | Check that the executable exists and that the VSIX matches your platform. In VS Code or Cursor, run **php-analyzer: Show Server Output**. |
| The PHP file has no language features. | Check that the editor recognizes it as PHP and has opened the project folder. In Neovim, check the filetype and root marker. |
| Cross-file jumps are missing. | Wait for indexing and check the project root, exclusions and any index limit warning. For dependency symbols, check that the dependency exists on disk and `indexVendor` is enabled. |
| Diagnostics or suggestions use the wrong PHP release. | Set `phpVersion` to the project's release. Workspace settings in the VSIX use `phpAnalyzer.phpVersion`. |
| Results look stale after a restart. | In VS Code or Cursor, run **php-analyzer: Clear Index Cache**. |

For more examples, see the [feature guide](php-analyzer-features.md). For LSP
methods, implementation details and benchmark records, see the
[reference](php-analyzer-reference.md).
