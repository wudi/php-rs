# Native libraries in php-rs

A Rust replacement must cover the PHP API and its other callers. Changing a
linker flag, bundling a C implementation or turning off an extension does not
meet this goal. Check both the executable's direct links and the libraries
loaded through its dependencies. The latter vary by operating system and by
how the distribution built each package.

## Replacements

| Former dependency | Rust implementation | Checks to keep |
| --- | --- | --- |
| libargon2 | RustCrypto Argon2 | Verify existing PHP password hashes, including legacy encodings, and cross-verify newly generated hashes. |
| libedit, GNU Readline and History | [Request-local Rust editor](../crates/php-engine/src/builtins/readline.rs) with platform-specific history formats | Exercise terminal editing, pipe input, history files, completion callbacks and the interactive shell. |
| libbz2 | libbz2-rs-sys shared by the engine and Composer's bzip2 crate | Cross-decode streams, filters, concatenated members and Phar archives. Test Composer with no bzip2 executable on PATH. |
| Bundled Brotli C encoder and decoder | [Rust Brotli codec](../crates/php-engine/src/builtins/compression/brotli_codec.rs) shared by functions, stream wrappers, output handlers and APCu | Cross-decode with PECL brotli 0.21.1. Check prefix dictionaries beyond the 4 MiB window, partial writes, flush boundaries, trailing bytes and large-window streams. |
| libintl | Rust GNU MO reader, plural evaluator and the engine's character codecs | Compare category and language selection, domain rebinding, byte strings, plural evaluation and output codesets with PHP. |
| libonig, onig_sys | [Ferroni with Rust encoding adapters](../crates/php-engine/src/builtins/mbregex.rs) | Check byte offsets, character classes, case folding, named captures, replacements, retry and stack limits. |
| libzip | [Rust ZIP extension](../crates/php-engine/src/builtins/zip.rs), zip-rs and Rust codecs | Cross-read stored, deflate, bzip2, LZMA, Zstandard and XZ entries with PHP. Cover encryption, undo, deferred sources, progress, cancellation and stream lifetime. |
| libz | [Adapted zlib-historic encoder](../crates/php-engine/third_party/zlib-historic/README.md) and zlib-rs decoder | Compare compressed bytes, flush and reset boundaries, dictionary consumption, gzip file positions, filter errors and Composer archives. |
| libresolv | Rust DNS wire codec and search logic, using UDP and TCP on Linux and the system DNS service on macOS | Check compressed names, raw RDATA, search domains, response codes, TCP fallback and the order of answer, authority and additional records. |
| liblber | Rust BER reader and writer for LDAP pre/post-read controls, matched values filters and virtual list views | Compare binary values, wildcard and escape handling, malformed input, LDAP result codes and reuse of a server's VLV context. |
| libffi (64-bit little-endian arm64 and x86-64 on macOS and Linux) | [Rust C calling conventions](../crates/php-engine/src/builtins/ffi_bridge/mod.rs) and small register transfer routines in Rust inline assembly | Test scalar and aggregate values, variadics, overflow arguments on the stack, function pointers and reentrant callbacks against a host C compiler. |
| libiconv (macOS), iconv entry points in glibc | Rust character codecs, generated code page tables and [locale-sensitive transliteration](../crates/php-engine/src/builtins/iconv/transliteration_gnu.rs) | Compare direct mappings, alternate replacements, unmappable characters, embedded NULs and locale changes between stream writes. |

The Linux CLI follows GNU Readline 8.2 from the Debian PHP reference. It
exposes `readline_list_history()`, reports GNU-specific fields in
`readline_info()`, and echoes prompts and input on pipes. History files
contain plain lines. The macOS CLI keeps the EditLine V2 header and escaped
records. Compare each platform with a matching PHP build. Run
`cargo test --release --locked -p php-cli --test compat -- readline::`
and the upstream `ext/readline/tests` suite.

