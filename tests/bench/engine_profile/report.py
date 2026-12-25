#!/usr/bin/env python3
"""Reclassify a saved profile. Each sampled PC has exactly one exclusive charge."""
import argparse
import bisect
import collections
import json
from pathlib import Path
import re

FIELDS = ("work", "layer", "tier", "region", "detail", "function", "opcode", "site",
          "symbol", "source", "evidence", "pc")
REGIONS = {
    "entry": "calls", "return": "calls", "cleanup": "calls", "unwind": "slow",
    "dispatch": "dispatch", "retain": "ownership", "release": "ownership",
    "slow": "slow", "load": "ownership", "store": "ownership",
    "tag": "types", "guard": "types",
}


class CodeIndex:
    """Map half-open native intervals. Reject address reuse without a timeline."""
    def __init__(self, maps, pid):
        self.blocks = sorted(maps, key=lambda m: m["base"])
        self.bases = []
        end = 0
        for block in self.blocks:
            base, size = block["base"], block["size"]
            if block["pid"] != pid or base < end or size <= 0:
                raise ValueError("ambiguous JIT address ranges or process identity")
            end = base + size
            self.bases.append(base)
            last = 0
            for offset, _, ip in block["regions"]:
                # A recovery IP can point just beyond the last opcode.
                if not last <= offset <= size or (ip is not None and not 0 <= ip <= len(block["ops"])):
                    raise ValueError("invalid JIT region")
                last = offset
            for start, stop, _ in block["spans"]:
                if not 0 <= start <= stop <= size:
                    raise ValueError("invalid JIT subrange")

    def lookup(self, pc):
        idx = bisect.bisect_right(self.bases, pc) - 1
        if idx < 0:
            return None
        block = self.blocks[idx]
        offset = pc - block["base"]
        if offset >= block["size"]:
            return None
        marks = block["regions"]
        pos = bisect.bisect_right(marks, offset, key=lambda r: r[0]) - 1
        _, region, ip = marks[pos] if pos >= 0 else (0, "entry", None)
        opcode, line = "-", block["line"]
        if ip is not None and ip < len(block["ops"]):
            opcode, line = block["ops"][ip]
        # Outer semantic scopes close last, e.g. a tag load inside a guard.
        detail = next((kind for start, stop, kind in reversed(block["spans"])
                       if start <= offset < stop), region)
        work = REGIONS.get(detail)
        evidence = "jit-range"
        if work is None:
            evidence = "opcode-context"
            if opcode.startswith(("FetchDim", "AssignDim", "FeReset", "FeFetch", "FeFree", "AddArray", "InitArray",
                                  "UnsetDim", "ArrayKey", "Count", "IssetIsEmptyDim")):
                work = "arrays"
            elif opcode.startswith(("InitFcall", "InitNsFcall", "InitMethod", "InitDynamic",
                                    "InitStaticMethod", "DoFcall", "Send", "Recv", "Return")):
                work = "calls"
            elif opcode.startswith(("TypeCheck", "Cast", "Verify", "InstanceOf")):
                work = "types"
            else:
                work = "generated"
                evidence = "jit-body"
        return dict(work=work, layer="jit", tier=block["tier"], region=region, detail=detail,
                    function=block["name"], opcode=opcode,
                    site=f'{block["file"]}:{line}', evidence=evidence)


