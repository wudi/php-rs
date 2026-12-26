#!/usr/bin/env python3
"""Cross-request source-cache regression against PHP -n with OPcache off.

Checks request-local constants/statics/classes/closures, identical source at
another path, edits with unchanged length/mtime, and parse-error recovery.
"""
import argparse
import http.client
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time

MAIN = b'''<?php
header('Content-Type: text/plain');
define('REQUEST_VALUE', (int) $_GET['v']);
try {
    require __DIR__ . '/' . $_GET['file'];
    echo counter(), ',', counter(), ',', Demo::value(), ',', factory()(), "\\n";
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), ' @ ', $e->getFile(), ':', $e->getLine(), "\\n";
}
'''
LIBRARY = b'''<?php
function counter() { static $n = 0; return ++$n + REQUEST_VALUE; }
class Demo { public static function value() { return REQUEST_VALUE + 10; } }
function factory() { return fn() => REQUEST_VALUE; }
trait SharedCounter { public function next() { static $n = 0; return ++$n; } }
class ParentClass { use SharedCounter; public array $items = ['k' => [1, 2]]; }
class ChildClass extends ParentClass { public int $twice { get => REQUEST_VALUE * 2; } }
enum Choice: string { case One = 'one'; }
#[Attribute] class Mark { public function __construct(public array $a = [1]) {} }
#[Mark([2, 3])] function decorated(array $a = ['x' => [1]]) { $a['x'][] = 2; return $a; }
function closureCounter() { return static function () { static $a = [0]; return ++$a[0]; }; }
$x = new ChildClass;
$y = new ChildClass;
$x->items['k'][] = 3;
$c = closureCounter();
$callable = decorated(...);
echo json_encode([$x->next(), $y->next(), $x->twice, $y->items,
    $c(), $c(), closureCounter()(), $callable(), $callable(), Choice::One->value,
    (new ReflectionFunction('decorated'))->getAttributes()[0]->newInstance()->a]), "\\n";

class PathMap {
    public static array $paths = ['source' => [__DIR__ . '/..' . '/lib', __FILE__ . '.php']];
    public array $dynamic = [__DIR__ . '/lib', REQUEST_VALUE . '/entry'];
}
$copy = PathMap::$paths;
PathMap::$paths['source'][0] = REQUEST_VALUE;
$defaults = (new ReflectionProperty(PathMap::class, 'paths'))->getDefaultValue();
echo json_encode([$copy, PathMap::$paths, $defaults, (new PathMap)->dynamic]), "\\n";
echo __FILE__, "\\n";
'''

RESOLVED_NAMESPACE = b'''<?php
namespace CacheProbe;
if ($_GET['shadow'] === '1') {
    function is_numeric($value) { return 'shadow'; }
}
echo is_numeric('12'), "\\n";
'''

CV_REMAP = b'''<?php
$value = (int) ($_GET['v'] ?? 0);
$include = tempnam(sys_get_temp_dir(), 'source-cache-');
file_put_contents($include, '<?php $value += 3; return $value;');
$included = include $include;
unlink($include);
$evaluated = eval('$value += 5; return $value;');
echo $value, ':', $included, ':', $evaluated, "\\n";
'''


