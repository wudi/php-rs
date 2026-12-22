//! Super Preload: Pre-Linked Runtime Snapshots (`PreloadSnapshot`).
//!
//! Executes a preload script once per worker thread (or CLI process), captures
//! the resulting pre-linked user `ClassEntry` graph (inheritance chains, trait
//! compositions, methods, property slots, magic methods, immutable constants),
//! user `Func`s, immutable global constants, and `require_once` include set,
//! then hydrates every subsequent request's `Vm` in microseconds without
//! re-parsing, re-compiling, or re-linking any preloaded file.
//!
//! # Per-request isolation guarantees
//!
//! Sharing pre-linked metadata across requests MUST NEVER leak request-scoped
//! mutable state. Every hydration guarantees:
//! - Fresh `ClassEntry::statics` cells (preserving parent/child cell sharing
//!   topology via `static_sources`, with `statics_ready = false`).
//! - Fresh `ClassEntry::enum_cases` (`backed_ok = false`).
//! - Fresh `Func::statics` cells for any user function/method/hook whose
//!   `OpArray::statics` is non-empty (preserving inherited method static sharing
//!   via per-hydrate pointer remapping).
//! - Fresh `ClassConst` cells for unevaluated or non-immutable constants (e.g.
//!   enum cases or object-valued constants), while sharing already-evaluated
//!   pure-scalar/pure-array constants directly via `Rc::clone`.
//! - Restoration of any `CExpr::Lit` defaults that `init_class_defaults` may
//!   consume via `.take()` on classes whose defaults were not pre-materialized.
//! - Clearing dirty runtime caches so member and function lookups never leak
//!   across requests.
//! - Symmetric `crate::mem::pause()` around snapshot allocation and drop so
//!   PHP `memory_get_usage()` and `memory_limit` accounting stay exact.

#![forbid(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Instant;

use crate::array::FastIndexMap as IndexMap;

use crate::class::{ClassConst, ClassEntry, ClassEntryData, ClassId, Magic, PropInfo, PropInfoRef};

/// Request-owned mutable function instances; shared code never owns their state.
pub(crate) struct RequestState {
    functions: HashMap<*const Func, FuncRef>,
    op_arrays: Vec<OpArrayRef>,
}

impl RequestState {
    pub(crate) fn declared_function(&self, function: FuncRef) -> FuncRef {
        self.functions
            .get(&function.as_ptr())
            .cloned()
            .unwrap_or(function)
    }
}

impl Drop for RequestState {
    fn drop(&mut self) {
        // Retire cached request targets before their VM/class arena disappears.
        for ops in &self.op_arrays {
            ops.clear_runtime_caches();
        }
    }
}

#[cfg(test)]
mod ownership_tests {
    use super::*;

    #[test]
    fn shared_code_clears_runtime_caches_before_vm_retirement() {
        use crate::opcode::{Op, Opcode, Operand};

        let _request = crate::RequestGuard::begin();
        let mut vm = Vm::new();
        let function = FuncRef::new((*vm.dummy_func()).clone());
        let weak = function.downgrade();
        let mut ops = OpArray {
            fn_cache: RefCell::new(vec![Some(function.downgrade())]),
            dynamic_call_fallback: RefCell::new(vec![Some(function.downgrade())]),
            ..OpArray::default()
        };
        ops.fn_cache_dirty.set(true);
        ops.ops.push(Op::new(
            Opcode::InitMethodCall,
            Operand::Cv(0),
            Operand::Const(0),
            Operand::Unused,
            1,
        ));
        ops.ops.push(Op::new(
            Opcode::FetchObjR,
            Operand::Cv(0),
            Operand::Const(0),
            Operand::Tmp(1),
            1,
        ));
        ops.ops.push(Op::new(
            Opcode::FetchClassConstant,
            Operand::Unused,
            Operand::Const(0),
            Operand::Tmp(1),
            1,
        ));
        ops.literals.push(Zval::Str(ZStr::from_slice(b"method")));
        let ops = OpArrayRef::new(ops);
        ops.method_cache.insert(1, 0, 0);
        ops.class_constant_cache.insert(1, 0, 0);
        ops.property_cache.insert(1, 0, Some(0), 0);
        ops.property_cache.insert(1, 1, None, 1);
        vm.preload_request = Some({
            let _metadata = crate::mem::pause();
            Box::new(RequestState {
                functions: HashMap::new(),
                op_arrays: vec![ops.clone()],
            })
        });
        assert!(ops.cached_function(0).is_some());
        assert_eq!(ops.method_cache.get(1, 0), Some(0));
        assert_eq!(ops.class_constant_cache.get(1, 0), Some(0));
        assert_eq!(ops.property_cache.get(1, 0, Some(0)), Some(0));
        assert_eq!(ops.property_cache.get(1, 1, None), Some(1));
        drop(vm);
        assert!(ops.cached_function(0).is_none());
        drop(function);
        assert!(weak.upgrade().is_none());
        assert!(ops.dynamic_call_fallback.borrow().is_empty());
        assert!(!ops.method_cache.is_dirty());
        assert_eq!(ops.class_constant_cache.get(1, 0), None);
        assert!(!ops.property_cache.is_dirty());
        assert_eq!(ops.property_cache.get(1, 0, Some(0)), None);
        assert_eq!(ops.property_cache.get(1, 1, None), None);
    }
}
use crate::constexpr::CExpr;
use crate::func::{Func, FuncRef};
use crate::opcode::{OpArray, OpArrayRef};
use crate::vm::{Constant, Vm};
use crate::zval::{ZStr, Zval};