# Prefer the innermost identifiable operation. A caller is context, never
# another charge. Keep broad interpreter bodies separate from dispatch sites.
NATIVE_RULES = [
    ("other", "profiler", r"::jit::profile::"),
    ("gc", "collector", r"::vm::gc::|::gc_collect|::possible_root|::note_possible_root"),
    ("slow", "recovery", r"jit_exec_op_slow|jit_frameless_materialize|::exec_single_op_for_jit|::dispatch_try_catch_finally"),
    ("memory", "free", r"(?:^|::)_*(?:free|dealloc|free_rc_inner|note_free|deallocate|drop_heap)(?:$|_)|xzm_.*free$"),
    ("memory", "allocate", r"(?:^|::)_*(?:malloc|calloc|realloc|alloc|allocate|grow_for|note_alloc|refill_bin)(?:$|_)|xzm_.*malloc"),
    ("memory", "heap", r"php_engine::(?:heap_allocation|request_heap)::|::mem::(?:demand|charge|HeapAccounting|release_header)|::kernel::heap::"),
    ("ownership", "transfer", r"::vm::execute::(?:write_slot_fast|store_temporary|store_truth)$"),
    ("ownership", "owner-check", r"::vm::execute::(?:can_release_slot|slot_has_no_owner|slot_is_safe_overwrite)$"),
    ("ownership", "reset", r"::kernel::vec::reset_slot_owners"),
    ("ownership", "refcount", r"::kernel::rc::|::(?:strong_count|weak_count|refcount|drop_last)$|jit_zval_(?:clone|drop)"),
    ("ownership", "copy", r"(?:^|::)_*(?:memcpy|memmove|platform_memmove|copy_nonoverlapping|clone|clone_from)$|::Zval>::(?:deref|unref)$"),
    ("ownership", "drop", r"::(?:drop_in_place|drop_glue)::<php_engine::(?:zval|object|array|kernel)::|^<php_engine::(?:zval|object|kernel::string)::.*::drop$"),
    ("arrays", "row-filter", r"::(?:vm::calls_fast::filter::|filter_row_prefix$)"),
    ("arrays", "split-first", r"::(?:jit::abi::jit_split_first|vm::calls_fast::split::evaluate)$"),
    ("arrays", "guarded-read", r"::jit::abi::jit_guarded_dim$"),
    ("arrays", "row-column", r"::jit::abi::(?:jit_bind_row_column|integer_column)$"),
    ("arrays", "row-bind", r"::jit::abi::jit_bind_packed_row$"),
    ("arrays", "hash", r"^<?(?:hashbrown::|std::collections::hash::)"),
    ("arrays", "table", r"^<*php_engine::array(?:::|_)|::(?:array_key_exists_fast|query_plain_dimension|DimensionRead>::|jit_(?:array_|fe_|fetch_dim|assign_dim|unset_dim|isset_dim|init_array|packed_))"),
    ("types", "type", r"::(?:typecheck|types|coerce)::|::(?:type_check|verify_type|check_type|coerce_|to_zstr|to_long|is_numeric_string|jit_(?:type_check|cast_|instanceof))"),
    ("calls", "generator-frame", r"^<?php_engine::vm::Vm>?::(?:lift_frame|lift_parent|unlift_frames|park_yield|lift_delegated_callers|with_delegated_callers)(?:$|::)"),
    ("calls", "generator-resume", r"^<?php_engine::vm::Vm>?::(?:gen_resume(?:_inner)?|resume_parked_(?:prefix|leaf)|gen_fetch_parked(?:_inner)?|gen_next_and_current|promote_delegate|execute_generator|yield_from_direct_leaf)(?:$|::)"),
    ("calls", "frameless", r"^<?php_engine::jit::OpArrayJit>?::(?:try_call_pending|can_enter_frameless|run_frameless|enter_frameless)$"),
    ("calls", "frame", r"::(?:Frame|FrameStack|VmStackHeader|SlotPool)>::|::kernel::stack::|::(?:jit_reset_frameless_slots|jit_prepare_|pop_or_recycle_frame|recycle_frame_storage|push_frame|prepare_call)"),
    ("calls", "call", r"::vm::calls(?:_fast)?::|::(?:op_do_fcall|do_call|invoke_call|try_method_jit|try_frameless|try_call_frameless|try_fast_do_fcall|call_user_func|push_arg|find_function|deliver_return)"),
    ("other", "string", r"^_*(?:platform_)?(?:memcmp|memchr)$|::(?:kernel::string|builtins::string)::|::ZStr>::|::jit_(?:strspn|strpos|explode|strtr)"),
    ("other", "builtin", r"::(?:jit_eval_fast_builtin|eval_other_builtin|eval_fast_fused_builtin)$"),
    ("other", "interpreter", r"::Vm>::(?:run_ops|dispatch)$"),
    ("compiler", "compile", r"^<?php_engine::jit::(?:method_jit|loop_jit|func_jit|asm_arm64|asm_x86_64|memory)::"),
]
NATIVE_RULES = [(work, detail, re.compile(pattern)) for work, detail, pattern in NATIVE_RULES]


