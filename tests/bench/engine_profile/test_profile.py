"""Offline tests for both record formats and the exclusive attribution rules."""
import io
from collections import Counter
import json
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import record
from report import CodeIndex, aggregate, combine, native_info, rows, sampling_stats


def block(**changes):
    return dict(dict(pid=9, base=100, size=40, tier="framed", name="test", file="f.php",
                     line=1, ops=[["FetchDimR", 7], ["Return", 8]],
                     regions=[[4, "body", 0], [20, "body", 1], [20, "cleanup", None],
                              [32, "slow", 2]],
                     spans=[[8, 12, "tag"], [8, 16, "guard"], [24, 28, "release"]]), **changes)


def capture(**changes):
    return dict(dict(version=1, pid=9, maps=[block()], unit="cpu_ticks", native={},
                     samples=[[99, 1], [104, 1], [108, 1], [108, 1], [124, 1], [140, 1]]),
                **changes)


class Attribution(unittest.TestCase):
    def test_tick_concentration_and_density(self):
        self.assertEqual(sampling_stats(capture(cycles=2_000_000_000)),
                         dict(pid=9, samples=6, unique_pcs=5, top_pc_share=2 / 6,
                              top_two_pc_share=3 / 6, ticks_per_billion_cycles=3))
        for data in (capture(), capture(cycles=0)):
            self.assertNotIn("ticks_per_billion_cycles", sampling_stats(data))
        single = sampling_stats(capture(samples=[[9, 1]]))
        self.assertEqual((single["top_pc_share"], single["top_two_pc_share"]), (1, 1))

    def test_concentration_uses_event_weights(self):
        data = capture(unit="user_cycle_period", samples=[[1, 2], [2, 5], [1, 4], [3, 9]])
        self.assertEqual(sampling_stats(data), dict(pid=9, samples=4, unique_pcs=3,
                                                   top_pc_share=9 / 20, top_two_pc_share=15 / 20))

    def test_half_open_ranges_and_precedence(self):
        index = CodeIndex([block(base=140), block()], 9)
        self.assertIsNone(index.lookup(99))
        self.assertEqual(index.lookup(100)["detail"], "entry")
        self.assertEqual(index.lookup(104)["work"], "arrays")
        self.assertEqual(index.lookup(108)["detail"], "guard")
        self.assertEqual(index.lookup(115)["site"], "f.php:7")
        self.assertEqual(index.lookup(116)["detail"], "body")
        self.assertEqual(index.lookup(120)["detail"], "cleanup")
        self.assertEqual(index.lookup(124)["work"], "ownership")
        self.assertEqual(index.lookup(124)["region"], "cleanup")
        self.assertEqual(index.lookup(139)["work"], "slow")
        self.assertEqual(index.lookup(139)["opcode"], "-")
        self.assertEqual(index.lookup(140)["detail"], "entry")
        self.assertIsNone(index.lookup(180))

    def test_ambiguous_and_invalid_regions(self):
        for maps in ([block(), block(base=139)], [block(pid=1)], [block(size=0)],
                     [block(regions=[[10, "body", 0], [9, "body", 1]])],
                     [block(regions=[[10, "body", 3]])], [block(spans=[[10, 41, "load"]])]):
            with self.assertRaises(ValueError):
                CodeIndex(maps, 9)

    def test_conservation_and_filter_denominator(self):
        data = capture(native={"108": [["free", "wrong", 0]]})
        for fields in (["detail"], ["layer", "work"], ["pc"], ["tier", "site", "opcode"]):
            total, groups = aggregate(data, fields, [])
            self.assertEqual((total, sum(groups.values())), (6, 6))
        evidence = Counter()
        total, groups = aggregate(data, ["work"], [("layer", "jit"), ("region", "body")], evidence)
        self.assertEqual(total, 6)
        self.assertEqual(evidence, {"jit-range": 2, "opcode-context": 1})
        self.assertEqual(groups, {("types",): 2, ("arrays",): 1})
        self.assertEqual(aggregate(data, ["layer"], [])[1][("unknown",)], 2)

    def test_pool_after_symbolization(self):
        a = capture(workload="case", sha256="abc", platform="host", jit=True, iterations=1,
                    warm=False, check=4)
        b = dict(a, pid=10, maps=[block(base=400, pid=10)])
        self.assertEqual(combine([a, b], ["layer"], []), (12, {("jit",): 4, ("unknown",): 8}))
        for fields, second in [(["pc"], b), (["work"], dict(b, jit=False)),
                               (["work"], dict(b, unit="user_cycle_period"))]:
            with self.assertRaises(ValueError):
                combine([a, second], fields, [])

    def test_bad_profiles(self):
        for data in (capture(samples=[]), capture(samples=[[1, -1]]), capture(samples=[[1, 3]]),
                     capture(unit="wall"), capture(version=2)):
            with self.assertRaises(ValueError):
                list(rows(data))

    def test_dispatch_only_at_known_switches(self):
        frame = ["<php_engine::vm::Vm>::run_ops::<false>", "/vm/execute.rs", 10]
        self.assertEqual(native_info([frame], [10])["work"], "dispatch")
        self.assertEqual(native_info([frame], [11])["work"], "other")
        frame[0] = "php_engine::vm::execute::unrelated"
        self.assertEqual(native_info([frame], [10])["work"], "other")

    def test_generic_parameter_is_not_executing(self):
        name = "<core::option::Option<php_engine::jit::func_jit::CompiledFunc> as Try>::branch"
        self.assertEqual(native_info([[name, "option.rs", 24]], [])["work"], "other")
        call = ["<php_engine::vm::Vm>::try_method_at", "/vm/calls_fast.rs", 4]
        info = native_info([[name, "option.rs", 24], call], [])
        self.assertEqual((info["work"], info["evidence"]), ("calls", "source-context"))

    def test_frameless_entry(self):
        for method in ("try_call_pending", "run_frameless::<()>", "enter_frameless", "can_enter_frameless"):
            frame = [f"<php_engine::jit::OpArrayJit>::{method}", "/jit/mod.rs", 1]
            info = native_info([frame], [])
            self.assertEqual((info["work"], info["detail"]), ("calls", "frameless"))

    def test_generator_frame_and_resume(self):
        lift = ["<php_engine::vm::Vm>::unlift_frames::{closure#0}", "/vm/generator.rs", 8]
        resume = ["php_engine::vm::Vm::gen_resume_inner::h0123456789abcdef", "", 0]
        opaque = ["core::cell::Cell<isize>::get", "cell.rs", 1]
        for frames, detail, evidence in [
            ([lift, resume], "generator-frame", "symbol"),
            ([["php_engine::vm::Vm::lift_parent", "", 0], resume], "generator-frame", "symbol"),
            ([["php_engine::vm::Vm::with_delegated_callers", "", 0], resume], "generator-frame", "symbol"),
            ([["php_engine::vm::Vm::lift_delegated_callers", "", 0], resume], "generator-frame", "symbol"),
            ([["php_engine::vm::Vm::yield_from_direct_leaf", "", 0], resume], "generator-resume", "symbol"),
            ([["php_engine::vm::Vm::execute_generator", "", 0], resume], "generator-resume", "symbol"),
            ([["<php_engine::vm::Vm>::resume_parked_leaf", "", 0]], "generator-resume", "symbol"),
            ([["<php_engine::vm::Vm>::resume_parked_prefix", "", 0]], "generator-resume", "symbol"),
            ([opaque, resume], "generator-resume", "inline-context"),
            ([["_platform_memmove", "", 0], lift], "copy", "symbol"),
        ]:
            info = native_info(frames, [])
            self.assertEqual((info["detail"], info["evidence"]), (detail, evidence))
        unrelated = ["<php_engine::vm::Vm>::gen_resume_inner_extra", "/vm/generator.rs", 9]
        self.assertEqual(native_info([unrelated], [])["work"], "other")

    def test_packed_row_binding(self):
        bind = ["php_engine::jit::abi::jit_bind_packed_row", "abi.rs", 1]
        info = native_info([bind], [])
        self.assertEqual((info["work"], info["detail"]), ("arrays", "row-bind"))
        clone = ["<php_engine::array::ArrayHandle>::clone", "", 0]
        self.assertEqual(native_info([clone, bind], [])["work"], "ownership")

    def test_row_filter(self):
        for name in ("vm::calls_fast::filter::RowPredicate::test", "vm::Vm::filter_row_prefix"):
            info = native_info([[f"php_engine::{name}", "", 0]], [])
            self.assertEqual((info["work"], info["detail"]), ("arrays", "row-filter"))

    def test_split_first(self):
        for name in ("jit::abi::jit_split_first", "vm::calls_fast::split::evaluate"):
            info = native_info([[f"php_engine::{name}", "", 0]], [])
            self.assertEqual((info["work"], info["detail"]), ("arrays", "split-first"))

    def test_guarded_array_read(self):
        for suffix in ("", "::<true>", "::<false>::h0123456789abcdef"):
            read = ["php_engine::jit::abi::jit_guarded_dim" + suffix, "abi.rs", 1]
            info = native_info([read], [])
            self.assertEqual((info["work"], info["detail"]), ("arrays", "guarded-read"))
            deref = ["<php_engine::zval::Zval>::deref", "zval.rs", 2]
            self.assertEqual(native_info([deref, read], [])["work"], "ownership")

    def test_row_column_lookup(self):
        for name in ("jit_bind_row_column", "integer_column"):
            bind = [f"php_engine::jit::abi::{name}", "abi.rs", 1]
            info = native_info([bind], [])
            self.assertEqual((info["work"], info["detail"]), ("arrays", "row-column"))

    def test_native_precedence(self):
        caller = ["<php_engine::array::ArrayBody>::find", "array.rs", 12]
        for name, work in [
            ("_xzm_xzone_malloc_tiny", "memory"),
            ("<php_engine::kernel::rc::KernelRc<T>>::strong_count", "ownership"),
            ("<php_engine::zval::Zval>::deref", "ownership"),
            ("core::ptr::drop_glue::<php_engine::zval::Zval>", "ownership"),
            ("php_engine::vm::gc::possible_array_roots", "gc"),
            ("php_engine::jit::abi::jit_frameless_materialize", "slow"),
            ("<php_engine::vm::Vm>::try_fast_do_fcall_user", "calls"),
            ("php_engine::jit::abi::jit_type_check_slow", "types"),
            ("php_engine::jit::method_jit::compile_method", "compiler"),
        ]:
            self.assertEqual(native_info([[name, "", 0], caller], [])["work"], work, name)
        for name in ("<T as core::ops::deref::Deref>::deref",
                     "core::ptr::read::<php_engine::array::Key>",
                     "alloc::vec::Vec::<php_engine::array::Key>"):
            info = native_info([[name, "", 0], caller], [])
            self.assertEqual((info["work"], info["evidence"]), ("arrays", "inline-context"))