/// Summary metrics for a captured or hydrated preload snapshot.
#[derive(Clone, Debug, Default)]
pub struct PreloadStats {
    pub script_path: String,
    pub classes: usize,
    pub builtin_classes: usize,
    pub class_aliases: usize,
    pub functions: usize,
    pub constants: usize,
    pub included_files: usize,
    pub capture_us: u64,
    pub last_hydrate_us: u64,
}

#[allow(
    clippy::large_enum_variant,
    reason = "The preload snapshot stores class data directly in its class list"
)]
enum PreloadClassItem {
    /// A builtin class lazily linked into the class arena during preload.
    Builtin { expected_id: ClassId, lcname: ZStr },
    /// A pre-linked user class/interface/trait/enum.
    User(PreloadedUserClass),
}

enum PreloadClassConst {
    /// Already evaluated to a pure-immutable scalar/array: safe to share `Rc`.
    Shared(Rc<ClassConst>),
    /// Unevaluated or holds a non-immutable value (object/enum): clone fresh cell.
    Template(Rc<ClassConst>),
}

enum PreloadConstsTable {
    /// Fast path: every class constant is already evaluated and pure-immutable,
    /// so hydration clones the `IndexMap` directly with zero re-hashing.
    AllShared(IndexMap<ZStr, Rc<ClassConst>>),
    /// Mixed path: at least one constant needs a fresh per-request cell.
    Mixed(IndexMap<ZStr, PreloadClassConst>),
}

struct PreloadedUserClass {
    expected_id: ClassId,
    name: ZStr,
    lcname: ZStr,
    flags: u32,
    parent_id: Option<ClassId>,
    pending_parent: Option<ZStr>,
    interface_ids: Vec<ClassId>,
    extra_interface_names: Vec<ZStr>,
    trait_ids: Vec<ClassId>,
    trait_aliases: Vec<(ZStr, ZStr)>,
    consts: PreloadConstsTable,
    props: IndexMap<ZStr, PropInfoRef>,
    slots: Vec<PropInfoRef>,
    has_hook_statics: bool,
    has_method_statics: bool,
    /// Saved `CExpr::Lit` defaults for own `PropInfo`s when `defaults` wasn't
    /// pre-materialized, so `init_class_defaults`'s `.take()` can be restored
    /// on subsequent requests.
    saved_lit_defaults: Vec<(PropInfoRef, CExpr)>,
    /// Pre-materialized immutable defaults table (only when `defaults_ready`
    /// was already true and every value is pure-immutable).
    defaults: Option<Vec<Zval>>,
    /// Per static slot: `Some(parent_idx)` if shared with `parent.statics[parent_idx]`,
    /// or `None` if this class owns a fresh static cell.
    static_sources: Vec<Option<usize>>,
    methods: IndexMap<ZStr, FuncRef>,
    magic: Magic,
    enum_backing: u32,
    attrs: Vec<crate::func::AttrDecl>,
    doc: Option<ZStr>,
    filename: Option<ZStr>,
    line_start: u32,
    line_end: u32,
    has_internal_handlers: bool,
    /// When `Some`, this class has zero per-request mutable state (no statics,
    /// not an enum, immutable defaults/consts, no method/hook statics, and all
    /// ancestor/interface/trait dependencies are also shareable) — hydration
    /// reduces to a single `Rc::clone`!
    shared_ce: Option<Rc<ClassEntry>>,
}

struct PreloadInner {
    base_class_id: ClassId,
    /// Every class arena entry from `base_class_id` onward, in exact `ClassId` order.
    classes: Vec<PreloadClassItem>,
    /// Precomputed topological hydration order of user class indices in `classes`
    /// (parents, interfaces, and traits always appear before subclasses).
    topo_order: Vec<usize>,
    /// True iff any preloaded class method, hook, or function declares `static` vars.
    any_func_statics: bool,
    /// `vm.class_order` entries added during preload: `(lcname, target_class_id)`.
    /// Preserves both canonical names and `class_alias()` entries in declaration order.
    class_entries: Vec<(ZStr, ClassId)>,
    /// User functions added during preload: `(lcname, func)`.
    functions: Vec<(ZStr, FuncRef)>,
    /// Pure-immutable user constants added during preload: `(key, constant)`.
    constants: Vec<(ZStr, Constant)>,
    /// Pre-included file paths in declaration order (so `require_once` skips them).
    included: Vec<ZStr>,
    /// `SymbolIndex` `FileId`s loaded during preload (state == 2).
    loaded_index_files: Vec<usize>,
    /// Whether `SymbolIndex` eager files already executed during preload.
    index_eager_done: bool,
    /// Flat list of all user `OpArray`s reachable from preloaded classes/functions
    /// (including nested lambdas), used to reset dirty runtime caches on hydrate.
    op_arrays: Vec<OpArrayRef>,
}