def native_info(frames, dispatch):
    symbol = frames[0][0]
    for depth, (name, path, line) in enumerate(frames):
        source = f"{path}:{line}"
        info = dict(layer="native", symbol=symbol, source=source, function=name,
                    evidence="inline-context" if depth else "symbol")
        if path.endswith("/vm/execute.rs") and line in dispatch and re.search(r"::(run_ops|dispatch)\b", name):
            return dict(info, work="dispatch", detail="opcode", evidence="source-line")
        if name.startswith(("core::ptr::write::<php_engine::zval::Zval>",
                            "core::ptr::read::<php_engine::zval::Zval>",
                            "core::mem::replace::<php_engine::zval::Zval>")):
            return dict(info, work="ownership", detail="transfer")
        # Rust generic arguments can mention unrelated functions and types.
        # Keep the receiver and method, stripping turbofish specializations.
        owner = re.sub(r"::h[0-9a-f]{16}$", "", name)
        if not owner.startswith(("core::ptr::drop_glue::", "core::ptr::drop_in_place::")):
            owner = owner.split("::<", 1)[0]
            if owner.startswith("<") and ">::" in owner:
                receiver, method = owner.rsplit(">::", 1)
                receiver = receiver.lstrip("<").split("<", 1)[0].split(" as ", 1)[0]
                owner = f"<{receiver}>::{method}"
        for work, detail, pattern in NATIVE_RULES:
            if pattern.search(owner):
                return dict(info, work=work, detail=detail)
        # Inherent methods may be demangled as Vm::method without a module.
        if path.endswith(("/vm/calls.rs", "/vm/calls_fast.rs")):
            return dict(info, work="calls", detail="call", evidence="source-context")
        if path.endswith("/vm/gc.rs"):
            return dict(info, work="gc", detail="collector", evidence="source-context")
    return dict(layer="native", work="other", detail="unclassified", symbol=symbol,
                function=symbol, source=f"{frames[0][1]}:{frames[0][2]}", evidence="unknown")


def pc_weights(data):
    if data["version"] != 1 or data["unit"] not in ("cpu_ticks", "user_cycle_period"):
        raise ValueError("unsupported sample format")
    totals = collections.Counter()
    for pc, weight in data["samples"]:
        if not isinstance(weight, int) or weight <= 0 or (data["unit"] == "cpu_ticks" and weight != 1):
            raise ValueError("invalid sample weight")
        totals[pc] += weight
    if not totals:
        raise ValueError("empty profile")
    return totals


def sampling_stats(data):
    """Measure concentration before filtering, within one process address space."""
    weights = pc_weights(data)
    total = sum(weights.values())
    peaks = [n for _, n in weights.most_common(2)]
    stats = dict(pid=data["pid"], samples=len(data["samples"]), unique_pcs=len(weights),
                 top_pc_share=peaks[0] / total, top_two_pc_share=sum(peaks) / total)
    if data["unit"] == "cpu_ticks" and data.get("cycles", 0) > 0:
        stats["ticks_per_billion_cycles"] = total * 1e9 / data["cycles"]
    return stats


def rows(data):
    weights = pc_weights(data)
    index = CodeIndex(data["maps"], data["pid"])
    for pc, weight in weights.items():
        info = index.lookup(pc)
        frames = data["native"].get(str(pc))
        if info is None:
            info = (native_info(frames, data.get("dispatch_lines", [])) if frames else
                    dict(work="other", layer="unknown", detail="unmapped", evidence="unknown"))
        yield {**dict.fromkeys(FIELDS, "-"), **info, "pc": hex(pc)}, weight


