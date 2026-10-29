# ext/dom progress

Baseline (master, before this work): `ext/dom/tests` = **0 passed / 848 failed / 39 skipped / 20 stale**.

## Design

* All parsing, validation, XPath, C14N and serialisation is libxml2's, through
  `crates/php-engine/third_party/dom/dom_compat.c` (field accessors + php's
  error accumulator + the dump/HTML/save helpers) compiled against the same
  system `libxml2.2.dylib` the reference links. `build.rs::build_dom` reuses
  `xml_include_dir()` from `build_xml`.
* Ownership: `DocRef` owns the `xmlDocPtr` and calls `xmlFreeDoc` in `Drop`;
  every node wrapper holds an `Rc<DocRef>`, so a document outlives its
  wrappers. `OBJECT_CACHE` maps `xmlNodePtr -> Weak<ZObject>`, so two wrappers
  for the same node are the same object (`$el === $doc->documentElement`).
  This is `php_libxml_node_object` + `_private` without writing Rust state into
  libxml2's structs.
* Classes come from `stubs/ext_dom_php_dom.stub.php` (copied verbatim);
  constants from `scripts/gen_stub_constants.php` (which needed a fix: it did
  not escape the backslash in namespaced names such as `Dom\INDEX_SIZE_ERR`).

## Status

| slice | state |
|---|---|
| link harness + loadXML/saveXML round-trip | done |
| node accessors + tree walk | done |
| element/attribute manipulation | partial |
| creation APIs | done |
| DOMXPath | evaluate/query/registerNamespace/quote done; registered PHP functions not ported |
| serialisation details | saveXML/saveHTML/C14N done; the modern spec serializer not ported |
| `Dom\*` modern API | classes load; behaviour partial |
| phpinfo section | not done |

## Measurements

* slice 1+2: **109 passed / 741 failed / 39 skipped / 18 stale**