/// Thread-local pre-linked runtime snapshot.
///
/// `!Send` by design (holds `FuncRef`, `OpArrayRef`, `ZStr`, `Zval`), matching
/// `Vm`'s thread-per-worker architecture. Wrap creation and drop in `mem::pause()`
/// so snapshot bookkeeping never perturbs request PHP heap counters.
pub struct PreloadSnapshot {
    inner: Option<Box<PreloadInner>>,
    stats: PreloadStats,
}

impl Drop for PreloadSnapshot {
    fn drop(&mut self) {
        let _pause = crate::mem::pause();
        self.inner.take();
    }
}

impl PreloadSnapshot {
    pub fn stats(&self) -> &PreloadStats {
        &self.stats
    }

    pub fn is_empty(&self) -> bool {
        self.stats.classes == 0
            && self.stats.functions == 0
            && self.stats.constants == 0
            && self.stats.included_files == 0
    }
}

/// True iff `v` contains no request-scoped mutable/arena-bound state
/// (`Obj`, `Ref`, `Resource`). `ZArray` is copy-on-write so pure scalar/array
/// trees are safe to share across requests.
fn is_pure_immutable(v: &Zval) -> bool {
    is_pure_immutable_depth(v, 0)
}

fn is_pure_immutable_depth(v: &Zval, depth: usize) -> bool {
    if depth > 64 {
        return false;
    }
    match v {
        Zval::Undef
        | Zval::Null
        | Zval::Bool(_)
        | Zval::Long(_)
        | Zval::Double(_)
        | Zval::Str(_) => true,
        Zval::Arr(a) => a
            .iter()
            .all(|(_, elem)| is_pure_immutable_depth(&elem, depth + 1)),
        Zval::Obj(_) | Zval::Ref(_) | Zval::Resource(_) | Zval::Indirect(_) => false,
    }
}

#[inline]
fn func_has_statics(f: &Func) -> bool {
    f.op_array().is_some_and(|oa| !oa.statics.is_empty())
}

fn collect_op_arrays_from_func(
    f: &Func,
    seen: &mut HashSet<*const OpArray>,
    out: &mut Vec<OpArrayRef>,
) {
    if let Some(oa) = f.op_array() {
        collect_op_arrays(oa, seen, out);
    }
}

fn collect_op_arrays(
    oa: &OpArrayRef,
    seen: &mut HashSet<*const OpArray>,
    out: &mut Vec<OpArrayRef>,
) {
    let ptr = oa.as_ptr();
    if !seen.insert(ptr) {
        return;
    }
    out.push(oa.clone());
    for nested in &oa.funcs {
        collect_op_arrays_from_func(nested, seen, out);
    }
    for class in &oa.classes {
        for method in &class.methods {
            collect_op_arrays_from_func(method, seen, out);
        }
        for property in &class.props {
            for hook in property.hooks.iter().flatten() {
                collect_op_arrays_from_func(hook, seen, out);
            }
        }
    }
}

/// Remap a `Func` if it has `static` variables, preserving shared identity
/// (`Rc::ptr_eq`) for inherited methods within the same request while ensuring
/// a fresh static table per request.
fn hydrate_func(f: &FuncRef, remap: &mut HashMap<*const Func, FuncRef>) -> FuncRef {
    if !func_has_statics(f) {
        return f.clone();
    }
    let key = f.as_ptr();
    if let Some(existing) = remap.get(&key) {
        return existing.clone();
    }
    let mut cloned = (**f).clone();
    cloned.statics = Default::default();
    let fresh = FuncRef::new(cloned);
    remap.insert(key, fresh.clone());
    fresh
}

fn hydrate_magic(m: &Magic, remap: &mut HashMap<*const Func, FuncRef>) -> Magic {
    let mut map_opt = |opt: &Option<FuncRef>| opt.as_ref().map(|f| hydrate_func(f, remap));
    Magic {
        ctor: map_opt(&m.ctor),
        dtor: map_opt(&m.dtor),
        clone: map_opt(&m.clone),
        get: map_opt(&m.get),
        set: map_opt(&m.set),
        isset: map_opt(&m.isset),
        unset: map_opt(&m.unset),
        call: map_opt(&m.call),
        callstatic: map_opt(&m.callstatic),
        tostring: map_opt(&m.tostring),
        invoke: map_opt(&m.invoke),
        debug_info: map_opt(&m.debug_info),
        serialize: map_opt(&m.serialize),
        unserialize: map_opt(&m.unserialize),
    }
}

/// Baseline markers captured right before executing a preload script.
#[derive(Clone, Debug)]
pub struct PreloadBaseline {
    pub base_class_id: usize,
    pub base_class_order: usize,
    pub base_user_funcs: usize,
    pub base_const_order: usize,
    pub base_included: usize,
}