CORPUS = (
    'output/owned_buffer_lifecycle.php',
    'streams/include_realpath_cache.php',
    'reflection/static_property_defaults.php', 'oop/linked_member_order.php',
    'oop/property_literal_paths.php', 'oop/trait_autoload_order.php', 'basics/include_replaced_file.php',
    'oop/traits.php', 'oop/inheritance.php', 'oop/trait_abstract_satisfied.php',
    'oop/instance_method_cache.php', 'oop/method_argument_dispatch.php',
    'oop/method_cache_eviction.php', 'oop/method_receiver_gc.php',
    'oop/lazy_ghost_retry_storage.php', 'oop/typed_getter_values.php',
    'functions/temporary_branch_order.php',
    'functions/resolved_builtin_paths.php', 'functions/variable_array_keys.php',
    'functions/property_builtin_arguments.php', 'oop/property_integer_operands.php',
    'functions/class_constant_defaults.php', 'control_flow/foreach_recycled_snapshot.php',
    'oop/direct_property_paths.php', 'oop/typed_property_comparisons.php',
    'oop/typed_method_receivers.php', 'gc/leaf_method_roots.php',
    'gc/setter_argument_roots.php',
    'control_flow/short_circuit_values.php', 'control_flow/increment_branch.php',
    'control_flow/counter_conditions.php', 'control_flow/predicate_consumers.php',
    'control_flow/boolean_consumers.php', 'destructor/frameless_call_events.php',
    'pcre/matches_destructor.php',
    'control_flow/foreach_snapshot_storage.php', 'oop/temporary_property_assignment.php',
    'oop/property_reference_release.php', 'oop/property_dimension_values.php',
    'oop/property_source_owners.php', 'oop/method_result_lifetime.php',
    'oop/lexical_class_constant_cache.php', 'oop/property_integer_updates.php',
    'oop/class_constant_strings.php', 'control_flow/arithmetic_backedge.php',
    'oop/declared_property_cache.php', 'oop/property_object_types.php',
    'oop/cached_property_references.php',
    'oop/borrowed_string_property_consumers.php',
    'oop/borrowed_array_property_consumers.php',
    'oop/cached_integer_property_reads.php', 'oop/property_comparison_guards.php',
    'oop/declared_property_write_cache.php', 'oop/static_property_cache.php',
    'oop/adjacent_property_writes.php',
    'oop/property_rhs_exception.php', 'operators/numeric_string_scanning.php',
    'oop/typed_property_append_matrix.php', 'oop/typed_property_uninitialized_append.php',
    'oop/declared_append_transitions.php', 'functions/return_local_transitions.php',
    'spl/array_iterator_cursor_initialization.php', 'spl/array_iterator_cursor_unwind.php',
    'gc/foreach_reference_cache_unwind.php', 'gc/foreach_reference_observers.php',
    'gc/foreach_scalar_overwrite.php',
    'spl/array_iterator_holes.php', 'spl/storage_reentrant_walk.php',
    'spl/storage_walk_observers.php', 'functions/numeric_predicate.php',
    'arrays/array_set_index.php',
    'gc/foreach_reference_roots.php',
    'oop/static_cell_location_reentry.php', 'oop/temporary_location_cleanup.php',
    'oop/declared_location_reentry.php', 'oop/dynamic_location_reentry.php',
    'oop/closure_binding.php', 'closures/bind.php', 'functions/closures.php',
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
    'functions/namespace_array_predicate.php', 'arrays/shared_singleton_unset.php',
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
    'php_src_lang/indexed_case_limits.php', 'php_src_lang/match_subject_matrix.php',
    'php_src_lang/match_live_subject.php', 'functions/resolved_namespace_builtin.php',
    'oop/declared_property_append_guards.php', 'generators/delegated_observers.php',
    'functions/default_params.php', 'functions/generators.php',
    'functions/argument_storage.php', 'functions/type_predicate_opcodes.php',
    'functions/fused_extra_arguments.php', 'functions/literal_return_types.php',
    'reflection/declared_materialized.php', 'oop/request_class_lifetime.php',
    'functions/strlen_opcode.php', 'functions/borrowed_string_queries.php',
    'functions/adjacent_call_sends.php', 'functions/constant_return_calls.php',
    'functions/hot_method_arguments_and_foreach.php',
    'oop/hot_clone_property_references.php', 'arrays/hash_snapshot_reinsert.php',
    'functions/nested_match_sends.php', 'functions/recycled_call_slots.php',
    'functions/fused_frame_transfer.php', 'functions/frame_local_reuse.php',
    'functions/positional_sources.php',
    'functions/return_assignment.php', 'functions/return_argument.php',
    'functions/typed_call_values.php', 'functions/implicit_receiver.php',
    'functions/verified_return_sources.php',
    'functions/variadic_storage.php', 'functions/dynamic_call_cache.php',
    'functions/wide_positional_args.php', 'functions/positional_value_prefix.php', 'functions/positional_entry.php',
    'functions/unpack_argument_aliases.php', 'functions/pending_entry.php',
    'functions/stack_argument_reservations.php', 'functions/prepared_builtin_results.php',
    'generators/parked_resume.php', 'generators/iterator_fetch_reentry.php',
    'generators/parked_integer_add.php',
    'generators/indirect_delegation_cycle.php', 'generators/parked_foreach.php',
    'generators/shared_parked_chain.php', 'generators/mixed_yield_resume.php',
    'arrays/array_key_exists_opcode.php',
    'arrays/string_key_hash.php',
    'arrays/path_segment_unset.php',
    'arrays/borrowed_dimension_read.php', 'arrays/integer_dimension_modes.php',
    'interpreter/array_key_exists.php', 'interpreter/function_method_calls.php',
    'interpreter/inferred_method_returns.php', 'interpreter/property_index.php',
    'interpreter/nested_call_overflow.php', 'interpreter/branch_and_dimension_send.php',
    'interpreter/wide_calls.php', 'interpreter/integer_call_chain.php',
    'interpreter/assignment_values.php', 'interpreter/argument_paths.php', 'interpreter/referenced_offsets.php',
    'interpreter/sequential_exception_exit.php', 'interpreter/dynamic_leaf_calls.php',
    'php_src_lang/trait_closure_type_lifetime.php',
    'interpreter/numeric_dispatch.php', 'interpreter/builtin_arguments.php',
    'operators/temporary_slot_lifetimes.php', 'operators/reused_binary_inputs.php',
    'functions/builtin_argument_reentry.php', 'functions/frame_location_reentry.php',
    'destructor/frame_retirement_reentry.php', 'destructor/frame_slot_owners.php',
    'destructor/binary_operand_order.php',
    'functions/reference_location_reentry.php',
    'strings/shared_storage_transfer.php', 'strings/slice_dispatch.php',
    'strings/increment_storage.php',
    'strings/html_escape_dispatch.php', 'arrays/callback_value_transfer.php',
    'pcre/capture_storage.php', 'mbstring/ascii_case_dispatch.php',
    'arrays/callback_frame_lifetime.php', 'mbstring/utf8_length_slice.php',
    'arrays/callback_method_scope.php',
    'strings/buffer_capacity_growth.php', 'strings/plain_concat.php',
    'strings/owned_producers.php',
    'strings/owned_operator_producers.php',
    'destructor/shared_slot_release.php',
    'gc/typed_property_read_pin.php', 'gc/collector_array_reentry.php',
    'gc/graph_release_order.php', 'arrays/scalar_overwrite.php', 'oop/dynamic_scalar_overwrite.php',
    'oop/dynamic_property_reads.php', 'oop/property_branch_reads.php',
    'oop/empty_property_return.php',
    'arrays/dimension_counter.php',
    'gc/identity_read_roots.php', 'gc/collection_identity.php', 'gc/root_buffer_reuse.php',
    'weakmap/registered_map_lifetimes.php', 'arrays/temporary_write_guards.php', 'oop/instance_defaults.php',
    'oop/constructor_entry.php', 'oop/constructor_receiver.php',
    'destructor/constructor_return.php',
    'arrays/literal_construction.php', 'functions/cached_nested_call.php',
    'arrays/sparse_literal_cache.php',
    'strings/replacement_order.php', 'strings/translation_order.php',
    'arrays/append_and_unpack.php', 'arrays/mixed_integer_updates.php',
    'functions/pending_call_growth.php',
    'arrays/dimension_result_assignment.php', 'operators/strict_identity_values.php',
    'fileinfo/der_rules.php',
    'fileinfo/cdf_master_sat.php',
    'fileinfo/cdf_short_stream.php',
    'fileinfo/owned_storage.php',
    'fileinfo/owned_database.php',
    'fileinfo/eval_views.php',
    'fileinfo/eval_tail_views.php',
    'fileinfo/tail_bounds.php',
    'fileinfo/state_reentry.php',
    'fileinfo/recursion_state.php',
    'fileinfo/format_boundaries.php',
    'fileinfo/parser_cursor_bounds.php',
    'fileinfo/diagnostic_newlines.php',
    'fileinfo/database_sort_ties.php',
    'fileinfo/database_sort_proxies.php',
    'fileinfo/compiled_header_fallback.php',
    'functions/count_opcode.php', 'php_src_lang/fiber_resume_state.php',
    'operators/integer_operand_fast_paths.php',
    'operators/adjacent_predicate_branch.php',
    'operators/integer_loop_bounds.php', 'operators/compound_integer_lifetime.php',
    'control_flow/foreach_integer_reduction.php',
    'functions/generator_manual.php', 'arrays/destructuring.php',
    'arrays/list_local_lifetimes.php',
    'arrays/multisort.php', 'arrays/in_place.php',
    'arrays/merge_recursive_and_map_refs.php', 'reflection/property_defaults.php',
    'arrays/owned_header_lifecycle.php',
    'arrays/owned_bucket_lifecycle.php',
    'arrays/owned_index_lifecycle.php',
    'arrays/owned_cursor_lifecycle.php',
    'arrays/owned_splice_scratch.php',
    'arrays/owned_snapshots.php', 'session/owned_snapshot_options.php',
    'arrays/owned_callback_snapshots.php', 'random/owned_shuffle_snapshot.php',
    'arrays/owned_nested_snapshots.php', 'arrays/owned_sort_snapshots.php',
    'strings/owned_argument_buffers.php', 'functions/owned_argument_snapshots.php',
    'reflection/owned_invocation_snapshots.php', 'reflection/owned_constructor_arguments.php',
    'functions/owned_frame_buffers.php', 'functions/owned_magic_buffers.php',
    'functions/owned_attached_slots.php',
    'functions/owned_generator_frames.php',
    'streams/owned_get_contents.php',
    'interpreter/frame_lifetimes.php',
    'interpreter/owned_string_inspection.php', 'interpreter/strings_assoc.php',
    'interpreter/string_lifetimes.php', 'interpreter/rope_interpolation.php',
    'interpreter/owned_mutable_strings.php', 'interpreter/string_helpers_assoc.php',
    'interpreter/function_literals.php',
    'interpreter/array_iteration_snapshots.php',
    'interpreter/packed_arrays.php', 'interpreter/typed_objects_and_methods.php',
    'interpreter/packed_foreach.php', 'interpreter/cross_function_calls.php',
    'operators/checked_scalar_assign.php',
    'exceptions/owned_trace_prefix.php',
    'reflection/default_value_format.php', 'reflection/trait_aliases.php',
    'reflection/interface_order.php', 'closures/fcc_constexpr.php',
    'php_src_lang/compiler_dispatch_probes.php',
)


