# Use a php-rs release

Choose an archive for your platform from the [release assets](https://github.com/wudi/php-rs/releases).
Each archive includes license notices and has a matching `.sha256` file.

| Platform | Archive |
| --- | --- |
| macOS arm64 | `php-rs-aarch64-apple-darwin.tar.gz` |
| Linux arm64 | `php-rs-aarch64-unknown-linux-gnu.tar.gz` |
| Linux amd64 | `php-rs-x86_64-unknown-linux-gnu.tar.gz` |
| Wasmtime | `php-rs-wasm32-wasip1.tar.gz` |
| Web browser | `php-rs-wasm32-wasip1-browser.tar.gz` |

For the WASI archives, follow the [Wasmtime and browser guide](wasi.md).

For editors that support VSIX packages, choose the matching `php-analyzer-darwin-arm64.vsix`,
`php-analyzer-linux-arm64.vsix`, or `php-analyzer-linux-x64.vsix`
from releases that include editor packages. Each VSIX includes a native
`php-analyzer` executable and has a matching `.sha256` file. See the
[editor installation guide](php-analyzer.md#vsix-editor-extension).

## Verify and unpack a native archive

Download the archive and its checksum into the same directory. Set `archive`
to the filename you downloaded.

```sh
archive=php-rs-aarch64-apple-darwin.tar.gz
shasum -a 256 -c "$archive.sha256"
mkdir -p php-rs-release
tar -xzf "$archive" -C php-rs-release
```

The native archives contain `php-rs` and `php-fpm` with all php-cli Cargo
features enabled. macOS binaries link against the
[Homebrew dependencies](build.md#macos-on-apple-silicon). Linux binaries target
Ubuntu 26.04 and need the [runtime packages](../docker/linux-release/runtime-packages.txt).
On Ubuntu 26.04, install them from a repository checkout with
`sudo apt-get update` followed by
`xargs sudo apt-get install -y --no-install-recommends < docker/linux-release/runtime-packages.txt`.

From the directory where you unpacked the archive, check both binaries.

```sh
./php-rs-release/php-rs -v
./php-rs-release/php-rs -r 'echo "hello", PHP_EOL;'
./php-rs-release/php-fpm -v
```

## Run the Linux container

Release tags also publish a GitHub Container Registry image for Linux amd64 and
arm64. It includes the full Linux release binaries and their runtime libraries.
Set `IMAGE` to the image with your chosen release tag. The default entry point
is `php-rs`, with `/app` as its working directory.

```sh
IMAGE=ghcr.io/wudi/php-rs:v0.1.0-exp.4
docker run --rm "$IMAGE" -r 'echo "hello", PHP_EOL;'
docker run --rm -v "$PWD:/app" "$IMAGE" script.php
docker run --rm --entrypoint php-fpm "$IMAGE" -v
```

Mount your application at `/app` and pass script paths relative to it.
Provide the application's configuration and database as required.

## Build release artifacts in CI

In the repository's Actions tab, open **Interpreter CI and release** and choose
**Run workflow**. Select the branch or tag to build. The default run uploads
the native, WASI and editor packages as Actions artifacts. Enable `wasi_only`
for the two WASI archives and their test results.

The [release workflow](../.github/workflows/ci.yml) publishes the archives and
checksums to GitHub Releases and the container to GHCR on version tag pushes.
Tags with a prerelease suffix, such as `v0.1.0-exp.4`, publish as prereleases.
CI checks archive checksums, compares the extracted WASI packages, and tests the
extracted Wasmtime command and browser API before publishing.

For pushes and pull requests limited to `docs/`, the workflow checks the changed
paths and skips builds and tests. GitHub records a skipped WASI job to satisfy
the required check on `master`. Topic branch pushes compare against the merge
base with `master` so pending source changes still trigger CI.

For other changes, the workflow checks formatting and runs the WASI package tests.
The language server job verifies the VSIX on each target platform and uploads
it on version tag pushes and manual runs with native packages enabled. Pull requests,
pushes to `master`, version tag pushes, and manual runs with the native
packages enabled also run the three Clippy configurations, build the native
release with warnings denied, and run the lexer, parser, and CLI HTTP server
tests. Linux Clippy uses the
[Linux test container](linux-testing.md). Linux release builds use the
[Ubuntu release toolchain](build.md#linux-release-build). Jobs share the locked
Cargo dependency archives and registry metadata, with compiled outputs cached
by target and toolchain. Native cache keys include native build dependencies.

On both Linux architectures, the workflow smoke-tests the packaged runtime
against CMS and framework applications. It checks HTTP responses, database
connections and installations done through [the built-in package manager](composer.md).
The [framework smoke test](../.github/scripts/release-framework-smoke.sh)
records the exact packages and commands.
