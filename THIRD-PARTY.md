# Third-party notices

- **php-src and Zend Engine** provide the adapted PHP grammar, extension
  declarations and test fixtures, including the SWF, TIFF and ICO files from
  `ext/standard/tests/image/` at the pinned reference revision. This
  distribution uses the upstream
  [Modified BSD License](LICENSE-PHP-BSD) for code covered by the legacy
  PHP and Zend Engine licenses, under their later-version provisions.
  The pinned sources shipped with the [PHP License 3.01](LICENSE-PHP)
  and [Zend Engine License 2.00](LICENSE-ZEND).
  See [PHP's licensing notes](https://www.php.net/license/).
- **JetBrains/phpstorm-stubs** provides builtin declarations for php-analyzer under the
  [Apache License 2.0](https://github.com/JetBrains/phpstorm-stubs/blob/v2026.3/LICENSE).
  The pinned submodule includes the license.
- **timelib** is vendored from php-src's `ext/date/lib` and includes its
  [MIT license](crates/php-engine/third_party/timelib/LICENSE.rst).
- **libev 4.27** is vendored from PECL Ev 1.2.3 under the BSD license option.
  See its [license](crates/php-engine/third_party/libev/LICENSE) and
  [source provenance](crates/php-engine/third_party/libev/SOURCE).
- **Lexbor** includes its [license](crates/php-engine/third_party/lexbor/LICENSE)
  and [notice](crates/php-engine/third_party/lexbor/NOTICE).
- **file/libmagic** includes its
  [license](crates/php-engine/third_party/fileinfo/LICENSE).
- **Ferroni** provides the Rust multibyte regular expression engine.
  See its [license](crates/php-engine/third_party/ferroni/LICENSE) and
  [source provenance](crates/php-engine/third_party/ferroni/README.md).
- **rust-brotli** and **brotli-decompressor** provide Brotli compression
  and decompression. See the [MIT](crates/php-engine/third_party/brotli/LICENSE)
  and [BSD 3-Clause](crates/php-engine/third_party/brotli/LICENSE.BSD-3-Clause)
  licenses.
- **liblzf** is adapted from the copy bundled with PECL LZF 1.7.1 under the
  [BSD license](crates/php-engine/third_party/liblzf/LICENSE) option.
- **PECL Imagick** `shim_im6_to_im7.c` and `shim_im6_to_im7.h` are vendored
  from Imagick 3.8.1 under the
  [PHP License 3.01](crates/php-engine/third_party/imagick/LICENSE).
- **Composer** and the bundled SPDX library include their
  [Composer license](crates/php-cli/src/composer/runtime/LICENSE) and
  [SPDX library license](crates/php-cli/src/composer/runtime/spdx/LICENSE).
- **@bjorn3/browser_wasi_shim** provides the browser WASI host. The browser
  archive includes its MIT and Apache 2.0 licenses under `wasi-shim/`.
