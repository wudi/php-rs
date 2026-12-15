//! Lazy PHP userland API (`phprs_runtime_metrics*`).
//!
//! Functions are materialized on demand in `Vm::find_function` so
//! `get_defined_functions()` stays 100% byte-identical to reference PHP 8.5.

#![forbid(unsafe_code)]

use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::constexpr::CExpr;
use crate::func::{BuiltinFn, Func, FuncBody, FuncRef, ParamInfo, acc};
use crate::types::{TypeDecl, mask};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::{MetricKind, MetricUnit, MetricValue};

pub fn is_metrics_fn(lcname: &[u8]) -> bool {
    matches!(
        lcname,
        b"phprs_runtime_metrics"
            | b"phprs_runtime_metrics_describe"
            | b"phprs_runtime_metrics_prometheus"
    )
}

fn param(name: &str, type_mask: u32, default: Option<CExpr>) -> ParamInfo {
    let mut p = ParamInfo::new(name);
    if type_mask != 0 {
        p.ty = Some(TypeDecl::simple(type_mask));
    }
    p.default = default;
    p
}

fn build_func(name: &str, handler: BuiltinFn, params: Vec<ParamInfo>, ret_mask: u32) -> FuncRef {
    let required = params.iter().take_while(|p| p.default.is_none()).count() as u32;
    FuncRef::new(Func {
        name: ZStr::from(name),
        flags: acc::PUBLIC,
        scope: None,
        params,
        required,
        ret_type: Some(TypeDecl::simple(ret_mask)),
        body: FuncBody::Builtin(handler),
        attrs: Vec::new(),
        doc: None,
        line_start: 0,
        line_end: 0,
        trait_scope: None,
        hook: None,
        statics: Default::default(),
    })
}

pub fn make_metrics_func(lcname: &[u8]) -> Option<FuncRef> {
    match lcname {
        b"phprs_runtime_metrics" => Some(build_func(
            "phprs_runtime_metrics",
            fn_runtime_metrics,
            vec![param(
                "prefix",
                mask::STRING | mask::NULL,
                Some(CExpr::Lit(Zval::Null)),
            )],
            mask::ARRAY,
        )),
        b"phprs_runtime_metrics_describe" => Some(build_func(
            "phprs_runtime_metrics_describe",
            fn_runtime_metrics_describe,
            vec![param(
                "prefix",
                mask::STRING | mask::NULL,
                Some(CExpr::Lit(Zval::Null)),
            )],
            mask::ARRAY,
        )),
        b"phprs_runtime_metrics_prometheus" => Some(build_func(
            "phprs_runtime_metrics_prometheus",
            fn_runtime_metrics_prometheus,
            vec![],
            mask::STRING,
        )),
        _ => None,
    }
}

fn optional_prefix(args: &CallArgs) -> Option<String> {
    match args.get(0).as_deref() {
        Some(Zval::Str(s)) => Some(String::from_utf8_lossy(s.as_bytes()).into_owned()),
        _ => None,
    }
}

fn fn_runtime_metrics(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let prefix = optional_prefix(args);
    let snap = super::snapshot();
    let mut out = ZArray::new();
    for sample in snap.samples() {
        if let Some(ref p) = prefix
            && !sample.desc.name.starts_with(p.as_str())
        {
            continue;
        }
        let val = match sample.value {
            MetricValue::Uint64(v) => Zval::Long(v.min(i64::MAX as u64) as i64),
            MetricValue::Float64(v) => Zval::Double(v),
            MetricValue::Histogram(h) => {
                let mut h_arr = ZArray::new();
                h_arr.set(
                    Key::Str(ZStr::from("count")),
                    Zval::Long(h.count.min(i64::MAX as u64) as i64),
                );
                h_arr.set(Key::Str(ZStr::from("sum")), Zval::Double(h.sum_seconds));
                let mut buckets = ZArray::new();
                let mut cum = 0u64;
                for (label, count) in h.bucket_labels.iter().zip(h.bucket_counts.iter()) {
                    cum = cum.saturating_add(*count);
                    buckets.set(
                        Key::Str(ZStr::from(*label)),
                        Zval::Long(cum.min(i64::MAX as u64) as i64),
                    );
                }
                buckets.set(
                    Key::Str(ZStr::from("+Inf")),
                    Zval::Long(h.count.min(i64::MAX as u64) as i64),
                );
                h_arr.set(Key::Str(ZStr::from("buckets")), Zval::arr(buckets));
                Zval::arr(h_arr)
            }
        };
        out.set(Key::Str(ZStr::from(sample.desc.name)), val);
    }
    Zval::arr(out)
}

fn fn_runtime_metrics_describe(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let prefix = optional_prefix(args);
    let mut out = ZArray::new();
    for desc in super::descriptions() {
        if let Some(ref p) = prefix
            && !desc.name.starts_with(p.as_str())
        {
            continue;
        }
        let mut entry = ZArray::new();
        entry.set(Key::Str(ZStr::from("name")), Zval::str(desc.name));
        entry.set(
            Key::Str(ZStr::from("prometheus_name")),
            Zval::str(desc.prometheus_name),
        );
        entry.set(Key::Str(ZStr::from("help")), Zval::str(desc.help));
        let kind_str = match desc.kind {
            MetricKind::Counter => "counter",
            MetricKind::Gauge => "gauge",
            MetricKind::Histogram => "histogram",
        };
        let unit_str = match desc.unit {
            MetricUnit::Count => "count",
            MetricUnit::Bytes => "bytes",
            MetricUnit::Seconds => "seconds",
            MetricUnit::Ratio => "ratio",
        };
        entry.set(Key::Str(ZStr::from("kind")), Zval::str(kind_str));
        entry.set(Key::Str(ZStr::from("unit")), Zval::str(unit_str));
        entry.set(
            Key::Str(ZStr::from("cumulative")),
            Zval::Bool(desc.cumulative),
        );
        out.set(Key::Str(ZStr::from(desc.name)), Zval::arr(entry));
    }
    Zval::arr(out)
}

fn fn_runtime_metrics_prometheus(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::str(super::snapshot().to_prometheus())
}
