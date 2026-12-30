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
| libedit | Request-local line editor and EditLine V2 history codec | Exercise terminal editing, pipe input, history files, completion callbacks and the interactive shell. |
| libbz2 | libbz2-rs-sys shared by the engine and Composer's bzip2 crate | Cross-decode streams, filters, concatenated members and Phar archives. Test Composer with no bzip2 executable on PATH. |
| libintl | Rust GNU MO reader, plural evaluator and the engine's character codecs | Compare category and language selection, domain rebinding, byte strings, plural evaluation and output codesets with PHP. |
| libz | [Adapted zlib-historic encoder](../crates/php-engine/third_party/zlib-historic/README.md) and zlib-rs decoder | Compare compressed bytes, flush and reset boundaries, dictionary consumption, gzip file positions, filter errors and Composer archives. |
| libresolv | Rust DNS wire codec and search logic, using UDP and TCP on Linux and the system DNS service on macOS | Check compressed names, raw RDATA, search domains, response codes, TCP fallback and the order of answer, authority and additional records. |
| liblber | Rust BER reader and writer for LDAP pre/post-read controls, matched values filters and virtual list views | Compare binary values, wildcard and escape handling, malformed input, LDAP result codes and reuse of a server's VLV context. |
| libffi (64-bit little-endian arm64 and x86-64 on macOS and Linux) | [Rust C calling conventions](../crates/php-engine/src/builtins/ffi_bridge/mod.rs) and small register transfer routines in Rust inline assembly | Test scalar and aggregate values, variadics, overflow arguments on the stack, function pointers and reentrant callbacks against a host C compiler. |

The FFI extension uses [AAPCS64](https://github.com/ARM-software/abi-aa/blob/main/aapcs64/aapcs64.rst)
with [Apple's platform rules](https://developer.apple.com/documentation/xcode/writing-arm64-code-for-apple-platforms)
on Darwin arm64, and the [System V AMD64 ABI](https://gitlab.com/x86-psABIs/x86-64-ABI)
on x86-64. Run `tests/run.sh tests/cases/ffi` with `cc` available for the
native fixture. Compare each platform with its own PHP build, including
the ABI number and the caller's copy of large structure arguments.
Other native targets still use the system libffi backend. The reference
PHP build needs libffi headers as well. User libraries opened by
`FFI::cdef()` and `FFI::load()` depend on the script being run.
On the tested Apple Silicon installation, neither CLI nor FPM loads libffi
at startup. On Ubuntu arm64 the full build still loads it through libp11-kit.

The [LDAP control codecs](../crates/php-engine/src/builtins/ldap/ber.rs)
operate on byte slices. Test them without a server using
`tests/run.sh tests/cases/ldap/control_ber.php`. For the server tests, run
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
development headers for that build. Native libraries such as libzip can
also load libz at runtime. Check both paths separately with
`cargo tree -p php-engine --no-default-features --features ext-zlib` and
`cargo tree -p php-cli -i libz-sys`.

On the tested Homebrew installation, GD loads Fontconfig, which loads
libintl. GD also loads FreeType. Both FreeType and libzip load libbz2 on the
tested macOS and Ubuntu installations. System frameworks can introduce more
dependencies. Removing a direct link does not make those packages safe to
uninstall. On glibc systems the original gettext functions came from libc,
so check imported symbols as well as library counts.

## Remaining direct links

This inventory groups the Apple Silicon default build and the Ubuntu arm64
all-features build by consumer. It omits version suffixes. See the
[extension feature table](extension-architecture.md#optional-builds-and-provider-selection)
for the feature switches.

| Libraries | What a replacement must preserve |
| --- | --- |
| libzip | ZipArchive updates, unchange operations, compression and encryption methods, status codes, callbacks during close, procedural resources and zip:// streams. Phar's ZIP writer has its own format requirements and handles a subset of these operations. |
| libgd | Pixel blending, palette and alpha rules, image formats, font rendering and warnings. This path also brings in compression and font libraries. |
| libxml2, libxslt, libexslt, libtidy | Document ownership, encoding, recovery, namespaces, XPath, transformations and parser diagnostics across the XML and HTML APIs. |
| libicui18n, libicuuc | Locale data versions, formatting, collation, segmentation, normalization and error reporting. |
| libpcre2-8 | Pattern syntax, capture offsets, backtracking controls, error codes and the behavior of preg functions used internally. |
| libssl, libcrypto, libsodium | TLS configuration, certificates, supported algorithms, key formats and byte-level interoperability. Other native clients also use TLS. |
| libcurl | Option handling, redirects, proxies, TLS, multi handles and callback order. Composer uses curl independently of the PHP module. |
| libmysqlclient, libpq, libsybdb, libodbc, libsqlite3 | Driver-specific type conversion, transactions, metadata and errors. SQLite also supplies the SQL engine and invokes PHP callbacks. |
| libmongoc2, libbson2 (all features) | BSON representation, driver behavior and wire protocol support. |
| libldap, libnetsnmp | Directory and management protocols, authentication, controls and native error reporting. |
| libiconv (macOS) | The locked libc crate requests this library in its Apple bindings even when only a constant such as `libc::EXIT_SUCCESS` is used. The tested binaries import no iconv symbols. PHP's macOS conversion path already uses Rust tables. |
| libSystem, libc++ (macOS), libc, libm, libgcc_s, libstdc++ and the ELF loader (Linux) | Platform runtime and toolchain support. Check C++ shims separately from the OS runtime. |

## Reproduce the audit

Build the [native binaries](build.md) and examine both php-rs and php-fpm.
On macOS, use the load commands, imported symbols and a startup trace.

```sh
for bin in target/release/php-rs target/release/php-fpm; do
    otool -L "$bin"
    nm -um "$bin" | grep -E 'libintl_|BZ2_bz|argon2_|el_init|history_init|_inflate|_deflate|_gz(read|write|open|close)|_zlibVersion'
    nm -um "$bin" | grep -E 'libresolv|_dns_(open|search|free) |_res_9_dn_expand'
    nm -um "$bin" | grep -E ' (_ber_|_sasl_|_ldap_put_vrFilter|_ldap_(create_vlv|parse_vlvresponse))'
    nm -um "$bin" | grep -E ' _ffi_|from libffi'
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
    nm -u "$bin" | grep -E ' ffi_'
    ldd "$bin"
done
```

An empty symbol search is expected for the migrated entry points. Check the
Cargo feature graph and build scripts too, since symbols alone cannot rule
out a bundled native implementation. To isolate a caller, repeat with
`--no-default-features --features ext-gettext` or `--no-default-features
--features ext-bz2` and exercise the corresponding PHP cases. Always test
the full build as well.