impl Vm<'_> {
    /// Record pre-script table watermarks so `capture_preload_snapshot` knows
    /// exactly which declarations the preload script introduced.
    pub fn preload_baseline(&self) -> PreloadBaseline {
        PreloadBaseline {
            base_class_id: crate::class::class_count(),
            base_class_order: self.class_order.len(),
            base_user_funcs: self.user_function_order.len(),
            base_const_order: self.constant_order.len(),
            base_included: self.included_order.len(),
        }
    }

    /// Execute `path` inside this bootstrap `Vm` and capture a `PreloadSnapshot`
    /// of all classes, functions, pure-immutable constants, and included paths
    /// it introduced.
    pub fn capture_preload_from_file(&mut self, path: &str) -> Result<PreloadSnapshot, String> {
        let started = Instant::now();
        let baseline = self.preload_baseline();
        let status = self.run_main(path);
        if status != 0 || self.bailout || self.exception.is_some() {
            let out = String::from_utf8_lossy(&self.take_output()).into_owned();
            let err = String::from_utf8_lossy(&Vm::take_stderr()).into_owned();
            let detail = match (out.trim().is_empty(), err.trim().is_empty()) {
                (false, false) => format!("{}\n{}", out.trim(), err.trim()),
                (false, true) => out.trim().to_string(),
                (true, false) => err.trim().to_string(),
                (true, true) => format!("exit status {status}"),
            };
            return Err(format!("preload script '{path}' failed: {detail}"));
        }
        Ok(self.capture_preload_snapshot(&baseline, path, started.elapsed().as_micros() as u64))
    }

    /// Capture a `PreloadSnapshot` from the declarations added since `baseline`.
    pub fn capture_preload_snapshot(
        &self,
        baseline: &PreloadBaseline,
        script_path: &str,
        capture_us: u64,
    ) -> PreloadSnapshot {
        let _pause = crate::mem::pause();
        let base_id = baseline.base_class_id as ClassId;
        let arena_entries = crate::class::classes_since(baseline.base_class_id);
        let mut classes = Vec::with_capacity(arena_entries.len());
        let mut seen_oas: HashSet<*const OpArray> = HashSet::new();
        let mut op_arrays: Vec<OpArrayRef> = Vec::new();
        let mut user_class_count = 0usize;
        let mut builtin_class_count = 0usize;
        let mut any_func_statics = false;

        for ce in &arena_entries {
            if ce.is_internal() {
                builtin_class_count += 1;
                classes.push(PreloadClassItem::Builtin {
                    expected_id: ce.id,
                    lcname: ce.lcname.clone(),
                });
                continue;
            }
            user_class_count += 1;

            // Static property cell sharing topology relative to parent.
            let static_sources: Vec<Option<usize>> = if let Some(parent) = &ce.parent {
                ce.statics
                    .iter()
                    .map(|cell| {
                        parent
                            .statics
                            .iter()
                            .position(|pcell| Rc::ptr_eq(cell, pcell))
                    })
                    .collect()
            } else {
                vec![None; ce.statics.len()]
            };

            // Defaults: keep pre-materialized defaults iff already ready and pure-immutable.
            let defaults = if ce.defaults_ready.get() {
                let d = ce.defaults.borrow();
                if d.iter().all(is_pure_immutable) {
                    Some(d.clone())
                } else {
                    None
                }
            } else if ce.slots.is_empty() {
                // No instance properties at all -> defaults table is trivially ready & empty.
                Some(Vec::new())
            } else {
                None
            };

            // Save any `CExpr::Lit` defaults on own `PropInfo`s so `init_class_defaults`'s
            // `.take()` can be restored on subsequent requests if defaults weren't materialized.
            let mut saved_lit_defaults = Vec::new();
            let mut has_hook_statics = false;
            for prop in ce.props.values() {
                if prop.ce == ce.id
                    && let Some(expr @ CExpr::Lit(_)) = &*prop.default.borrow()
                {
                    saved_lit_defaults.push((prop.clone(), expr.clone()));
                }
                for hook in prop.hooks.iter().flatten() {
                    if func_has_statics(hook) {
                        has_hook_statics = true;
                        any_func_statics = true;
                    }
                    collect_op_arrays_from_func(hook, &mut seen_oas, &mut op_arrays);
                }
            }

            // Class constants: share already-evaluated pure-immutable constants directly;
            // template unevaluated / object / enum constants so each request gets a fresh cell.
            let all_consts_shared = ce.consts.values().all(|cc| {
                let val = cc.value.borrow();
                !val.is_undef() && is_pure_immutable(&val)
            });
            let consts = if all_consts_shared {
                PreloadConstsTable::AllShared(ce.consts.clone())
            } else {
                let mut mixed =
                    IndexMap::with_capacity_and_hasher(ce.consts.len(), Default::default());
                for (k, cc) in &ce.consts {
                    let val = cc.value.borrow();
                    let item = if !val.is_undef() && is_pure_immutable(&val) {
                        PreloadClassConst::Shared(cc.clone())
                    } else {
                        PreloadClassConst::Template(cc.clone())
                    };
                    mixed.insert(k.clone(), item);
                }
                PreloadConstsTable::Mixed(mixed)
            };

            let mut has_method_statics = false;
            for m in ce.methods.values() {
                if func_has_statics(m) {
                    has_method_statics = true;
                    any_func_statics = true;
                }
                collect_op_arrays_from_func(m, &mut seen_oas, &mut op_arrays);
            }

            classes.push(PreloadClassItem::User(PreloadedUserClass {
                expected_id: ce.id,
                name: ce.name.clone(),
                lcname: ce.lcname.clone(),
                flags: ce.flags,
                parent_id: ce.parent.as_ref().map(|p| p.id),
                pending_parent: ce.pending_parent.clone(),
                interface_ids: ce.interfaces.iter().map(|i| i.id).collect(),
                extra_interface_names: ce.extra_interface_names.clone(),
                trait_ids: ce.traits.iter().map(|t| t.id).collect(),
                trait_aliases: ce.trait_aliases.clone(),
                consts,
                props: ce.props.clone(),
                slots: ce.slots.clone(),
                has_hook_statics,
                has_method_statics,
                saved_lit_defaults,
                defaults,
                static_sources,
                methods: ce.methods.clone(),
                magic: ce.magic.clone(),
                enum_backing: ce.enum_backing,
                attrs: ce.attrs.clone(),
                doc: ce.doc.clone(),
                filename: ce.filename.clone(),
                line_start: ce.line_start,
                line_end: ce.line_end,
                has_internal_handlers: ce.has_internal_handlers,
                shared_ce: None,
            }));
        }

        // Precompute topological order of user classes ONCE at capture time so
        // hydration runs as a flat sequential loop with zero DFS or HashMaps.
        let mut visited = vec![false; classes.len()];
        let mut topo_order = Vec::with_capacity(user_class_count);
        fn visit_topo(
            idx: usize,
            base_id: ClassId,
            classes: &[PreloadClassItem],
            visited: &mut [bool],
            out: &mut Vec<usize>,
        ) {
            if visited[idx] {
                return;
            }
            visited[idx] = true;
            let PreloadClassItem::User(u) = &classes[idx] else {
                return;
            };
            let mut visit_dep = |id: ClassId| {
                if id >= base_id {
                    let dep_idx = (id - base_id) as usize;
                    if dep_idx < classes.len()
                        && matches!(classes[dep_idx], PreloadClassItem::User(_))
                    {
                        visit_topo(dep_idx, base_id, classes, visited, out);
                    }
                }
            };
            if let Some(pid) = u.parent_id {
                visit_dep(pid);
            }
            for &iid in &u.interface_ids {
                visit_dep(iid);
            }
            for &tid in &u.trait_ids {
                visit_dep(tid);
            }
            out.push(idx);
        }
        for idx in 0..classes.len() {
            if matches!(classes[idx], PreloadClassItem::User(_)) {
                visit_topo(idx, base_id, &classes, &mut visited, &mut topo_order);
            }
        }

        // Identify purely immutable, zero-request-state user classes (interfaces,
        // stateless traits, stateless classes with pre-ready defaults & shared consts
        // whose ancestors/interfaces/traits are also zero-request-state and non-builtin-linked-post-base).
        // Such classes can be hydrated with a single `Rc::clone`!
        let mut shareable = vec![false; classes.len()];
        for &idx in &topo_order {
            let can_share = {
                let PreloadClassItem::User(u) = &classes[idx] else {
                    continue;
                };
                let dep_ok = |id: ClassId| -> bool {
                    if id < base_id {
                        false // builtin classes are recreated per request
                    } else {
                        let di = (id - base_id) as usize;
                        di < classes.len() && shareable[di]
                    }
                };
                u.static_sources.is_empty()
                    && (u.flags & crate::class::cflags::ENUM == 0)
                    && u.enum_backing == 0
                    && !u.has_hook_statics
                    && !u.has_method_statics
                    && matches!(u.consts, PreloadConstsTable::AllShared(_))
                    && u.defaults.is_some()
                    && u.parent_id.is_none_or(dep_ok)
                    && u.interface_ids.iter().copied().all(dep_ok)
                    && u.trait_ids.iter().copied().all(dep_ok)
            };
            if can_share {
                let dep_ce = |id: ClassId| -> Rc<ClassEntry> {
                    let di = (id - base_id) as usize;
                    match &classes[di] {
                        PreloadClassItem::User(du) => du.shared_ce.as_ref().unwrap().clone(),
                        _ => unreachable!(),
                    }
                };
                let ce = {
                    let PreloadClassItem::User(u) = &classes[idx] else {
                        unreachable!();
                    };
                    let consts = match &u.consts {
                        PreloadConstsTable::AllShared(m) => m.clone(),
                        _ => unreachable!(),
                    };
                    ClassEntry::shared(ClassEntryData {
                        id: u.expected_id,
                        name: u.name.clone(),
                        lcname: u.lcname.clone(),
                        flags: u.flags,
                        parent: u.parent_id.map(&dep_ce),
                        pending_parent: u.pending_parent.clone(),
                        interfaces: u.interface_ids.iter().copied().map(&dep_ce).collect(),
                        extra_interface_names: u.extra_interface_names.clone(),
                        traits: u.trait_ids.iter().copied().map(&dep_ce).collect(),
                        trait_aliases: u.trait_aliases.clone(),
                        consts,
                        props: u.props.clone(),
                        slots: u.slots.clone(),
                        defaults: RefCell::new(u.defaults.clone().unwrap()),
                        defaults_ready: Cell::new(true),
                        statics: Vec::new(),
                        statics_ready: Cell::new(true),
                        methods: u.methods.clone(),
                        magic: u.magic.clone(),
                        enum_backing: 0,
                        attrs: u.attrs.clone(),
                        doc: u.doc.clone(),
                        filename: u.filename.clone(),
                        line_start: u.line_start,
                        line_end: u.line_end,
                        builtin: None,
                        has_internal_handlers: u.has_internal_handlers,
                        enum_cases: RefCell::new(IndexMap::default()),
                        backed_ok: Cell::new(false),
                    })
                };
                if let PreloadClassItem::User(u) = &mut classes[idx] {
                    u.shared_ce = Some(ce);
                }
                shareable[idx] = true;
            }
        }

        // Capture `class_order` entries added during preload (covers canonical names + aliases).
        let mut class_entries = Vec::new();
        let mut class_aliases = 0usize;
        for lc in self.class_order.iter().skip(baseline.base_class_order) {
            if let Some(ce) = self.classes.get(lc) {
                if lc.as_bytes() != ce.lcname.as_bytes() {
                    class_aliases += 1;
                }
                class_entries.push((lc.clone(), ce.id));
            }
        }

        // Capture user functions added during preload in exact declaration order.
        let mut functions = Vec::new();
        for lc in self
            .user_function_order
            .iter()
            .skip(baseline.base_user_funcs)
        {
            if let Some(f) = self.functions.get(lc) {
                if func_has_statics(f) {
                    any_func_statics = true;
                }
                collect_op_arrays_from_func(f, &mut seen_oas, &mut op_arrays);
                functions.push((lc.clone(), f.clone()));
            }
        }

        // Capture pure-immutable user constants added during preload.
        let mut constants = Vec::new();
        for key in self.constant_order.iter().skip(baseline.base_const_order) {
            if let Some(c) = self.constants.get(key)
                && !c.internal
                && is_pure_immutable(&c.value)
            {
                constants.push((key.clone(), c.clone()));
            }
        }

        // Capture pre-included files so `require_once` skips them in O(1).
        let included: Vec<ZStr> = self
            .included_order
            .iter()
            .skip(baseline.base_included)
            .cloned()
            .collect();

        // Capture `.phprs-idx` files already loaded during preload.
        let loaded_index_files: Vec<usize> = self
            .index_file_state
            .iter()
            .enumerate()
            .filter_map(|(i, &st)| (st == 2).then_some(i))
            .collect();

        let stats = PreloadStats {
            script_path: script_path.to_string(),
            classes: user_class_count,
            builtin_classes: builtin_class_count,
            class_aliases,
            functions: functions.len(),
            constants: constants.len(),
            included_files: included.len(),
            capture_us,
            last_hydrate_us: 0,
        };

        let inner = Box::new(PreloadInner {
            base_class_id: base_id,
            classes,
            topo_order,
            any_func_statics,
            class_entries,
            functions,
            constants,
            included,
            loaded_index_files,
            index_eager_done: self.index_eager_done,
            op_arrays,
        });

        PreloadSnapshot {
            inner: Some(inner),
            stats,
        }
    }

    /// Hydrate a captured `PreloadSnapshot` into this fresh `Vm`.
    ///
    /// Returns the hydration duration in microseconds on success.
    pub fn hydrate_preload_snapshot(&mut self, snap: &PreloadSnapshot) -> Result<u64, String> {
        let Some(inner) = snap.inner.as_deref() else {
            return Ok(0);
        };
        let started = Instant::now();

        // Verify class arena baseline matches so every ClassId stays exact.
        let base_id = inner.base_class_id;
        let current_base = crate::class::class_count() as ClassId;
        if current_base != base_id {
            return Err(format!(
                "preload snapshot class arena mismatch: expected base id {}, got {}",
                base_id, current_base
            ));
        }

        // 0. Clear any runtime cache slots dirtied by the previous request.
        for oa in &inner.op_arrays {
            oa.clear_runtime_caches();
        }

        // 1. Pass 1: claim every ClassId slot in exact arena order.
        crate::class::reserve_classes_capacity(inner.classes.len());
        for item in &inner.classes {
            match item {
                PreloadClassItem::Builtin {
                    expected_id,
                    lcname,
                } => {
                    if let Some(existing) = self.find_class_noload(lcname) {
                        if existing.id == *expected_id {
                            continue;
                        }
                        return Err(format!(
                            "preload builtin class '{}' id mismatch: expected {}, got {}",
                            lcname.to_string_lossy(),
                            expected_id,
                            existing.id
                        ));
                    }
                    let got_before = crate::class::class_count() as ClassId;
                    if got_before != *expected_id {
                        return Err(format!(
                            "preload builtin class '{}' slot drift: expected {}, arena at {}",
                            lcname.to_string_lossy(),
                            expected_id,
                            got_before
                        ));
                    }
                    let Some(linked) = self.find_class(lcname) else {
                        return Err(format!(
                            "preload builtin class '{}' failed to link",
                            lcname.to_string_lossy()
                        ));
                    };
                    if linked.id != *expected_id {
                        return Err(format!(
                            "preload builtin class '{}' linked at id {}, expected {}",
                            lcname.to_string_lossy(),
                            linked.id,
                            expected_id
                        ));
                    }
                }
                PreloadClassItem::User(u) => {
                    let got = crate::class::reserve_class_id(&u.name);
                    if got != u.expected_id {
                        return Err(format!(
                            "preload user class '{}' slot drift: expected {}, got {}",
                            u.name.to_string_lossy(),
                            u.expected_id,
                            got
                        ));
                    }
                }
            }
        }

        // 2. Pass 2: materialize user ClassEntrys in precomputed topological order.
        //    Every dependency is guaranteed to be registered in the class arena already!
        let mut func_remap: HashMap<*const Func, FuncRef> = if inner.any_func_statics {
            HashMap::with_capacity(8)
        } else {
            HashMap::new()
        };

        // Delayed named declarations live in shared OpArrays, not vm.functions
        // yet. Give their static storage a request owner without declaring them.
        // Real closures already construct independent ClosureData::statics.
        for ops in &inner.op_arrays {
            for nested in &ops.funcs {
                if nested.flags & crate::func::acc::CLOSURE == 0 && func_has_statics(nested) {
                    hydrate_func(nested, &mut func_remap);
                }
            }
        }

        for &idx in &inner.topo_order {
            let PreloadClassItem::User(u) = &inner.classes[idx] else {
                continue;
            };

            // Zero-copy fast path for purely immutable stateless classes/interfaces/traits.
            if let Some(shared) = &u.shared_ce {
                crate::class::register_class(shared.clone());
                continue;
            }

            let parent = u.parent_id.map(crate::class::class_by_id);
            let interfaces: Vec<Rc<ClassEntry>> = u
                .interface_ids
                .iter()
                .map(|&id| crate::class::class_by_id(id))
                .collect();
            let traits: Vec<Rc<ClassEntry>> = u
                .trait_ids
                .iter()
                .map(|&id| crate::class::class_by_id(id))
                .collect();

            // Restore any `CExpr::Lit` defaults that a previous request's
            // `init_class_defaults` may have `.take()`n from shared `PropInfo`s.
            for (prop, lit) in &u.saved_lit_defaults {
                let mut d = prop.default.borrow_mut();
                if d.is_none() {
                    *d = Some(lit.clone());
                }
            }

            let (props, slots) = if !u.has_hook_statics {
                (u.props.clone(), u.slots.clone())
            } else {
                let mut prop_remap: HashMap<*const PropInfo, PropInfoRef> = HashMap::new();
                let mut props =
                    IndexMap::with_capacity_and_hasher(u.props.len(), Default::default());
                for (name, prop) in &u.props {
                    let needs_hook_remap = prop.hooks.iter().flatten().any(|h| func_has_statics(h));
                    let entry = if needs_hook_remap {
                        let mut p = (**prop).clone();
                        for f in p.hooks.iter_mut().flatten() {
                            *f = hydrate_func(f, &mut func_remap);
                        }
                        let rc = PropInfoRef::new(p);
                        prop_remap.insert(prop.as_ptr(), rc.clone());
                        rc
                    } else {
                        prop.clone()
                    };
                    props.insert(name.clone(), entry);
                }
                let slots: Vec<PropInfoRef> = u
                    .slots
                    .iter()
                    .map(|p| {
                        prop_remap
                            .get(&p.as_ptr())
                            .cloned()
                            .unwrap_or_else(|| p.clone())
                    })
                    .collect();
                (props, slots)
            };

            let consts = match &u.consts {
                PreloadConstsTable::AllShared(m) => m.clone(),
                PreloadConstsTable::Mixed(mixed) => {
                    let mut out =
                        IndexMap::with_capacity_and_hasher(mixed.len(), Default::default());
                    for (name, c) in mixed {
                        let cc = match c {
                            PreloadClassConst::Shared(rc) => rc.clone(),
                            PreloadClassConst::Template(tpl) => Rc::new(ClassConst {
                                name: tpl.name.clone(),
                                flags: tpl.flags,
                                value: RefCell::new(Zval::Undef),
                                expr: tpl.expr.clone(),
                                evaluating: Cell::new(false),
                                ce: tpl.ce,
                                ty: tpl.ty.clone(),
                                attrs: tpl.attrs.clone(),
                                doc: tpl.doc.clone(),
                                origin: tpl.origin,
                            }),
                        };
                        out.insert(name.clone(), cc);
                    }
                    out
                }
            };

            let (methods, magic) = if !u.has_method_statics {
                (u.methods.clone(), u.magic.clone())
            } else {
                let mut methods =
                    IndexMap::with_capacity_and_hasher(u.methods.len(), Default::default());
                for (name, f) in &u.methods {
                    methods.insert(name.clone(), hydrate_func(f, &mut func_remap));
                }
                let magic = hydrate_magic(&u.magic, &mut func_remap);
                (methods, magic)
            };

            // Static property storage: fresh cells per request, preserving parent cell sharing.
            let statics: Vec<Rc<RefCell<Zval>>> = if u.static_sources.is_empty() {
                Vec::new()
            } else {
                u.static_sources
                    .iter()
                    .map(|src| match (src, &parent) {
                        (Some(parent_idx), Some(p)) => p.statics[*parent_idx].clone(),
                        _ => Rc::new(RefCell::new(Zval::Undef)),
                    })
                    .collect()
            };

            let (defaults, defaults_ready) = match &u.defaults {
                Some(d) => (RefCell::new(d.clone()), Cell::new(true)),
                None => (RefCell::new(Vec::new()), Cell::new(false)),
            };

            let ce = ClassEntry::shared(ClassEntryData {
                id: u.expected_id,
                name: u.name.clone(),
                lcname: u.lcname.clone(),
                flags: u.flags,
                parent,
                pending_parent: u.pending_parent.clone(),
                interfaces,
                extra_interface_names: u.extra_interface_names.clone(),
                traits,
                trait_aliases: u.trait_aliases.clone(),
                consts,
                props,
                slots,
                defaults,
                defaults_ready,
                statics,
                statics_ready: Cell::new(false),
                methods,
                magic,
                enum_backing: u.enum_backing,
                attrs: u.attrs.clone(),
                doc: u.doc.clone(),
                filename: u.filename.clone(),
                line_start: u.line_start,
                line_end: u.line_end,
                builtin: None,
                has_internal_handlers: u.has_internal_handlers,
                enum_cases: RefCell::new(IndexMap::default()),
                backed_ok: Cell::new(false),
            });

            crate::class::register_class(ce);
        }

        // 3. Pass 3: register class names & aliases into `vm.classes` / `vm.class_order`
        //    in exact original declaration order (with upfront capacity reservation).
        self.classes.reserve(inner.class_entries.len());
        self.class_order.reserve(inner.class_entries.len());
        for (lc, id) in &inner.class_entries {
            if !self.classes.contains_key(lc) {
                let ce = crate::class::class_by_id(*id);
                self.classes.insert(lc.clone(), ce);
                self.class_order.push(lc.clone());
            }
        }

        // 4. Register preloaded user functions (with fresh `statics` cells where needed).
        if !inner.functions.is_empty() {
            self.functions.reserve(inner.functions.len());
            self.user_function_order.reserve(inner.functions.len());
            for (lc, f) in &inner.functions {
                if !self.functions.contains_key(lc) {
                    let hf = if inner.any_func_statics {
                        hydrate_func(f, &mut func_remap)
                    } else {
                        f.clone()
                    };
                    self.functions.insert(lc.clone(), hf);
                    self.user_function_order.push(lc.clone());
                }
            }
        }

        // 5. Register preloaded pure-immutable user constants.
        if !inner.constants.is_empty() {
            self.constants.reserve(inner.constants.len());
            self.constant_order.reserve(inner.constants.len());
            for (key, c) in &inner.constants {
                if !self.constants.contains_key(key) {
                    self.constants.insert(key.clone(), c.clone());
                    self.constant_order.push(key.clone());
                }
            }
        }

        // 6. Mark pre-included files so `require_once` skips them in O(1).
        if !inner.included.is_empty() {
            self.included.reserve(inner.included.len());
            self.included_order.reserve(inner.included.len());
            for path in &inner.included {
                if self.included.insert(path.clone()) {
                    self.included_order.push(path.clone());
                }
            }
        }

        // 7. Synchronize `.phprs-idx` loaded-file state so indexed files that
        //    were already loaded during preload are never re-executed.
        if !inner.loaded_index_files.is_empty() {
            for &fid in &inner.loaded_index_files {
                if let Some(slot) = self.index_file_state.get_mut(fid) {
                    *slot = 2;
                }
            }
        }
        if inner.index_eager_done {
            self.index_eager_done = true;
        }

        self.preload_request = Some({
            // This box and Rc list are solely ownership bookkeeping. Function
            // instances and per-request PHP payloads were constructed above.
            let _metadata = crate::mem::pause();
            Box::new(RequestState {
                functions: func_remap,
                op_arrays: inner.op_arrays.clone(),
            })
        });

        Ok(started.elapsed().as_micros() as u64)
    }
}