def run(binary, root, port):
    (root / 'index.php').write_bytes(MAIN)
    (root / 'string.php').write_bytes(b"<?php define('DYNAMIC_STRING', str_repeat('abc', 3)); require __DIR__ . '/string-lib.php';")
    (root / 'string-lib.php').write_bytes(b"<?php echo DYNAMIC_STRING; debug_zval_dump(constant('DYNAMIC_STRING'));")
    (root / 'aliases.php').write_bytes(b"<?php $a = str_repeat('abc', 3); define('LEFT', $a); define('RIGHT', $_GET['same'] ? $a : str_repeat('abc', 3)); require __DIR__ . '/aliases-lib.php';")
    (root / 'aliases-lib.php').write_bytes(b"<?php function left_value() { return LEFT; } function right_value() { return RIGHT; } echo left_value(), right_value(); debug_zval_dump(constant('LEFT')); debug_zval_dump(constant('RIGHT'));")
    library = root / 'library.php'
    library.write_bytes(LIBRARY)
    (root / 'other.php').write_bytes(LIBRARY)
    (root / 'resolved-namespace.php').write_bytes(RESOLVED_NAMESPACE)
    (root / 'cv-remap.php').write_bytes(CV_REMAP)
    stamp = library.stat()
    replies = []

    def get(path):
        conn = http.client.HTTPConnection('127.0.0.1', port, timeout=30)
        try:
            conn.request('GET', path)
            response = conn.getresponse()
            replies.append((response.status, response.read()))
        finally:
            conn.close()

    cases = Path(__file__).resolve().parents[1] / 'cases'
    for i, case in enumerate(CORPUS):
        (root / f'case{i}.php').write_bytes((cases / case).read_bytes())
    with (root / 'server.log').open('wb') as log:
        # PHP's cli-server ignores opcache.enable_cli. Explicitly disabling
        # OPcache preserves CLI string interning and default value diagnostics.
        command = [str(binary), '-n', '-d', 'opcache.enable=0', '-d', 'pcre.jit=0',
                   '-S', f'127.0.0.1:{port}', '-t', str(root)]
        proc = subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT)
        try:
            for _ in range(200):
                if proc.poll() is not None:
                    raise RuntimeError((root / 'server.log').read_text())
                try:
                    with socket.create_connection(('127.0.0.1', port), timeout=.1):
                        break
                except OSError:
                    time.sleep(.05)
            else:
                raise RuntimeError('server did not start')
            for v, file, source in [
                (1, 'library.php', LIBRARY), (1, 'library.php', LIBRARY),
                (2, 'library.php', LIBRARY), (2, 'library.php', LIBRARY),
                (3, 'other.php', LIBRARY),
                (4, 'library.php', LIBRARY.replace(b'+ 10', b'+ 20')),
                (5, 'library.php', b'<?php echo ;'),
                (6, 'library.php', LIBRARY), (6, 'library.php', LIBRARY),
                (1, 'library.php', LIBRARY), (1, 'library.php', LIBRARY),
            ]:
                library.write_bytes(source)
                os.utime(library, ns=(stamp.st_atime_ns, stamp.st_mtime_ns))
                get(f'/?v={v}&file={file}')
            # Change only comment delimiters. Both directives must warn on
            # every active request, in source order, even on template hits.
            encoding = root / 'encoding.php'
            commented = b'<?php\n/*DeClArE(EnCoDiNg="UTF-8");\ndeclare(encoding="UTF-8");*/\necho 17;'
            active = commented.replace(b'/*', b'  ').replace(b'*/', b'  ')
            for source in (commented, active, commented):
                encoding.write_bytes(source)
                os.utime(encoding, ns=(stamp.st_atime_ns, stamp.st_mtime_ns))
                for _ in range(3):
                    get('/encoding.php')
            for path in ['/string.php'] * 3 + ['/aliases.php?same=' + str(v) for v in (1, 1, 0, 0, 1, 1)]:
                get(path)
            for shadow in (1, 1, 0, 0, 1, 0):
                get(f'/resolved-namespace.php?shadow={shadow}')
            for value in (1, 2, 1, 3, 3, 2):
                get(f'/cv-remap.php?v={value}')
            # Three requests exercise both cold compilation and repeated hits;
            # each request has a fresh VM, but the process cache survives.
            for i, case in enumerate(CORPUS):
                for _ in range(3):
                    get(f'/case{i}.php')
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
    return replies


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--candidate', type=Path,
                        default=Path(__file__).resolve().parents[2] / 'target/release/php-rs')
    parser.add_argument('--reference', type=Path,
                        default=Path(os.environ.get('REF_PHP',
                            Path(__file__).resolve().parents[2] / 'target/php-reference-8.5.14-dev/sapi/cli/php')))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix='php-rs-source-cache-') as directory:
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            port = sock.getsockname()[1]
        root = Path(directory)
        expected = run(args.reference, root, port)
        actual = run(args.candidate, root, port)
        for i, (want, got) in enumerate(zip(expected, actual)):
            if want != got:
                raise AssertionError(f'request {i}: expected {want!r}, got {got!r}')
        print(f'{len(actual)} cross-request responses byte-identical')


if __name__ == '__main__':
    main()