On GNU/Linux the ASCII, Latin-1 and Windows-1258 encoders read the active locale's
[LC_CTYPE data](https://codebrowser.dev/glibc/glibc/locale/langinfo.h.html)
through `nl_langinfo`. They match the [transliteration rules](https://codebrowser.dev/glibc/glibc/iconv/gconv_trans.c.html)
and encode each replacement in Rust. `ICONV_VERSION` follows the running
glibc, as it does in PHP. Run the native regressions with
`cargo test --release --locked -p php-engine --lib -- compat::iconv:: compat::strings::`.
For additional locale checks, exercise language-specific rules
with those locales installed. Run both interpreters with the same glibc and
locale data. For example, in `C.UTF-8` the Windows-1258 transliteration
of U+1F642 is `?` on glibc 2.36 and `:-)` on glibc 2.43. The reference PHP
installation still needs its own converter to generate the mapping tables.

On GNU/Linux, gettext uses the live locale for each category. Starting with
[glibc 2.39](https://sourceware.org/pipermail/glibc-cvs/2023q3/082995.html),
`C.UTF-8` and other `C.<encoding>` locales ignore the `LANGUAGE` override.
The CLI tests exercise this fallback on minimal Linux images. Install the
regional locales to also exercise translated catalogs on newer glibc releases.

On macOS the locked libc crate requests libiconv even when only a constant
such as `libc::EXIT_SUCCESS` is used. The macOS binaries omit unused dynamic
libraries at link time. Check the import table as well as the load commands
to distinguish that cleanup from changes to the conversion code.
The tested Homebrew builds of libcurl, FreeTDS, GD and unixODBC still
load libiconv into the full CLI and FPM processes. On the same machine
the minimal runtime links only PCRE2 and libSystem, though dyld also
lists libiconv among the system's delayed loads.

For ISO-2022-JP, PHP measures length in pairs of UCS-4 characters and
reads one character at a time for searches and substrings. On macOS the
[converter](https://github.com/apple-oss-distributions/libiconv/blob/f96c1fcdbb308374e39290676b5fea40a3859d17/libiconv_modules/iconv_std/citrus_iconv_std.c)
can resume in a different shift state after a short write. The
[Rust reader](../crates/php-engine/src/builtins/iconv/iso2022jp_macos.rs)
models these boundaries for ASCII and JIS X 0208 runs. Whole-string
conversion and mbstring use their usual decoders. Compare the upstream
`iconv_strpos.phpt`, `iconv_strrpos.phpt` and `iconv_substr.phpt` with a
reference PHP built on the same platform.

The macOS reference can produce different ASCII transliterations for the
same text depending on previous conversions. For example, after converting
four copies of `ñ`, `éöß` can end in `~n` instead of `?`. The Rust table
uses the reproducible single-character mapping of `ß` to `ss`.

The FFI extension uses [AAPCS64](https://github.com/ARM-software/abi-aa/blob/main/aapcs64/aapcs64.rst)
with [Apple's platform rules](https://developer.apple.com/documentation/xcode/writing-arm64-code-for-apple-platforms)
on Darwin arm64, and the [System V AMD64 ABI](https://gitlab.com/x86-psABIs/x86-64-ABI)
on x86-64. Run `cargo test --release --locked -p php-cli --test compat -- ffi::` with `cc` available for the
native fixture. Compare each platform with its own PHP build, including
the ABI number and the caller's copy of large structure arguments.
Other native targets still use the system libffi backend. The reference
PHP build needs libffi headers as well. User libraries opened by
`FFI::cdef()` and `FFI::load()` depend on the script being run.
On the tested Apple Silicon installation, neither CLI nor FPM loads libffi
at startup. On Ubuntu arm64 the full build still loads it through libp11-kit.

The [LDAP control codecs](../crates/php-engine/src/builtins/ldap/ber.rs)
operate on byte slices. Test them without a server using
`cargo test --release --locked -p php-engine --lib compat::ldap::control_ber`. For the server tests, run
the upstream LDAP suite serially against a disposable directory. Compare the
entries and result codes when reusing a virtual list view context. Each
session can receive a different opaque identifier.

The LDAP extension links libldap. It uses OpenLDAP's default client allocator
for the shallow [attribute cursor](https://github.com/openldap/openldap/blob/master/libraries/libldap/getattr.c),
which borrows the result buffer. Recheck the [cursor cleanup](https://github.com/openldap/openldap/blob/master/libraries/liblber/io.c)
when changing client libraries. SASL authentication still goes through
OpenLDAP. The executable no longer requests a separate libsasl2 link.
Both tested libldap builds load liblber and libsasl2 themselves, and Ubuntu's
libmongoc-dev also pulls in libsasl2-dev.

The record APIs share a [Rust DNS implementation](../crates/php-engine/src/builtins/netfuncs/dns.rs).
On macOS it reads the primary resolver's search list and submits individual
questions to mDNSResponder through libSystem, retaining per-domain routing.
The compatibility references are Apple's [search logic](https://github.com/apple-oss-distributions/libresolv/blob/main/dns.c)
and [record handling](https://github.com/apple-oss-distributions/libresolv/blob/main/res_query.c).
On Linux it reads the nameservers and search options from
[`resolv.conf`](https://man7.org/linux/man-pages/man5/resolv.conf.5.html).
Ordinary host lookups such as `gethostbyname()` still use the system host
database. The tested MySQL client loads libresolv on both platforms, and
the tested Homebrew builds of OpenLDAP and libcurl also load it.

The zlib extension can be built without native zlib. The complete CLI still
uses libcurl for Composer, and `curl-sys` depends on `libz-sys`. Keep the
development headers for that build. The curl library can also load libz
at runtime. Check both paths separately with
`cargo tree -p php-engine --no-default-features --features ext-zlib` and
`cargo tree -p php-cli -i libz-sys`.

On the tested Homebrew installation, GD loads Fontconfig, which loads
libintl. GD also loads FreeType. FreeType loads libbz2 on the
tested macOS and Ubuntu installations. System frameworks can introduce more
dependencies. Removing a direct link does not make those packages safe to
uninstall. On glibc systems the original gettext functions came from libc,
so check imported symbols as well as library counts.

Composer also reads XZ-compressed TAR archives with `lzma-rust2` and
`tar`. The old extraction subprocess used the system tar reader, which
links libarchive on macOS. This change removes that subprocess from package
installation. The CLI and FPM direct library counts stay the same.
Compare the non-ZIP installation fixtures in
[`composer_full_parity.py`](../tests/bench/composer_full_parity.py) with
Composer 2.11.2. Check concatenation and truncated trailers with
`cargo test --locked -p php-cli --no-default-features --test composer_xz`.

## ZIP compatibility

The [ZIP extension](../crates/php-engine/src/builtins/zip/) uses zip-rs for
directory parsing, ZipCrypto and AES. Rust codecs handle all payloads, including
Zstandard via the Rust backend of `zstd` and LZMA and XZ via `lzma-rust2`.
ZIP method 93 streams at levels 1 through 22. Other values select the default
level of 3. The decoder limits the window to 128 MiB. An AES read verifies
the authentication tag before returning data. Encrypted reads stage the
decrypted compressed stream in an anonymous temporary file. Other entries
remain in the source archive until read or copied.
Changes are staged beside the archive and published on successful close.
Restoring the original name, comment and external attributes cancels those
changes. An unmodified archive is left intact. Undoing a new entry leaves its
index allocated. If a later change requires writing that slot, close reports
`ER_INTERNAL` and leaves the original file intact. See the
[undo regression case](../crates/php-cli/tests/compat/zip.rs).

Before close, reads of a pending string use the compression method shown by
the directory entry. The default read length is the size of the input string.
A stream or an explicit length can return more decoded bytes. Close sends the
original input to the encoder. Replacing an encrypted member with a string or
file requires an explicit `setEncryptionName()` or `setEncryptionIndex()` in
that transaction to encrypt the replacement. Calling `setPassword()` alone
leaves the new data unencrypted. Unchanged members retain their encryption.

`ZipArchive::LIBZIP_VERSION` and
Composer's `lib-zip-libzip` describe the PHP compatibility target.
`phpinfo()` reports the Rust implementation.

For differential tests of pending reads, metadata rollback and replacement
encryption, use the pinned PHP CLI built with libzip 1.12.1. The Debian
reference image with libzip 1.7.3 rejects reads of pending strings, handles
deleted entries differently and can retain encryption on replacement. It also
lacks LZMA, Zstandard and XZ support. php-rs uses the same Rust ZIP behavior on
both platforms. The generated constants still reflect platform headers.

Run `cargo test --release --locked -p php-cli --test compat -- zip::` and the reference `ext/zip/tests` PHPTs.
Test cross-reading with the reference CLI as well as round trips. Check
password errors, CRC failures, file comments, attributes, duplicate names,
unchanged entries, and callbacks that access the archive during close.
Compressed sizes and encoded bytes can differ between codecs. Inspect the
isolated feature graph with
`cargo tree --locked -p php-engine --no-default-features --features ext-zip`.

Composer's [ZIP writer](../crates/php-engine/src/zip_writer.rs) and
[installer](../crates/php-cli/src/composer/install/zip_extract.rs) operate
independently of the PHP extension. Check the archive bytes, including ZIP64
records, and installation metadata using
`cargo test --locked -p php-cli --no-default-features --test composer_zip`.
Phar keeps its separate [signature layout](../crates/php-engine/src/builtins/phar/zipfmt.rs).

## Redis compression and shared codecs

The optional Brotli extension previously compiled a bundled C archive.
Switching to [rust-brotli](https://github.com/dropbox/rust-brotli) removes
that archive and its FFI layer. The number of direct libraries stays the
same. On the tested Homebrew arm64 and Ubuntu 26.04 x86-64 installations,
libcurl itself links libbrotlidec, which loads libbrotlicommon.
On that Ubuntu installation, FreeType also links libbrotlidec and libheif
links both libbrotlidec and libbrotlienc. Removing these packages would
break other clients even when the Brotli extension is disabled.

Run `cargo test --locked -p php-cli --features ext-brotli --test compat -- brotli::`
and `cargo test --locked -p php-engine --features ext-brotli,ext-apcu --test ext_compression`.
The [CLI tests](../crates/php-cli/tests/compat/brotli.rs) include streams
encoded by the reference library. For encoder changes, also decode php-rs
output with PECL using the same raw dictionary. Encoded bytes and lengths
can differ. Compare the recovered data and errors for incomplete input.

The optional [Redis codecs](../crates/php-engine/src/builtins/redis/compression.rs)
previously compiled C implementations of LZ4 and Zstandard into the binary.
Replacing them leaves the direct library count unchanged. `rs-lz4` implements
raw and high-compression blocks. The extension adds the phpredis native-endian
length and CRC-8 prefix. Encoders from different LZ4 versions can produce
different blocks. Check [interoperability](../tests/README.md#redis-scenarios)
in both directions, including values larger than 64 KiB.

Redis and ZIP share `zstd` with the `rust-backend` feature. Redis needs a
frame with a declared content size. ZIP streams can omit it. The Cargo graph
still includes `zstd-sys` for API bindings. Its Rust backend selects
`libzstd-rs-sys`, which includes a Huffman assembly optimization on x86-64
Unix. The locked backend is a prerelease. Retest the frame fixtures and ZIP
levels when upgrading. Inspect the selected features with
`cargo tree --locked -p php-engine --all-features -e features -i zstd-sys`.

Other clients can still load the system libzstd. In the audited all-features
builds on macOS and Ubuntu arm64, libmysqlclient, libmongoc2, libcurl and
libtiff each link to it. Ubuntu's libcrypto also links to it. Check those
packages separately before removing libzstd from a runtime image.

## Multibyte regular expressions

`ext-mbstring` uses the [Rust compiler and matcher from Ferroni](../crates/php-engine/third_party/ferroni/README.md).
The import excludes the C comparison bindings and build script. The previous
`onig_sys` build could compile C even when no shared library appeared in
the binary. CI checks the Cargo feature graph as well as the
native symbols in the CLI and FPM binaries. Run the audit before stripping
to expose bundled Oniguruma and libzip definitions. The PHP constant
`MB_ONIGURUMA_VERSION` reports the compatibility version.

The matcher works with the original bytes for UTF-8, ASCII, single-byte
code pages and East Asian encodings. UTF-16 and UTF-32 use a UTF-8 view
with a character boundary map to translate capture positions back to
the original string. The single-byte tables record character classes and
case equivalences observed in the pinned reference. Regenerate them with
the reference PHP built with Oniguruma 6.9.10.

```sh
tables=crates/php-engine/src/builtins/mbregex/tables.rs
target/php-reference-8.5.14-dev/sapi/cli/php -n scripts/gen_mbregex_tables.php > "$tables"
rustfmt --edition 2024 "$tables"
```

PHP exposes the peak number of backtrack records through
`mbstring.regex_stack_limit`. The compiler emits individual choices for
greedy repetitions and the usual mark for a lookbehind. The matcher tracks
the initial stack allowance across candidate positions within a search.
The PHP adapter passes the original pattern and reads the limits on each
call, including searches that reuse a compiled pattern.

Run `cargo test --locked -p ferroni`, `cargo test --release --locked -p php-engine --lib compat::mbstring::`
and the upstream `ext/mbstring` PHPT suite. Include `mbregex_stack_limit.phpt`,
`mbregex_stack_limit2.phpt` and `retry_limit.phpt` when updating the matcher.
The [sequence tests](../crates/php-engine/src/compat/mbstring.rs)
cover adjacent repetitions, captures, multibyte subjects and failed
candidates. For 500 copies of `x`, the minimum successful limits for
`x+x` and `(x)+(x)+` are 500 and 1001 respectively.

## Remaining direct links

This inventory groups the tested macOS and Linux builds by consumer.
It omits version suffixes. See the
[extension feature table](extension-architecture.md#optional-builds-and-provider-selection)
for the feature switches.

| Audited binary | Direct libraries | Notes |
| --- | ---: | --- |
| macOS arm64 default CLI and FPM | 21 each | Both use Homebrew PCRE2. Other native clients still load libiconv. |
| macOS arm64 all-features CLI and FPM | 28 each | Adds libmongoc2, libbson2, Security, CoreFoundation, MagickCore, MagickWand and libenchant-2. |
| macOS arm64 release runtime | 2 | Only libSystem and PCRE2 are direct links. |
| Ubuntu 26.04 arm64 default CLI and FPM | 23 each | Includes the ELF loader. The [release image](../docker/linux-release/Dockerfile) embeds native libsodium. It still needs a Rust replacement. |
| Ubuntu 26.04 arm64 all-features CLI and FPM | 28 each | Adds libmongoc2, libbson2, MagickCore, MagickWand and libenchant-2. |
| Debian 13 amd64 CLI without default features | 6 | Composer still uses libcurl. The five other entries are PCRE2, libc, libm, libgcc_s and the ELF loader. |

Counts depend on the target and enabled features. A different count alone
does not establish that a dependency was replaced. In particular, a library
can supply more than one API or be pulled in by a second native client.

| Libraries | What a replacement must preserve |
| --- | --- |
| libgd | Pixel blending, palette and alpha rules, image formats, font rendering and warnings. This path also brings in compression and font libraries. |
| libMagickCore, libMagickWand (all features) | Imagick image sequences, color spaces, metadata, format delegates, drawing and resource limits. |
| libenchant-2 (all features) | Provider discovery and ordering, language tags, suggestions, session dictionaries and persistent additions. |
| libxml2, libxslt, libexslt, libtidy | Document ownership, encoding, recovery, namespaces, XPath, transformations and parser diagnostics across the XML and HTML APIs. |
| libicui18n, libicuuc | Locale data versions, formatting, collation, segmentation, normalization and error reporting. |
| libpcre2-8 | Pattern syntax, capture offsets, backtracking controls, error codes and the behavior of preg functions used internally. PHP obtains `PCRE_VERSION` from the loaded library and the numeric constants from its build headers. |
| libssl, libcrypto, libsodium | TLS configuration, certificates, supported algorithms, key formats and byte-level interoperability. Other native clients also use TLS. |
| libcurl | Option handling, redirects, proxies, TLS, multi handles and callback order. Composer uses curl independently of the PHP module. |
| libmysqlclient, libpq, libsybdb, libodbc, libsqlite3 | Driver-specific type conversion, transactions, metadata and errors. SQLite also supplies the SQL engine and invokes PHP callbacks. |
| libmongoc2, libbson2 (all features) | BSON representation, driver behavior and wire protocol support. |
| Security, CoreFoundation (macOS, all features) | The SQL Server client uses `rustls-native-certs` to load the platform's trusted certificates. |
| libldap, libnetsnmp | Directory and management protocols, authentication, controls and native error reporting. |
| libSystem, libc++ (macOS), libc, libm, libgcc_s, libstdc++ and the ELF loader (Linux) | Platform runtime and toolchain support. Check C++ shims separately from the OS runtime. |

## Priorities for further replacements

* **SNMP** can share BER concepts with LDAP, but the wire format only covers
  part of the extension. Test MIB lookup, printable values and errors against
  a local agent as well as authenticated and encrypted v3 requests. Keep
  Net-SNMP until these paths work together.
* **Database clients** need tests with live servers. The existing Rust
  SQL Server client uses TDS 7.x. [PDO_DBLIB](../crates/php-engine/src/builtins/pdo_dblib.rs)
  also supports older protocol versions, Sybase, row counts across multiple
  results and DB-Library conversions. Reusing the SQL Server client alone
  would lose those behaviors. A Rust BSON codec would still leave libmongoc
  dependent on libbson.
* **EXSLT** has one registration call, which installs entire function
  families. Compare stylesheet transformations, extension functions and
  namespace registration before removing the call. An unchanged
  `hasExsltSupport()` result alone would miss lost capabilities.

## Reproduce the audit

Build the [native binaries](build.md) and check the release targets with
`scripts/check_linkage.sh --audit`. [Native CI](../.github/scripts/ci.sh)
runs this check for both php-rs and php-fpm. It lists direct libraries
and fails on previously removed libraries or imports. The lint job also
rejects native Brotli bindings, Brotli C API exports, `lz4-sys` and a
`zstd-sys` build without `rust-backend`. The libffi check
applies to the architectures using the Rust calling conventions.
Pass explicit paths after `--audit` to inspect other binaries. Without the
flag, the script compares common dylib paths with `REF_PHP` on macOS.

On macOS, also inspect the load commands, imports and startup trace.

```sh
for bin in target/release/php-rs target/release/php-fpm; do
    otool -L "$bin"
    nm -um "$bin" | grep -E 'libintl_|BZ2_bz|argon2_|el_init|history_init|_inflate|_deflate|_gz(read|write|open|close)|_zlibVersion'
    nm -um "$bin" | grep -E 'libresolv|_dns_(open|search|free) |_res_9_dn_expand'
    nm -um "$bin" | grep -E ' (_ber_|_sasl_|_ldap_put_vrFilter|_ldap_(create_vlv|parse_vlvresponse))'
    nm -um "$bin" | grep -E ' _zip_| _ffi_|from libffi| _(lib)?iconv'
    DYLD_PRINT_LIBRARIES=1 "$bin" -v
done
```

On Linux, run the corresponding checks inside the build distribution.

```sh
for bin in target/release/php-rs target/release/php-fpm; do
    readelf -d "$bin" | grep NEEDED
    nm -u "$bin" | grep -E 'gettext|textdomain|BZ2_bz|argon2_|el_init|history_init| (inflate|deflate|gz(read|write|open|close)|zlibVersion)'
    nm -u "$bin" | grep -E ' (dn_expand|res_search|res_nsearch|__res_search)(@|$)'
    nm -u "$bin" | grep -E ' (ber_|sasl_|ldap_put_vrFilter|ldap_(create_vlv|parse_vlvresponse))'
    nm -u "$bin" | grep -E ' zip_| ffi_| iconv(_open|_close)?(@|$)'
    ldd "$bin"
done
```

An empty symbol search is expected for the migrated entry points. Check the
Cargo feature graph and build scripts too, since symbols alone cannot rule
out a bundled native implementation. To isolate a caller, repeat with
`--no-default-features --features ext-gettext` or `--no-default-features
--features ext-bz2` and exercise the corresponding PHP cases. Always test
the full build as well.