def aggregate(data, fields, filters, evidence=None):
    totals = collections.Counter()
    denominator = 0
    for row, weight in rows(data):
        denominator += weight
        if all(row[k] == v for k, v in filters):
            totals[tuple(row[k] for k in fields)] += weight
            if evidence is not None:
                evidence[row["evidence"]] += weight
    return denominator, totals


def combine(captures, fields, filters, evidence=None):
    # Resolve each process separately before pooling. A PC has no identity
    # across processes, even when two runs happen to load at the same base.
    if len(captures) > 1 and ("pc" in fields or any(k == "pc" for k, _ in filters)):
        raise ValueError("select a single capture for PC queries")
    total, buckets = 0, collections.Counter()
    for data in captures:
        for key in ("unit", "workload", "sha256", "platform", "jit", "iterations", "warm", "check"):
            if data[key] != captures[0][key]:
                raise ValueError(f"inconsistent captures: {key}")
        count, groups = aggregate(data, fields, filters, evidence)
        total += count
        buckets.update(groups)
    return total, buckets


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", nargs="+", type=Path)
    parser.add_argument("--group", default="work", help=", ".join(FIELDS))
    parser.add_argument("--where", action="append", default=[], metavar="FIELD=VALUE")
    parser.add_argument("--limit", type=int, default=30)
    parser.add_argument("--sampling", action="store_true",
                        help="show unfiltered PC concentration and tick density for each run")
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()
    if len(set(p.resolve() for p in args.capture)) != len(args.capture):
        parser.error("duplicate capture")
    captures = [json.loads(p.read_text()) for p in args.capture]
    data = captures[0]
    fields = args.group.split(",")
    filters = [s.split("=", 1) for s in args.where]
    if (any(f not in FIELDS for f in fields) or len(set(fields)) != len(fields)
            or any(len(pair) != 2 or pair[0] not in FIELDS for pair in filters) or args.limit < 1):
        parser.error("invalid fields, filters or limit")
    evidence = collections.Counter()
    total, buckets = combine(captures, fields, filters, evidence)
    matched = sum(buckets.values())
    result = [{**dict(zip(fields, key)), "weight": n, "share": n / total}
              for key, n in buckets.most_common()]
    counters = {k: sum(d[k] for d in captures) for k in ("cycles", "instructions")
                if all(k in d for d in captures)}
    sampling = [sampling_stats(d) for d in captures] if args.sampling else []
    if args.json:
        report = dict(unit=data["unit"], runs=len(captures), total=total, matched=matched,
                      process=counters, evidence=evidence, rows=result)
        if sampling:
            report["sampling"] = sampling
        print(json.dumps(report))
        return
    print(data["workload"], len(captures), "runs", data["unit"], f"{matched}/{total}", f"{matched / total:.2%} of all")
    if counters:
        print("Process totals", *(f"{key}={value}" for key, value in counters.items()))
    for stats in sampling:
        density = stats.get("ticks_per_billion_cycles")
        print(f"Sampling pid={stats['pid']} samples={stats['samples']} unique_pcs={stats['unique_pcs']}"
              f" top_pc={stats['top_pc_share']:.2%} top_two_pcs={stats['top_two_pc_share']:.2%}"
              + (f" ticks_per_billion_cycles={density:.2f}" if density is not None else ""))
    print("Evidence (% of all)", *(f"{k}={n / total:.2%}" for k, n in evidence.most_common()))
    print("   weight    share ", *fields, sep="  ")
    for row in result[:args.limit]:
        print(f'{row["weight"]:9d}  {row["share"]:7.2%}  ', "  ".join(row[f] for f in fields))
    if len(result) > args.limit:
        print(f"{len(result) - args.limit} more groups, use --json for all rows")


if __name__ == "__main__":
    main()