class Formats(unittest.TestCase):
    def test_perf_periods_and_unmapped(self):
        values = record.perf_samples(" 9 30 64 [unknown] ([unknown])\n"
                                     " 9 47 40 free (/lib/a b)\n 9 53 40 free (/lib/a b)")
        data = json.loads(json.dumps(capture(**values)))
        self.assertEqual(aggregate(data, ["work"], []), (130, {("calls",): 30, ("memory",): 100}))
        for text in ("", "9 1 64 f (a)\n8 1 64 f (a)", "PERF_RECORD_LOST 5", "9 0 64 f (a)"):
            with self.assertRaises(ValueError):
                record.perf_samples(text)

    def test_mac_aslr_and_deduplication(self):
        stream = io.StringIO("9 0x1000 4 500 750\n1004\t1000\tmain\tf\n1004\t1000\tmain\tf\n"
                             "2000\t2000\tlib\tfree\n64\t0\t\t\n")
        with patch("record.subprocess.check_output", return_value='[[["f","f.rs",4]]]') as symbolizer:
            data = record.mac_samples(stream, "bin", 9)
        self.assertEqual(json.loads(symbolizer.call_args.kwargs["input"]), [4])
        self.assertEqual((data["cycles"], data["instructions"]), (500, 750))
        self.assertEqual(data["native"][8192][0][0], "free")
        self.assertEqual(len(data["samples"]), 4)
        self.assertNotIn(100, data["native"])

    def test_mac_overflow_and_wrong_pid(self):
        for header in ("", "9 1000 65537 0 0", "8 1000 1 0 0"):
            with self.assertRaises(ValueError):
                record.mac_samples(io.StringIO(header), "bin", 9)

    def test_map_diagnostics_preserved(self):
        maps, errors = record.split_maps('warning\nPHPRS_JIT_MAP {"pid":9}\nerror')
        self.assertEqual((maps, errors), ([{"pid": 9}], "warning\nerror"))


if __name__ == "__main__":
    unittest.main()
