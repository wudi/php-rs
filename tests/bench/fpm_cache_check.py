#!/usr/bin/env python3
"""Check cache invalidation and request heap accounting in a warm FPM worker."""
import argparse
import os
from pathlib import Path
import subprocess

from fpm import ROOT, request, server


def check(candidate, reference):
    with server(candidate, "php-rs", 1) as (address, folder, process, _):
        responses = 0
        main = folder / "main.php"
        library = folder / "library.php"
        new = folder / "next.php"
        main.write_text("""<?php
clearstatcache(true);
try {
    echo require __DIR__ . '/library.php';
} catch (ParseError $error) {
    echo 'parse error';
}
""")

        def compare(*scripts):
            nonlocal responses
            cases = [(script, subprocess.check_output([reference, "-n", script]))
                     for script in scripts]
            for _ in range(3):
                for script, expected in cases:
                    body, _ = request(address, script)
                    if body != expected:
                        raise AssertionError(f"{script.name}: expected {expected!r}, got {body!r}")
                    responses += 1

        # Preserve size and mtime between A and B. The worker must honor
        # explicit invalidation even within its usual revalidation window.
        for value in ("A", "B", None, "C"):
            if value is None:
                new.write_text("<?php echo ;")
            else:
                new.write_text("<?php function f() { static $i = 0; return '"
                               + value + "' . ++$i; } return f();")
            os.utime(new, ns=(1700000000000000000, 1700000000000000000))
            new.replace(library)
            compare(main)

        # The same declarations can occupy different class slots, or the same
        # slots with a different parent. Exercise both variants and eviction.
        (folder / "shared.php").write_text("""<?php
interface Contract { public function value(): string; }
trait Counter {
    public function value(): string {
        static $n = 0;
        return parent::LABEL . (++$n) . (++self::$count);
    }
}
enum Choice: string { case One = 'one'; }
class Child extends Base implements Contract {
    use Counter;
    public string $label = REQUEST_LABEL;
    public const CURRENT = REQUEST_LABEL;
}
$child = new Child;
echo $child->value(), $child->value(), $child->label, Child::CURRENT,
     Choice::from('one')->value, get_parent_class($child), "\\n";
var_dump($child instanceof Contract, (new ArrayIterator([42]))->current());
""")
        variants = []
        for label, shift, parent in (("A", 0, "X"), ("B", 1, "X"), ("C", 0, "Y"),
                                     ("D", 2, "X"), ("E", 3, "X")):
            base = folder / f"parent-{parent}.php"
            base.write_text("<?php class Base { public static int $count = 0; "
                            f"public const LABEL = '{parent}'; }}")
            entry = folder / f"order-{label}.php"
            entry.write_text(f"<?php define('REQUEST_LABEL', '{label}');\n"
                             + "".join(f"class Shift{i} {{}}\n" for i in range(shift))
                             + f"require __DIR__ . '/{base.name}';\n"
                             + "require __DIR__ . '/shared.php';\n")
            variants.append(entry)
        a, b, c, d, e = variants
        compare(a, b)
        compare(c, a)
        compare(b, c, d, e, a)

        for case in ("basics/include_replaced_file.php", "oop/trait_autoload_order.php",
                     "spl/array_iterator_cursor_initialization.php", "spl/array_iterator_cursor_unwind.php",
                     "oop/typed_property_append_matrix.php", "oop/empty_property_return.php",
                     "gc/foreach_reference_cache_unwind.php",
                     "gc/foreach_scalar_overwrite.php",
                     "oop/declared_append_transitions.php", "functions/return_assignment.php",
                     'php_src_lang/match_subject_lifetime.php', 'php_src_lang/dense_case_dispatch.php',
                     'functions/protected_temporaries.php', 'functions/namespace_query_guards.php',
                     'functions/resolved_prefix_guards.php', 'generators/lazy_caller_chain.php',
                     'functions/array_predicate_edges.php', 'arrays/nested_append_guards.php',
                     'functions/temporary_method_receivers.php', 'destructor/temporary_receiver_release.php',
                     'oop/jit_static_returns.php', 'oop/relative_static_calls.php',
                     'oop/jit_relative_dispatch.php', 'gc/static_call_roots.php',
                     'oop/jit_property_updates.php', 'functions/frameless_receivers.php', 'functions/frameless_surplus.php',
                     'functions/pending_frame_slots.php', 'functions/jit_guarded_array_calls.php',
                     'arrays/jit_guarded_fetch.php', 'strings/url_decode_calls.php',
                     'strings/split_first.php',
                     'arrays/borrowed_key_predicates.php',
                     'arrays/filter_rows.php', 'arrays/filter_nan.php',
                     'arrays/temporary_key_operands.php', 'generators/delegated_call_boundaries.php',
                     'arrays/nested_reference_append.php', 'oop/declared_row_transfer.php',
                     'functions/receive_references.php', 'functions/reference_frames.php',
                     'functions/jit_call_prefix.php', 'generators/foreach_echo.php',
                     'control_flow/jit_string_comparisons.php',
                     'control_flow/jit_borrowed_truth.php', 'functions/jit_builtin_inputs.php',
                     'functions/jit_optional_reference.php', 'functions/jit_reserved_send.php',
                     'functions/fresh_reference_sends.php', 'functions/positional_reference_mask.php',
                     'interpreter/jit_string_append.php', 'functions/jit_return_tail.php',
                     'functions/jit_nested_sends.php', 'functions/builtin_parameter_checks.php',
                     'strings/substring_count.php',
                     'functions/forward_argument_guards.php', 'functions/forward_weak_transitions.php',
                     'functions/forward_conversion_edges.php', 'functions/return_conversion_exception.php',
                     'functions/local_return_ownership.php', 'functions/closure_literal_guards.php',
                     'generators/parked_scalar_prefix.php', 'functions/call_lowering_matrix.php',
                     'functions/literal_return_types.php', 'functions/constant_return_calls.php',
                     "functions/return_local_transitions.php",
                     "memory/request_accounting.php", "reflection/declared_materialized.php",
                     "oop/request_class_lifetime.php", "arrays/sparse_literal_cache.php",
                     "strings/replacement_order.php", "strings/translation_order.php"):
            script = folder / Path(case).name
            script.write_bytes((ROOT / "tests/cases" / case).read_bytes())
            compare(script)

        # Sparse literals reuse compiler output but must still instantiate
        # declarations in the request and observe immediate file replacement.
        script = folder / "sparse.php"
        script.write_text("""<?php
$start = memory_get_usage();
require __DIR__ . '/sparse-lib.php';
var_dump(memory_get_usage() > $start, sparse_value_63());
""")
        for key in (1, 8):
            for value in ("A", "B"):
                new.write_text("<?php\n" + "".join(
                    f"function sparse_value_{i}() {{return [{key} => '{value}'];}}\n"
                    for i in range(64)
                ))
                os.utime(new, ns=(1700000000000000000, 1700000000000000000))
                new.replace(folder / "sparse-lib.php")
                compare(script)

        # Wide integer maps already reused worker declarations. Revalidate
        # them even if the replacement switches to a different array layout.
        script.write_text("<?php require __DIR__ . '/map.php'; var_dump(wide_map());")
        for key in (8234, 8235, 8):
            new.write_text(f"<?php function wide_map() {{ return [{key:4} => 1]; }}")
            os.utime(new, ns=(1700000000000000000, 1700000000000000000))
            new.replace(folder / "map.php")
            compare(script)

        # Retain a nested literal in the worker cache until TLS teardown.
        (folder / "nested.php").write_text("<?php return [[1], [2]];")
        script = folder / "shutdown.php"
        script.write_text("<?php echo (require __DIR__ . '/nested.php')[1][0];")
        compare(script)
    if process.returncode != 0:
        raise AssertionError(f"FPM exited with status {process.returncode}")
    print(f"{responses} FPM responses byte-identical, clean shutdown")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--candidate", type=Path, default=ROOT / "target/release/php-fpm")
    parser.add_argument("--reference", type=Path,
                        default=ROOT / "target/php-reference-8.5.14-dev/sapi/cli/php")
    args = parser.parse_args()
    check(args.candidate.resolve(), args.reference.resolve())
