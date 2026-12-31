# Run php-rs on WASI

The Wasmtime command and browser package contain the same WebAssembly module.
Use the [release archives](releases.md) to try either package.

## Run scripts in Wasmtime

Install [Wasmtime](https://docs.wasmtime.dev/cli-install.html) and unpack
`php-rs-wasm32-wasip1.tar.gz`. Use the path to the extracted
`php-rs-wasi.wasm` in the commands below.

```sh
wasmtime run php-rs-wasi.wasm -r 'echo 42, PHP_EOL;'
printf '%s\n' '<?php echo "from stdin", PHP_EOL;' | wasmtime run php-rs-wasi.wasm
```

The first command prints `42` and the second prints `from stdin`. Use `-r`
for code without PHP tags. To run a file, place the following in `main.php`.

```php
<?php
echo "Hello, ", $argv[1], PHP_EOL;
```

From that directory, grant the guest access to the current directory and run
the script with an argument.

```sh
wasmtime run --dir=. php-rs-wasi.wasm main.php WASI
```

The script prints `Hello, WASI`. Standard input, output, and error use the
host's standard streams. When you omit the script and `-r`, the command reads
PHP source from standard input. PHP can read and write files inside the
directories the host grants.

## Run PHP in a browser

Unpack `php-rs-wasm32-wasip1-browser.tar.gz` into a directory and serve it over
HTTP(S). Keep `php-rs.mjs`, `worker.mjs`, `php-rs-wasi.wasm` and `wasi-shim/`
together on the same origin as the importing page. To try the bundled
`index.html` locally, start a server in the extracted directory.

```sh
python3 -m http.server --bind 127.0.0.1 8000
```

Open `http://127.0.0.1:8000/`. To integrate the API into your own page, save
this example as `demo.html` alongside `php-rs.mjs` and visit
`http://127.0.0.1:8000/demo.html`.

```html
<pre id="output"></pre>
<script type="module">
  import { runPhp } from "./php-rs.mjs";

  const output = document.querySelector("#output");
  const decoder = new TextDecoder();

  try {
    const { exitCode, stdout, stderr } = await runPhp({
      args: ["app/main.php", "hello"],
      files: {
        "app/main.php": "<?php require __DIR__ . '/lib.php'; echo greet($argv[1]);",
        "app/lib.php": "<?php function greet($name) { return strtoupper($name); }",
      },
    });
    output.textContent = ["Exit code " + exitCode, decoder.decode(stdout), decoder.decode(stderr)]
      .join("\n");
  } catch (error) {
    output.textContent = error.message;
  }
</script>
```

The example shows exit code `0` and output `HELLO`.

| Option | Behavior |
| --- | --- |
| `args` | Pass a script path and any script arguments, or `["-r", code]` for inline code without PHP tags. Omit `args` to run PHP source from `stdin`. |
| `stdin` | Supply a UTF-8 string or `Uint8Array`. With a script path or `-r`, PHP code can read these bytes from `STDIN`. |
| `files` | Maps slash-separated relative paths to UTF-8 strings or `Uint8Array` values. Each call has its own writable in-memory filesystem, and writes are discarded at the end of the call. |
| `timeoutMs` | Sets the Worker timeout in milliseconds. The default is 15,000. |

`stdout` and `stderr` are separate `Uint8Array` results. A PHP error can resolve
with a nonzero `exitCode`. The Promise rejects on invalid options, initialization
failure, a WebAssembly trap, or a Worker timeout.

## Runtime limits

WASI builds use a reduced set of extensions. Networking, process creation,
advisory file locking, FFI, and stackful fibers are
unavailable. Exit codes 0 through 125 pass through. Higher PHP exit codes,
including fatal error code 255, map to 1 for WASI Preview 1 hosts.

PHP execution time limits use a monotonic deadline checked by the VM and
sleeping builtins. Blocked host calls can delay timeout reporting until the VM
resumes. The `hard_timeout` setting requires the native timer thread. The
browser's `timeoutMs` also bounds the Worker lifetime from the JavaScript side.

## Build and verify the packages

Install the Rust WASI target and extract the [WASI SDK](https://github.com/WebAssembly/wasi-sdk/releases).
CI uses WASI SDK 27, Wasmtime 39.0.1, and Node.js 24.

```sh
rustup target add wasm32-wasip1
WASI_SDK_PATH=/path/to/wasi-sdk scripts/build_wasi.sh
module=target/wasm32-wasip1/release/php-rs-wasi.wasm
python3 tests/wasi/smoke.py "$module"
```

Both scripts use `rustc` to export the same in-memory inputs as the native
Rust tests into temporary directories. The smoke test runs without PHP.
Pass `--reference /path/to/php` to the smoke test to compare CLI behavior with
the [pinned reference PHP](php-8.5.14-upgrade.md). For the differential cases,
run `python3 tests/wasi/compat.py "$module" --reference /path/to/php`.

To assemble both release archives from that module, run these commands from
the repository root.

```sh
npm ci --prefix tests/wasi --ignore-scripts
bash .github/scripts/package-wasi.sh "$module"
```

The archives and checksums appear in `dist/`. The release workflow verifies
that both archives contain identical WASM bytes, tests the extracted browser
package in Chromium, Firefox, and WebKit, and records the browser versions in
`wasi-test-results.txt` in the WASI Actions artifact.
