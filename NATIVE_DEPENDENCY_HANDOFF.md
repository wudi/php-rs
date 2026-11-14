# Native dependency migration handoff

Work stopped at master commit `201da49b`. All implemented changes are in
that base. This branch records the remaining work. For the detailed status
and prior test results, see [TODO.md](TODO.md) under Native dependency removal.

| Dependency | Remaining work |
|---|---|
| libxml2 | Continue the xmloxide migration across the shared DOM tree, XML parsing, serialization, XPath, validation, and stream adapters. Verify DOM, SimpleXML, libxml, XMLReader, XMLWriter, and XSL before removing the link. |
| libxslt and libexslt | Extend the Xee backend to cover XSLT 1.0 and EXSLT behavior used by PHP, including callbacks, namespace handling, parameters, stream loading, security, and result serialization. Verify the XSL suite before removing the fallback and both links. |
| ICU4C | Finish the ICU4X migration for collation, locale and timezone behavior, formatters, break iteration, transliteration rules, spoof checking, resource bundles, and converters. Audit remaining FFI consumers and remove the links and shims when the last consumer is migrated. |
| PCRE2 | Establish a native Rust engine or port that preserves PCRE behavior, including bytes, Unicode, captures, limits, and diagnostics. Migrate preg and the other consumers, including Fileinfo, before removing `pcre2-sys`. |
| timelib | Migrate date parsing, signed timestamps, calendar and relative arithmetic, timezone transitions, and PHP diagnostics to Rust. Verify the DateTime, date, and Intl callers before removing the static build. |
| Lexbor | Migrate the separate WHATWG URL parser and its validation errors under the broader dependency cleanup. The RFC 3986 URI path already uses fluent-uri. |

Libmagic, bundled POSIX glob, and uriparser have already been removed.
The last serial Intl run reported 464 passes, 50 skips, one expected
failure, and zero unexpected failures.

If work resumes, use the pinned PHP 8.5.14-dev reference with `-n`.
Run one affected suite at a time with process timeouts and memory limits.
Check build inputs and executable linkage or symbols after each removal.
