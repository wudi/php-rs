//! Guarded memoization of successful, warning-free compiler results.
//!
//! The shared cache owns only immutable templates and plain dependency values.
//! A hit validates every runtime query made by compilation, replays deferred
//! auto-global activation, then instantiates fresh request-owned declarations.
//! Unsupported environments/values and anonymous-class RTD allocation use the
//! original compiler. Encoding diagnostics run before template instantiation.

#![forbid(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, OnceLock, RwLock};

use php_ast::retained::{Footprint, Measure, retained_bytes};
use serde::{Deserialize, Serialize};

use crate::compile::{
    CResult, ClassDeclRef, CompileEnv, CompiledFile,
    template::{Template, WorkerReuse},
};
use crate::func::{Func, FuncBody, FuncRef, acc};
use crate::opcode::{OpArray, OpArrayRef, Opcode, Operand};
use crate::types::{TypeClass, TypeDecl};
use crate::zval::{ZStr, Zval};

/// Execution shape of a compiled file's top-level `main` op array.
///
/// Used by the built-in symbol index loader to skip allocating a PHP call
/// frame when a file only declares classes, functions, or constants.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ExecMode {
    /// `main` only returns 1; every declaration was hoisted at compile time.
    PureHoisted,
    /// `main` only executes `DeclareClass`/`DeclareFunction`/`DeclareConst`
    /// followed by `Return`.
    DeclOnly,
    /// `main` has arbitrary top-level statements and needs an isolated frame.
    NeedsFrame,
}

pub(crate) fn classify_exec_mode(oa: &OpArray) -> ExecMode {
    if !oa.try_catch.is_empty() || !oa.vars.is_empty() || !oa.auto_globals.is_empty() {
        return ExecMode::NeedsFrame;
    }
    let last = oa.ops.len().saturating_sub(1);
    let mut has_decl = false;
    for (i, op) in oa.ops.iter().enumerate() {
        if i == last
            && op.code == Opcode::Return
            && matches!(op.op1, Operand::Const(_) | Operand::Unused)
        {
            continue;
        }
        match op.code {
            Opcode::DeclareClass | Opcode::DeclareFunction => has_decl = true,
            Opcode::DeclareConst if matches!(op.op1, Operand::Const(_)) => has_decl = true,
            _ => return ExecMode::NeedsFrame,
        }
    }
    if has_decl {
        ExecMode::DeclOnly
    } else {
        ExecMode::PureHoisted
    }
}

/// Process-shared immutable compiled template entry for `SymbolIndex`.
#[derive(Serialize, Deserialize)]
pub(crate) struct CompiledEntry {
    entry: Entry,
    exec_mode: ExecMode,
}

impl CompiledEntry {
    pub(crate) fn exec_mode(&self) -> ExecMode {
        self.exec_mode
    }

    pub(crate) fn short_tags(&self) -> bool {
        self.entry.short_tags
    }

    pub(crate) fn instantiate_for(&self, env: &dyn CompileEnv) -> Option<CompiledFile> {
        // When a file only executes `DeclareClass`/`DeclareFunction`/`DeclareConst`
        // with no hoisted declarations or preceding statements, whether a referenced
        // parent class was already loaded at compile time cannot change behavior —
        // relaxing `Read::Class(_, false)` lets sibling subclasses reuse the same
        // AOT template regardless of load order.
        let relax_missing_class =
            self.exec_mode == ExecMode::DeclOnly && !self.entry.template.has_hoisted();
        if !self.entry.reads.iter().all(|read| {
            if relax_missing_class && matches!(read, Read::Class(_, false)) {
                return true;
            }
            read.matches(env)
        }) {
            return None;
        }
        let bindings = bind_strings(&self.entry, env)?;
        for name in &self.entry.globals {
            env.auto_global(name);
        }
        Some(self.entry.template.instantiate(&bindings))
    }

    pub(crate) fn encode_bytes(&self) -> Option<Vec<u8>> {
        bincode::serde::encode_to_vec(self, bincode::config::standard()).ok()
    }

    pub(crate) fn decode_bytes(bytes: &[u8]) -> Option<Arc<Self>> {
        let (entry, consumed): (Self, usize) =
            bincode::serde::decode_from_slice(bytes, bincode::config::standard()).ok()?;
        (consumed == bytes.len()).then(|| Arc::new(entry))
    }
}

/// Thread-safe offline compilation context for AOT bytecode precompilation
/// into `.phprs-idx` v2 images across parallel worker threads.
pub struct PrecompileContext {
    extensions: Arc<crate::builtins::extensions::ExtensionRegistry>,
    builtin_fns: HashSet<Vec<u8>>,
}

impl PrecompileContext {
    /// Snapshot builtin function/class metadata from the given extension registry.
    pub fn from_extensions(
        extensions: Arc<crate::builtins::extensions::ExtensionRegistry>,
    ) -> Self {
        let _guard = crate::RequestGuard::begin();
        let vm = crate::Vm::with_extensions("cli", extensions.clone())
            .expect("validated extension registry");
        let builtin_fns = vm.builtin_fns.keys().map(|k| k.to_vec()).collect();
        drop(vm);
        Self {
            extensions,
            builtin_fns,
        }
    }

    /// Snapshot builtin function/class metadata for the default CLI extension set.
    pub fn default_cli() -> Self {
        Self::from_extensions(crate::builtins::extensions::shared_registry())
    }

    /// Offline-compile `src` into a serialized `CompiledEntry` blob suitable for
    /// embedding inside `.phprs-idx` v2. Returns `None` if the file contains
    /// syntax errors, compile warnings, anonymous classes, shebangs, or
    /// unsupported compile-time dependencies (it will fall back to source at runtime).
    pub fn precompile_source(
        &self,
        src: &[u8],
        filename: &[u8],
        short_tags: bool,
    ) -> Option<Vec<u8>> {
        if src.starts_with(b"#!") {
            return None;
        }
        let prog = php_parser::parse_with(src, short_tags).ok()?;
        let env = PrecompileEnv { ctx: self };
        let (_, warnings, cached) =
            compile_for_index(&env, &prog, filename, src, short_tags).ok()?;
        if !warnings.is_empty() {
            return None;
        }
        let entry = cached?;
        if !entry.entry.bindings.is_empty() {
            return None;
        }
        entry.encode_bytes()
    }
}

struct PrecompileEnv<'a> {
    ctx: &'a PrecompileContext,
}

impl CompileEnv for PrecompileEnv<'_> {
    fn class_exists(&self, lcname: &[u8]) -> bool {
        self.ctx.extensions.class_definition(lcname).is_some()
            || (self.ctx.extensions.symbol_available(lcname)
                && (crate::builtins::declarations::builtin_class_kind(lcname).is_some()
                    || crate::builtins::declarations::class_alias(lcname).is_some()))
    }
    fn inherited_methods(&self, class: &[u8], names: &[&[u8]]) -> Vec<Option<FuncRef>> {
        crate::builtins::classes::inherited_methods(&self.ctx.extensions, |_| None, class, names)
    }
    fn function_exists(&self, lcname: &[u8]) -> bool {
        self.ctx.builtin_fns.contains(lcname)
    }
    fn function_is_builtin(&self, lcname: &[u8]) -> bool {
        if self
            .ctx
            .extensions
            .function_owner(lcname)
            .and_then(|owner| self.ctx.extensions.find(owner.as_bytes()))
            .is_some_and(|module| !module.is_builtin())
        {
            return false;
        }
        self.ctx.builtin_fns.contains(lcname)
    }
    fn ct_eval_const(&self, _: &[u8]) -> Option<Zval> {
        // Leave constant folding for runtime `FetchConstant` so precompiled
        // bytecode is independent of host INI/constants and carries no `Bound` buffers.
        None
    }
}

type Output = CResult<(CompiledFile, crate::compile::CompileWarnings)>;

#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
enum Scalar {
    Undef,
    Null,
    Bool(bool),
    Long(i64),
    Double(u64),
    Str(Vec<u8>),
}

impl Scalar {
    fn capture(v: &Zval) -> Option<Self> {
        Some(match v {
            Zval::Undef => Self::Undef,
            Zval::Null => Self::Null,
            Zval::Bool(v) => Self::Bool(*v),
            Zval::Long(v) => Self::Long(*v),
            Zval::Double(v) => Self::Double(v.to_bits()),
            Zval::Str(v) => Self::Str(v.to_vec()),
            _ => return None,
        })
    }
    fn matches(&self, v: &Zval) -> bool {
        match (self, v) {
            (Self::Undef, Zval::Undef) | (Self::Null, Zval::Null) => true,
            (Self::Bool(a), Zval::Bool(b)) => a == b,
            (Self::Long(a), Zval::Long(b)) => a == b,
            (Self::Double(a), Zval::Double(b)) => *a == b.to_bits(),
            (Self::Str(a), Zval::Str(b)) => a.as_slice() == b.as_bytes(),
            _ => false,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
enum TypeMemberRead {
    Name(Vec<u8>),
    Intersection(Vec<Vec<u8>>),
}

#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
struct TypeRead {
    mask: u32,
    members: Vec<TypeMemberRead>,
}

impl From<&TypeDecl> for TypeRead {
    fn from(ty: &TypeDecl) -> Self {
        Self {
            mask: ty.mask,
            members: ty
                .classes
                .iter()
                .map(|member| match member {
                    TypeClass::Name(n) => TypeMemberRead::Name(n.to_vec()),
                    TypeClass::Inter(ns) => {
                        TypeMemberRead::Intersection(ns.iter().map(|n| n.to_vec()).collect())
                    }
                })
                .collect(),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
struct MethodRead {
    flags: u32,
    required: u32,
    variadic: bool,
    returns_ref: bool,
    params: Vec<(Option<TypeRead>, bool)>,
    return_type: Option<TypeRead>,
}

impl From<&Func> for MethodRead {
    fn from(method: &Func) -> Self {
        Self {
            flags: method.flags & (acc::PRIVATE | acc::CTOR | acc::ABSTRACT),
            required: method.required,
            variadic: method.is_variadic(),
            returns_ref: method.returns_ref(),
            params: method
                .params
                .iter()
                .map(|p| (p.ty.as_ref().map(TypeRead::from), p.by_ref))
                .collect(),
            return_type: method.ret_type.as_ref().map(TypeRead::from),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
enum Read {
    Class(Vec<u8>, bool),
    Function(Vec<u8>, bool),
    BuiltinFunction(Vec<u8>, bool),
    FunctionLocation(Vec<u8>, Option<(Vec<u8>, u32)>),
    Constant(Vec<u8>, Option<Scalar>),
    Stub(bool),
    Multibyte(bool),
    InheritedMethods(Vec<u8>, Vec<Vec<u8>>, Vec<Option<MethodRead>>),
}

impl Read {
    fn matches(&self, env: &dyn CompileEnv) -> bool {
        match self {
            Self::Class(n, v) => env.class_exists(n) == *v,
            Self::Function(n, v) => env.function_exists(n) == *v,
            Self::BuiltinFunction(n, v) => env.function_is_builtin(n) == *v,
            Self::FunctionLocation(n, v) => match (v, env.function_location(n)) {
                (None, None) => true,
                (Some((f, l)), Some((file, line))) => f.as_slice() == file.as_bytes() && *l == line,
                _ => false,
            },
            Self::Constant(n, v) => match (v, env.ct_eval_const(n)) {
                (None, None) => true,
                (Some(a), Some(b)) => a.matches(&b),
                _ => false,
            },
            Self::Stub(v) => env.is_stub() == *v,
            Self::Multibyte(v) => env.multibyte() == *v,
            Self::InheritedMethods(class, names, expected) => {
                let names: Vec<_> = names.iter().map(Vec::as_slice).collect();
                env.inherited_methods(class, &names)
                    .iter()
                    .map(|f| f.as_deref().map(MethodRead::from))
                    .eq(expected.iter().cloned())
            }
        }
    }
}

struct Recorder<'a> {
    strings: RefCell<Vec<(Vec<u8>, ZStr)>>,
    env: &'a dyn CompileEnv,
    reads: RefCell<Vec<Read>>,
    globals: RefCell<Vec<Vec<u8>>>,
    supported: Cell<bool>,
}

impl Recorder<'_> {
    fn record(&self, read: impl FnOnce() -> Read) {
        let _arena = crate::mem::pause();
        self.reads.borrow_mut().push(read());
    }
}

impl CompileEnv for Recorder<'_> {
    fn class_exists(&self, n: &[u8]) -> bool {
        let v = self.env.class_exists(n);
        self.record(|| Read::Class(n.to_vec(), v));
        v
    }
    fn inherited_methods(&self, class: &[u8], names: &[&[u8]]) -> Vec<Option<FuncRef>> {
        let methods = self.env.inherited_methods(class, names);
        self.record(|| {
            Read::InheritedMethods(
                class.to_vec(),
                names.iter().map(|n| n.to_vec()).collect(),
                methods
                    .iter()
                    .map(|f| f.as_deref().map(MethodRead::from))
                    .collect(),
            )
        });
        methods
    }
    fn function_exists(&self, n: &[u8]) -> bool {
        let v = self.env.function_exists(n);
        self.record(|| Read::Function(n.to_vec(), v));
        v
    }
    fn function_is_builtin(&self, n: &[u8]) -> bool {
        let v = self.env.function_is_builtin(n);
        self.record(|| Read::BuiltinFunction(n.to_vec(), v));
        v
    }
    fn function_location(&self, n: &[u8]) -> Option<(ZStr, u32)> {
        let v = self.env.function_location(n);
        self.record(|| {
            Read::FunctionLocation(n.to_vec(), v.as_ref().map(|(f, l)| (f.to_vec(), *l)))
        });
        v
    }
    fn is_preloaded_function(&self, n: &[u8], file: &[u8], line: u32) -> bool {
        self.env.is_preloaded_function(n, file, line)
    }
    fn is_stub(&self) -> bool {
        let v = self.env.is_stub();
        self.record(|| Read::Stub(v));
        v
    }
    fn multibyte(&self) -> bool {
        let v = self.env.multibyte();
        self.record(|| Read::Multibyte(v));
        v
    }
    fn auto_global(&self, n: &[u8]) {
        self.env.auto_global(n);
        if crate::compile::walk::is_auto_global(n) {
            let _arena = crate::mem::pause();
            self.globals.borrow_mut().push(n.to_vec());
        }
    }
    fn ct_eval_const(&self, n: &[u8]) -> Option<Zval> {
        let v = self.env.ct_eval_const(n);
        let _arena = crate::mem::pause();
        if let Some(Zval::Str(s)) = &v {
            let mut strings = self.strings.borrow_mut();
            if !strings.iter().any(|(name, _)| name == n) {
                strings.push((n.to_vec(), s.clone()));
            }
        }
        let scalar = match &v {
            None => None,
            Some(v) => match Scalar::capture(v) {
                Some(v) => Some(v),
                None => {
                    self.supported.set(false);
                    return Some(v.clone());
                }
            },
        };
        self.reads
            .borrow_mut()
            .push(Read::Constant(n.to_vec(), scalar));
        v
    }
}

// Bytes are guarded by Read::Constant. Flags and buffer aliasing also affect
// observable refcounts, so bind the original request buffers only after checking
// those invariants. `alias` names the first binding with the same Rc buffer.
#[derive(Serialize, Deserialize)]
struct StringBinding {
    name: Vec<u8>,
    utf8: bool,
    interned: bool,
    alias: usize,
}

fn bind_strings(entry: &Entry, env: &dyn CompileEnv) -> Option<Vec<ZStr>> {
    let mut aliases = HashMap::new();
    entry
        .bindings
        .iter()
        .enumerate()
        .map(|(i, binding)| {
            let Zval::Str(s) = env.ct_eval_const(&binding.name)? else {
                return None;
            };
            let ptr = s.buffer_identity();
            let alias = *aliases.entry(ptr).or_insert(i);
            (s.is_valid_utf8() == binding.utf8
                && s.is_interned() == binding.interned
                && alias == binding.alias)
                .then_some(s)
        })
        .collect()
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Entry {
    bindings: Vec<StringBinding>,
    source: Vec<u8>,
    short_tags: bool,
    // Only the lexical test is independent of request settings. Never persist
    // it in file caches or memoize the resulting diagnostics.
    #[serde(skip)]
    encoding_candidate: OnceLock<bool>,
    template: Template,
    reads: Vec<Read>,
    globals: Vec<Vec<u8>>,
}

impl Measure for Scalar {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        match self {
            Self::Str(bytes) => bytes.measure(heap),
            Self::Undef | Self::Null | Self::Bool(_) | Self::Long(_) | Self::Double(_) => {}
        }
    }
}

impl Measure for Read {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        match self {
            Self::Class(name, _) | Self::Function(name, _) | Self::BuiltinFunction(name, _) => {
                name.measure(heap);
            }
            Self::FunctionLocation(name, value) => {
                name.measure(heap);
                value.measure(heap);
            }
            Self::Constant(name, value) => {
                name.measure(heap);
                value.measure(heap);
            }
            Self::InheritedMethods(class, names, methods) => {
                class.measure(heap);
                names.measure(heap);
                methods.measure(heap);
            }
            Self::Stub(_) | Self::Multibyte(_) => {}
        }
    }
}

impl Measure for MethodRead {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        self.params.measure(heap);
        self.return_type.measure(heap);
    }
}

impl Measure for TypeRead {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        self.members.measure(heap);
    }
}

impl Measure for TypeMemberRead {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        match self {
            Self::Name(name) => name.measure(heap),
            Self::Intersection(names) => names.measure(heap),
        }
    }
}

impl Measure for StringBinding {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        let Self {
            name,
            utf8: _,
            interned: _,
            alias: _,
        } = self;
        name.measure(heap);
    }
}

impl Measure for Entry {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        let Self {
            bindings,
            source,
            short_tags: _,
            encoding_candidate: _,
            template,
            reads,
            globals,
        } = self;
        bindings.measure(heap);
        source.measure(heap);
        template.measure(heap);
        reads.measure(heap);
        globals.measure(heap);
    }
}

struct Cached {
    entry: Arc<Entry>,
    bytes: usize,
    used: AtomicU64,
}

#[derive(Default)]
struct Cache {
    entries: crate::array::FastHashMap<Vec<u8>, Cached>,
    bytes: usize,
}

const MAX_BYTES: usize = 128 * 1024 * 1024;
const MAX_ENTRIES: usize = 2048;
static CACHE_CLOCK: AtomicU64 = AtomicU64::new(0);
static WORKER_GEN: AtomicU64 = AtomicU64::new(0);
static CACHE: LazyLock<RwLock<Cache>> = LazyLock::new(|| RwLock::new(Cache::default()));

static STAT_HITS: AtomicU64 = AtomicU64::new(0);
static STAT_MISSES: AtomicU64 = AtomicU64::new(0);
static STAT_EVICTIONS: AtomicU64 = AtomicU64::new(0);
static STAT_BYPASSES: AtomicU64 = AtomicU64::new(0);
static STAT_INVALIDATIONS: AtomicU64 = AtomicU64::new(0);
static STAT_CLEARS: AtomicU64 = AtomicU64::new(0);
static STAT_COMPILE_NS: AtomicU64 = AtomicU64::new(0);

/// Thread-local hit accumulator to avoid cross-core cache-line bouncing on
/// `include`/`require` fast paths; flushed once per request teardown or on
/// `stats()` / thread exit.
struct LocalHits(Cell<u64>);

impl Drop for LocalHits {
    fn drop(&mut self) {
        let n = self.0.replace(0);
        if n > 0 {
            STAT_HITS.fetch_add(n, Ordering::Relaxed);
        }
    }
}

thread_local! {
    static LOCAL_HITS: LocalHits = const { LocalHits(Cell::new(0)) };
}

#[inline(always)]
fn record_hit() {
    let _ = LOCAL_HITS.try_with(|h| h.0.set(h.0.get().wrapping_add(1)));
}

pub(crate) fn flush_local_hits() {
    let _ = LOCAL_HITS.try_with(|h| {
        let n = h.0.replace(0);
        if n > 0 {
            STAT_HITS.fetch_add(n, Ordering::Relaxed);
        }
    });
}

pub(crate) fn stats() -> crate::metrics::CacheMetrics {
    flush_local_hits();
    let _arena = crate::mem::pause();
    let cache = CACHE.read().unwrap_or_else(|e| e.into_inner());
    let (entries, bytes) = if !cache.entries.is_empty() {
        (cache.entries.len() as u64, cache.bytes as u64)
    } else {
        let (op_entries, op_bytes, _) = crate::builtins::opcache::metrics_stats();
        (op_entries, op_bytes)
    };
    crate::metrics::CacheMetrics {
        entries,
        bytes,
        max_bytes: MAX_BYTES as u64,
        max_entries: MAX_ENTRIES as u64,
        hits_total: STAT_HITS.load(Ordering::Relaxed),
        misses_total: STAT_MISSES.load(Ordering::Relaxed),
        evictions_total: STAT_EVICTIONS.load(Ordering::Relaxed),
        bypasses_total: STAT_BYPASSES.load(Ordering::Relaxed),
        clears_total: STAT_CLEARS.load(Ordering::Relaxed),
        invalidations_total: STAT_INVALIDATIONS.load(Ordering::Relaxed),
        errors_total: 0,
        duration_seconds_total: STAT_COMPILE_NS.load(Ordering::Relaxed) as f64 / 1_000_000_000.0,
    }
}

pub(crate) fn worker_epoch() -> u64 {
    WORKER_GEN.load(Ordering::Acquire)
}

/// Drop all memoized compiled file templates (used on hot reload / `opcache_reset()`).
pub(crate) fn clear() {
    let _arena = crate::mem::pause();
    WORKER_GEN.fetch_add(1, Ordering::Release);
    let mut cache = CACHE.write().unwrap_or_else(|e| e.into_inner());
    cache.entries.clear();
    cache.bytes = 0;
    STAT_CLEARS.fetch_add(1, Ordering::Relaxed);
}

/// Drop a single script's memoized compiled template without flushing unrelated
/// cached scripts (`opcache_invalidate()`).
pub(crate) fn invalidate_path(filename: &[u8]) {
    let _arena = crate::mem::pause();
    {
        let mut cache = CACHE.write().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = cache.entries.remove(filename) {
            cache.bytes = cache.bytes.saturating_sub(old.bytes);
            STAT_INVALIDATIONS.fetch_add(1, Ordering::Relaxed);
        }
    }
    WORKER_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.entries.remove(filename);
    });
}

pub(crate) fn lookup(filename: &[u8], src: &[u8], short_tags: bool) -> Option<Arc<Entry>> {
    let _arena = crate::mem::pause();
    let cache = CACHE.read().unwrap_or_else(|e| e.into_inner());
    let entry = cache.entries.get(filename)?;
    if entry.entry.short_tags != short_tags || entry.entry.source != src {
        return None;
    }
    let clock = CACHE_CLOCK
        .fetch_add(1, Ordering::Relaxed)
        .saturating_add(1);
    entry.used.store(clock, Ordering::Relaxed);
    Some(entry.entry.clone())
}

fn store(filename: &[u8], entry: Arc<Entry>, bytes: usize) {
    let bytes = bytes.saturating_add(filename.len() + std::mem::size_of::<Cached>());
    if bytes > MAX_BYTES {
        STAT_BYPASSES.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let _arena = crate::mem::pause();
    let mut cache = CACHE.write().unwrap_or_else(|e| e.into_inner());
    if let Some(old) = cache.entries.remove(filename) {
        cache.bytes -= old.bytes;
    }
    while cache.bytes + bytes > MAX_BYTES || cache.entries.len() >= MAX_ENTRIES {
        let key = cache
            .entries
            .iter()
            .min_by_key(|(_, e)| e.used.load(Ordering::Relaxed))
            .map(|(k, _)| k.clone())
            .unwrap();
        cache.bytes -= cache.entries.remove(&key).unwrap().bytes;
        STAT_EVICTIONS.fetch_add(1, Ordering::Relaxed);
    }
    let used = CACHE_CLOCK
        .fetch_add(1, Ordering::Relaxed)
        .saturating_add(1);
    crate::source_cache::evict(&entry.source, entry.short_tags);
    cache.bytes += bytes;
    cache.entries.insert(
        filename.to_vec(),
        Cached {
            entry,
            bytes,
            used: AtomicU64::new(used),
        },
    );
}

/// Stat fingerprint for fast FPM compiled-file validation without reading file contents.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct StatKey {
    pub mtime_sec: i64,
    pub mtime_nsec: i64,
    pub ctime_sec: i64,
    pub ctime_nsec: i64,
    pub len: u64,
    pub ino: u64,
}

impl StatKey {
    #[cfg(unix)]
    pub(crate) fn from_metadata(md: &std::fs::Metadata) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        if !md.is_file() {
            return None;
        }
        Some(Self {
            mtime_sec: md.mtime(),
            mtime_nsec: md.mtime_nsec(),
            ctime_sec: md.ctime(),
            ctime_nsec: md.ctime_nsec(),
            len: md.len(),
            ino: md.ino(),
        })
    }

    #[cfg(not(unix))]
    pub(crate) fn from_metadata(_md: &std::fs::Metadata) -> Option<Self> {
        None
    }
}

const WORKER_REVALIDATE_FREQ: std::time::Duration = std::time::Duration::from_secs(2);

struct WorkerEntry {
    stat: StatKey,
    path_epoch: u64,
    checked_at: std::time::Instant,
    revalidate_on_hit: bool,
    short_tags: bool,
    relax_missing_class: bool,
    reads: Vec<Read>,
    bindings: Vec<(Vec<u8>, Vec<u8>)>,
    globals: Vec<Vec<u8>>,
    exec_mode: ExecMode,
    file: CompiledFile,
    op_arrays: Vec<OpArrayRef>,
    funcs_with_statics: Vec<FuncRef>,
    dirty: bool,
}

const MAX_CLASS_VARIANTS: usize = 4;

/// Keep recent link results when requests load classes in different
/// orders. Only the active result can be dirty. Pin it until request reset so
/// the dirty queue can identify it by declaration (or builtin name) alone.
struct ClassVariants<T> {
    active: T,
    // Oldest first. The common single-order case needs no allocation.
    older: Vec<T>,
    dirty: bool,
}

impl<T> ClassVariants<T> {
    fn new(active: T) -> Self {
        Self {
            active,
            older: Vec::new(),
            dirty: true,
        }
    }

    fn select(&mut self, matches: impl Fn(&T) -> bool) -> Option<&T> {
        if self.dirty {
            return None;
        }
        if !matches(&self.active) {
            let index = self.older.iter().rposition(matches)?;
            let hit = self.older.remove(index);
            self.older.push(std::mem::replace(&mut self.active, hit));
        }
        self.dirty = true;
        Some(&self.active)
    }

    /// Return the number of additional entries charged to the worker.
    fn replace(&mut self, value: T, can_grow: bool) -> usize {
        debug_assert!(!self.dirty);
        let old = std::mem::replace(&mut self.active, value);
        self.dirty = true;
        if can_grow && self.older.len() + 1 < MAX_CLASS_VARIANTS {
            self.older.push(old);
            return 1;
        }
        if !self.older.is_empty() {
            self.older.remove(0);
            self.older.push(old);
        }
        0
    }
}

struct LinkedClass {
    // Keep a single declaration owner so cold includes can be reclaimed.
    decl: ClassDeclRef,
    variants: ClassVariants<LinkedClassEntry>,
}

struct LinkedClassEntry {
    ce: std::rc::Rc<crate::class::ClassEntry>,
    parent_ptr: Option<*const crate::class::ClassEntry>,
    direct_ifaces: Vec<*const crate::class::ClassEntry>,
    traits: Vec<*const crate::class::ClassEntry>,
    funcs_with_statics: Vec<FuncRef>,
    has_expr_consts: bool,
    has_dynamic_defaults: bool,
}

struct BuiltinClassEntry {
    ce: std::rc::Rc<crate::class::ClassEntry>,
    parent_lc: Option<Vec<u8>>,
    iface_lcs: Vec<Vec<u8>>,
}

#[derive(Default)]
struct WorkerCache {
    epoch: u64,
    entries: crate::array::FastHashMap<Vec<u8>, WorkerEntry>,
    dirty_keys: Vec<Vec<u8>>,
    linked_classes: crate::array::FastHashMap<*const crate::compile::ClassDecl, LinkedClass>,
    linked_spares: usize,
    dirty_classes: Vec<*const crate::compile::ClassDecl>,
    builtin_classes: crate::array::FastHashMap<Vec<u8>, ClassVariants<BuiltinClassEntry>>,
    dirty_builtins: Vec<Vec<u8>>,
}

impl WorkerCache {
    fn clear_files(&mut self) {
        self.entries.clear();
        self.dirty_keys.clear();
        self.linked_classes.clear();
        self.linked_spares = 0;
        self.dirty_classes.clear();
    }

    fn sync_epoch(&mut self, epoch: u64) {
        if self.epoch != epoch {
            self.clear_files();
            self.builtin_classes.clear();
            self.dirty_builtins.clear();
            self.epoch = epoch;
        }
    }
}

thread_local! {
    static WORKER_CACHE: RefCell<WorkerCache> = RefCell::new(WorkerCache::default());
}

fn collect_op_array_handles(
    oa: &OpArrayRef,
    op_arrays: &mut Vec<OpArrayRef>,
    funcs_with_statics: &mut Vec<FuncRef>,
) {
    op_arrays.push(oa.clone());
    for f in &oa.funcs {
        collect_func_handles(f, op_arrays, funcs_with_statics);
    }
    for c in &oa.classes {
        collect_class_handles(c, op_arrays, funcs_with_statics);
    }
}

fn collect_func_handles(
    f: &FuncRef,
    op_arrays: &mut Vec<OpArrayRef>,
    funcs_with_statics: &mut Vec<FuncRef>,
) {
    if let FuncBody::User(oa) = &f.body {
        if !oa.statics.is_empty() {
            funcs_with_statics.push(f.clone());
        }
        collect_op_array_handles(oa, op_arrays, funcs_with_statics);
    }
}

fn collect_class_handles(
    c: &ClassDeclRef,
    op_arrays: &mut Vec<OpArrayRef>,
    funcs_with_statics: &mut Vec<FuncRef>,
) {
    for m in &c.methods {
        collect_func_handles(m, op_arrays, funcs_with_statics);
    }
    for p in &c.props {
        for hook in p.hooks.iter().flatten() {
            collect_func_handles(hook, op_arrays, funcs_with_statics);
        }
    }
}

fn collect_worker_handles(file: &CompiledFile) -> (Vec<OpArrayRef>, Vec<FuncRef>) {
    let mut op_arrays = Vec::new();
    let mut funcs_with_statics = Vec::new();
    collect_op_array_handles(&file.main, &mut op_arrays, &mut funcs_with_statics);
    for f in &file.functions {
        collect_func_handles(f, &mut op_arrays, &mut funcs_with_statics);
    }
    for c in &file.classes {
        collect_class_handles(c, &mut op_arrays, &mut funcs_with_statics);
    }
    (op_arrays, funcs_with_statics)
}

/// Fast thread-local lookup for FPM workers: reuses thread-local
/// `OpArrayRef`/`FuncRef`/`ClassDeclRef` with zero file read, zero
/// `script_encoding`, zero template thaw, and 2-second stat revalidation
/// except for entries that need a stat check on every hit.
pub(crate) fn lookup_worker_fast(
    env: &dyn CompileEnv,
    filename: &[u8],
    path: &std::path::Path,
    short_tags: bool,
) -> Option<(CompiledFile, ExecMode)> {
    let epoch = WORKER_GEN.load(Ordering::Acquire);
    let now = std::time::Instant::now();
    let result = WORKER_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.sync_epoch(epoch);
        let entry = cache.entries.get_mut(filename)?;
        if entry.short_tags != short_tags {
            return None;
        }
        // A path invalidation can mean a different file occupies the same name
        // even within the worker's normal revalidation interval.
        let path_epoch = crate::builtins::fs::fast_path_epoch();
        if entry.revalidate_on_hit
            || entry.path_epoch != path_epoch
            || now.duration_since(entry.checked_at) >= WORKER_REVALIDATE_FREQ
        {
            let stat = std::fs::metadata(path)
                .ok()
                .and_then(|md| StatKey::from_metadata(&md))?;
            if entry.stat != stat {
                return None;
            }
            entry.path_epoch = path_epoch;
            entry.checked_at = now;
        }
        if entry.dirty && !entry.funcs_with_statics.is_empty() {
            return None;
        }
        let relax = entry.relax_missing_class;
        if !entry.reads.iter().all(|read| {
            if relax && matches!(read, Read::Class(_, false)) {
                return true;
            }
            read.matches(env)
        }) {
            return None;
        }
        for (const_name, expected_bytes) in &entry.bindings {
            match env.ct_eval_const(const_name) {
                Some(Zval::Str(s)) if s.as_bytes() == expected_bytes.as_slice() => {}
                _ => return None,
            }
        }
        let already_dirty = entry.dirty;
        entry.dirty = true;
        let out = (entry.file.clone(), entry.exec_mode, entry.globals.clone());
        if !already_dirty {
            let _arena = crate::mem::pause();
            cache.dirty_keys.push(filename.to_vec());
        }
        Some(out)
    });
    let (file, exec_mode, globals) = result?;
    for name in &globals {
        env.auto_global(name);
    }
    record_hit();
    Some((file, exec_mode))
}

/// Populate the current FPM worker thread's cache from the shared `CACHE` entry.
pub(crate) fn store_worker_from_cache(
    env: &dyn CompileEnv,
    filename: &[u8],
    stat: StatKey,
    path_epoch: u64,
    short_tags: bool,
    src: &[u8],
) {
    let Some(entry) = lookup(filename, src, short_tags) else {
        return;
    };
    // Only reuse the immutable template for sparse literals. Keeping the
    // instantiated graph below would move its allocations out of the request
    // and change when edits to previously uncached files become visible.
    let reuse = entry.template.worker_reuse();
    if reuse == WorkerReuse::RequestOnly {
        return;
    }
    let Some(bound_strs) = bind_strings(&entry, env) else {
        return;
    };
    let _arena = crate::mem::pause();
    let bindings: Vec<(Vec<u8>, Vec<u8>)> = entry
        .bindings
        .iter()
        .zip(&bound_strs)
        .map(|(b, s)| (b.name.clone(), s.as_bytes().to_vec()))
        .collect();
    let file = entry.template.instantiate(&bound_strs);
    let exec_mode = classify_exec_mode(&file.main);
    let relax_missing_class = exec_mode == ExecMode::DeclOnly && !entry.template.has_hoisted();
    let (op_arrays, funcs_with_statics) = collect_worker_handles(&file);
    let epoch = WORKER_GEN.load(Ordering::Acquire);
    let now = std::time::Instant::now();
    WORKER_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.sync_epoch(epoch);
        if cache.entries.len() >= MAX_ENTRIES && !cache.entries.contains_key(filename) {
            cache.clear_files();
        }
        cache.entries.insert(
            filename.to_vec(),
            WorkerEntry {
                stat,
                path_epoch,
                checked_at: now,
                revalidate_on_hit: reuse == WorkerReuse::Revalidate,
                short_tags,
                relax_missing_class,
                reads: entry.reads.clone(),
                bindings,
                globals: entry.globals.clone(),
                exec_mode,
                file,
                op_arrays,
                funcs_with_statics,
                dirty: false,
            },
        );
    });
}

/// Look up a previously linked `ClassEntry` on this FPM worker thread whose
/// declaration, `ClassId`, parent, direct interfaces, and traits all match.
pub(crate) fn lookup_linked_class(
    decl: &crate::compile::ClassDecl,
    id: crate::class::ClassId,
    parent: Option<&std::rc::Rc<crate::class::ClassEntry>>,
    direct_ifaces: &[std::rc::Rc<crate::class::ClassEntry>],
    traits: &[std::rc::Rc<crate::class::ClassEntry>],
) -> Option<std::rc::Rc<crate::class::ClassEntry>> {
    let key = std::ptr::from_ref(decl);
    let parent_ptr = parent.map(std::rc::Rc::as_ptr);
    let epoch = WORKER_GEN.load(Ordering::Acquire);
    WORKER_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.sync_epoch(epoch);
        let class = cache.linked_classes.get_mut(&key)?;
        let entry = class.variants.select(|entry| {
            entry.ce.id == id
                && entry.parent_ptr == parent_ptr
                && entry
                    .direct_ifaces
                    .iter()
                    .copied()
                    .eq(direct_ifaces.iter().map(std::rc::Rc::as_ptr))
                && entry
                    .traits
                    .iter()
                    .copied()
                    .eq(traits.iter().map(std::rc::Rc::as_ptr))
        })?;
        let ce = entry.ce.clone();
        let _arena = crate::mem::pause();
        cache.dirty_classes.push(key);
        Some(ce)
    })
}

/// Save a freshly linked `ClassEntry` into this FPM worker thread's cache.
pub(crate) fn store_linked_class(
    decl: &ClassDeclRef,
    ce: &std::rc::Rc<crate::class::ClassEntry>,
    parent: Option<&std::rc::Rc<crate::class::ClassEntry>>,
    direct_ifaces: &[std::rc::Rc<crate::class::ClassEntry>],
    traits: &[std::rc::Rc<crate::class::ClassEntry>],
) {
    let key = std::ptr::from_ref(&**decl);
    let _arena = crate::mem::pause();
    let mut funcs_with_statics = Vec::new();
    for m in ce.methods.values() {
        if let FuncBody::User(oa) = &m.body
            && !oa.statics.is_empty()
        {
            funcs_with_statics.push(m.clone());
        }
    }
    let epoch = WORKER_GEN.load(Ordering::Acquire);
    WORKER_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.sync_epoch(epoch);
        // Count every variant against the worker's existing link budget.
        let room = cache.linked_classes.len() + cache.linked_spares < MAX_ENTRIES;
        let has_expr_consts = ce.consts.values().any(|c| c.expr.is_some());
        let has_dynamic_defaults = ce.props.values().any(|p| {
            !p.is_static()
                && p.default
                    .borrow()
                    .as_ref()
                    .is_some_and(|e| !matches!(e, crate::constexpr::CExpr::Lit(_)))
        });
        let entry = LinkedClassEntry {
            ce: ce.clone(),
            parent_ptr: parent.map(std::rc::Rc::as_ptr),
            direct_ifaces: direct_ifaces.iter().map(std::rc::Rc::as_ptr).collect(),
            traits: traits.iter().map(std::rc::Rc::as_ptr).collect(),
            funcs_with_statics,
            has_expr_consts,
            has_dynamic_defaults,
        };
        if let Some(class) = cache.linked_classes.get_mut(&key) {
            if class.variants.dirty {
                return;
            }
            let added = class.variants.replace(entry, room);
            cache.linked_spares += added;
        } else if room {
            cache.linked_classes.insert(
                key,
                LinkedClass {
                    decl: decl.clone(),
                    variants: ClassVariants::new(entry),
                },
            );
        } else {
            return;
        }
        cache.dirty_classes.push(key);
    });
}

pub(crate) type BuiltinClassDeps = (ZStr, Option<Vec<u8>>, Vec<Vec<u8>>);

/// Return the expected `ClassId`, name, parent, and interface lowercase names
/// of a cached builtin class if its `ClassId` matches `next_id`.
pub(crate) fn lookup_builtin_class_deps(
    lc: &[u8],
    next_id: crate::class::ClassId,
) -> Option<BuiltinClassDeps> {
    let epoch = WORKER_GEN.load(Ordering::Acquire);
    WORKER_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.sync_epoch(epoch);
        let variants = cache.builtin_classes.get(lc)?;
        if variants.dirty {
            return None;
        }
        // Loading dependencies may reenter the cache. Only select and pin
        // a variant once all of its live dependencies have been checked.
        let entry = std::iter::once(&variants.active)
            .chain(variants.older.iter().rev())
            .find(|entry| entry.ce.id == next_id)?;
        Some((
            entry.ce.name.clone(),
            entry.parent_lc.clone(),
            entry.iface_lcs.clone(),
        ))
    })
}

/// Look up a previously linked builtin `ClassEntry` whose `ClassId`, parent,
/// and interfaces match the current request's live entries.
#[allow(
    clippy::mutable_key_type,
    reason = "ZStr hashes only its immutable byte content, not its cached hash cell"
)]
pub(crate) fn lookup_builtin_class(
    lc: &[u8],
    next_id: crate::class::ClassId,
    parent: Option<&std::rc::Rc<crate::class::ClassEntry>>,
    live_classes: &crate::array::FastHashMap<ZStr, std::rc::Rc<crate::class::ClassEntry>>,
) -> Option<std::rc::Rc<crate::class::ClassEntry>> {
    let parent_ptr = parent.map(std::rc::Rc::as_ptr);
    WORKER_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        let entry = cache.builtin_classes.get_mut(lc)?.select(|entry| {
            entry.ce.id == next_id
                && entry.ce.parent.as_ref().map(std::rc::Rc::as_ptr) == parent_ptr
                && entry.ce.interfaces.iter().all(|ic| {
                    live_classes
                        .get(&ic.lcname)
                        .is_some_and(|live| std::rc::Rc::ptr_eq(ic, live))
                })
        })?;
        let ce = entry.ce.clone();
        let _arena = crate::mem::pause();
        cache.dirty_builtins.push(lc.to_vec());
        Some(ce)
    })
}

/// Save a freshly linked builtin `ClassEntry` into this FPM worker's cache.
pub(crate) fn store_builtin_class(lc: &[u8], ce: &std::rc::Rc<crate::class::ClassEntry>) {
    let _arena = crate::mem::pause();
    let parent_lc = ce.parent.as_ref().map(|p| p.lcname.as_bytes().to_vec());
    // Load interfaces in original ascending ClassId order (internal classes
    // reverse `ce.interfaces` during inheritance, so iterating `ce.interfaces`
    // directly would swap ClassIds on the next request).
    let mut ifaces_by_id: Vec<(crate::class::ClassId, Vec<u8>)> = ce
        .interfaces
        .iter()
        .map(|i| (i.id, i.lcname.as_bytes().to_vec()))
        .collect();
    ifaces_by_id.sort_by_key(|(id, _)| *id);
    let iface_lcs: Vec<Vec<u8>> = ifaces_by_id.into_iter().map(|(_, n)| n).collect();
    let epoch = WORKER_GEN.load(Ordering::Acquire);
    WORKER_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.sync_epoch(epoch);
        let entry = BuiltinClassEntry {
            ce: ce.clone(),
            parent_lc,
            iface_lcs,
        };
        if let Some(variants) = cache.builtin_classes.get_mut(lc) {
            if variants.dirty {
                return;
            }
            variants.replace(entry, true);
        } else {
            cache
                .builtin_classes
                .insert(lc.to_vec(), ClassVariants::new(entry));
        }
        cache.dirty_builtins.push(lc.to_vec());
    });
}

/// Clear per-request runtime caches, linked class mutable state, and static
/// variables on any worker-cached files/classes touched during the finished
/// request. Called at request teardown before `object::reset_store()`.
pub(crate) fn reset_worker_request() {
    flush_local_hits();
    WORKER_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if !cache.dirty_builtins.is_empty() {
            let keys = std::mem::take(&mut cache.dirty_builtins);
            for key in keys {
                if let Some(variants) = cache.builtin_classes.get_mut(&key) {
                    variants.dirty = false;
                    let ce = &variants.active.ce;
                    if ce.statics_ready.replace(false) {
                        for cell in &ce.statics {
                            *cell.borrow_mut() = Zval::Undef;
                        }
                    }
                    if ce.defaults_ready.replace(false) {
                        for slot in ce.defaults.borrow_mut().iter_mut() {
                            *slot = Zval::Undef;
                        }
                    }
                }
            }
        }
        if !cache.dirty_classes.is_empty() {
            let keys = std::mem::take(&mut cache.dirty_classes);
            for key in keys {
                if let Some(class) = cache.linked_classes.get_mut(&key) {
                    class.variants.dirty = false;
                    let entry = &class.variants.active;
                    let ce = &entry.ce;
                    if ce.statics_ready.replace(false) {
                        for cell in &ce.statics {
                            *cell.borrow_mut() = Zval::Undef;
                        }
                    }
                    if entry.has_dynamic_defaults && ce.defaults_ready.replace(false) {
                        for slot in ce.defaults.borrow_mut().iter_mut() {
                            *slot = Zval::Undef;
                        }
                    }
                    if entry.has_expr_consts {
                        for c in ce.consts.values() {
                            if c.expr.is_some() {
                                *c.value.borrow_mut() = Zval::Undef;
                                c.evaluating.set(false);
                            }
                        }
                    }
                    if ce.backed_ok.replace(false) || !ce.enum_cases.borrow().is_empty() {
                        ce.enum_cases.borrow_mut().clear();
                    }
                    for f in &entry.funcs_with_statics {
                        *f.statics.borrow_mut() = crate::value_buffer::ValueBuffer::new();
                    }
                    // A cold include runs a separate declaration graph. Once
                    // only this entry owns its key, that key cannot be used
                    // by a future request.
                    if class.decl.is_sole_owner() {
                        let spares = class.variants.older.len();
                        cache.linked_classes.remove(&key);
                        cache.linked_spares -= spares;
                    }
                }
            }
        }
        if cache.dirty_keys.is_empty() {
            return;
        }
        let keys = std::mem::take(&mut cache.dirty_keys);
        for key in keys {
            if let Some(entry) = cache.entries.get_mut(&key) {
                entry.dirty = false;
                for oa in &entry.op_arrays {
                    oa.clear_runtime_caches();
                }
                for f in &entry.funcs_with_statics {
                    *f.statics.borrow_mut() = crate::value_buffer::ValueBuffer::new();
                }
            }
        }
    });
}

/// Fast-path lookup in the shared compiled cache before parsing source into an AST.
pub(crate) fn lookup_cached(
    env: &dyn CompileEnv,
    filename: &[u8],
    src: &[u8],
    short_tags: bool,
) -> Option<CompiledFile> {
    lookup(filename, src, short_tags)?.instantiate_cached(env)
}

impl Entry {
    pub(crate) fn has_encoding_declare(&self) -> bool {
        *self
            .encoding_candidate
            .get_or_init(|| crate::vm::include::has_encoding_declare(&self.source, self.short_tags))
    }

    pub(crate) fn instantiate_cached(&self, env: &dyn CompileEnv) -> Option<CompiledFile> {
        // No lock is held while querying the request or allocating its code.
        if !self.reads.iter().all(|read| read.matches(env)) {
            return None;
        }
        let bindings = bind_strings(self, env)?;
        for name in &self.globals {
            env.auto_global(name);
        }
        record_hit();
        Some(self.template.instantiate(&bindings))
    }
}

fn freeze_entry(
    recorder: &Recorder<'_>,
    file: &CompiledFile,
    src: &[u8],
    short_tags: bool,
) -> Option<Entry> {
    let _arena = crate::mem::pause();
    let strings = recorder.strings.borrow();
    let buffers: Vec<_> = strings.iter().map(|(_, s)| s.clone()).collect();
    let template = Template::freeze(file, &buffers)?;
    let mut aliases = HashMap::new();
    let bindings = strings
        .iter()
        .enumerate()
        .map(|(i, (name, s))| {
            let ptr = s.buffer_identity();
            StringBinding {
                name: name.clone(),
                utf8: s.is_valid_utf8(),
                interned: s.is_interned(),
                alias: *aliases.entry(ptr).or_insert(i),
            }
        })
        .collect();
    let mut seen = HashSet::new();
    let reads = recorder
        .reads
        .borrow()
        .iter()
        .filter(|r| seen.insert((*r).clone()))
        .cloned()
        .collect();
    let mut seen = HashSet::new();
    let globals = recorder
        .globals
        .borrow()
        .iter()
        .filter(|g| seen.insert((*g).clone()))
        .cloned()
        .collect();
    Some(Entry {
        bindings,
        source: src.to_vec(),
        short_tags,
        encoding_candidate: OnceLock::new(),
        template,
        reads,
        globals,
    })
}

pub(crate) fn compile_for_index(
    env: &dyn CompileEnv,
    prog: &php_ast::Program,
    filename: &[u8],
    src: &[u8],
    short_tags: bool,
) -> CResult<(
    CompiledFile,
    crate::compile::CompileWarnings,
    Option<Arc<CompiledEntry>>,
)> {
    STAT_MISSES.fetch_add(1, Ordering::Relaxed);
    let started = std::time::Instant::now();
    let recorder = Recorder {
        strings: RefCell::new(Vec::new()),
        env,
        reads: RefCell::new(Vec::new()),
        globals: RefCell::new(Vec::new()),
        supported: Cell::new(true),
    };
    let rtd = crate::compile::rtd_key();
    let (file, warnings) =
        crate::compile::compile(&recorder, prog, filename, src, false, short_tags)?;
    let elapsed_ns = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
    STAT_COMPILE_NS.fetch_add(elapsed_ns, Ordering::Relaxed);
    let cached =
        if warnings.is_empty() && recorder.supported.get() && rtd == crate::compile::rtd_key() {
            let exec_mode = classify_exec_mode(&file.main);
            // Index-cached entries are keyed by FileId (plus optional mtime check),
            // so we do not retain a duplicate copy of the raw PHP source bytes.
            let entry = freeze_entry(&recorder, &file, &[], short_tags);
            entry.map(|entry| Arc::new(CompiledEntry { entry, exec_mode }))
        } else {
            None
        };
    Ok((file, warnings, cached))
}

pub(crate) fn compile_for_opcache(
    env: &dyn CompileEnv,
    prog: &php_ast::Program,
    filename: &[u8],
    src: &[u8],
    short_tags: bool,
    need_opcache_entry: bool,
) -> CResult<(
    CompiledFile,
    crate::compile::CompileWarnings,
    Option<Arc<CompiledEntry>>,
)> {
    STAT_MISSES.fetch_add(1, Ordering::Relaxed);
    let started = std::time::Instant::now();
    let recorder = Recorder {
        strings: RefCell::new(Vec::new()),
        env,
        reads: RefCell::new(Vec::new()),
        globals: RefCell::new(Vec::new()),
        supported: Cell::new(true),
    };
    let rtd = crate::compile::rtd_key();
    let (file, warnings) =
        crate::compile::compile(&recorder, prog, filename, src, false, short_tags)?;
    let elapsed_ns = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
    STAT_COMPILE_NS.fetch_add(elapsed_ns, Ordering::Relaxed);
    let mut opcache_entry = None;
    if warnings.is_empty() && recorder.supported.get() && rtd == crate::compile::rtd_key() {
        if let Some(entry) = freeze_entry(&recorder, &file, src, short_tags) {
            let bytes = {
                let _arena = crate::mem::pause();
                retained_bytes(&entry)
            };
            store(filename, Arc::new(entry), bytes);
        } else {
            STAT_BYPASSES.fetch_add(1, Ordering::Relaxed);
        }
        if need_opcache_entry {
            let exec_mode = classify_exec_mode(&file.main);
            if let Some(entry) = freeze_entry(&recorder, &file, &[], short_tags) {
                opcache_entry = Some(Arc::new(CompiledEntry { entry, exec_mode }));
            }
        }
    } else {
        STAT_BYPASSES.fetch_add(1, Ordering::Relaxed);
    }
    Ok((file, warnings, opcache_entry))
}

pub(crate) fn compile(
    env: &dyn CompileEnv,
    prog: &php_ast::Program,
    filename: &[u8],
    src: &[u8],
    short_tags: bool,
) -> Output {
    if let Some(file) = lookup_cached(env, filename, src, short_tags) {
        return Ok((file, Vec::new()));
    }
    STAT_MISSES.fetch_add(1, Ordering::Relaxed);
    let started = std::time::Instant::now();
    let recorder = Recorder {
        strings: RefCell::new(Vec::new()),
        env,
        reads: RefCell::new(Vec::new()),
        globals: RefCell::new(Vec::new()),
        supported: Cell::new(true),
    };
    let rtd = crate::compile::rtd_key();
    let result = crate::compile::compile(&recorder, prog, filename, src, false, short_tags);
    let elapsed_ns = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
    STAT_COMPILE_NS.fetch_add(elapsed_ns, Ordering::Relaxed);
    if let Ok((file, warnings)) = &result {
        if warnings.is_empty()
            && recorder.supported.get()
            && rtd == crate::compile::rtd_key()
            && let Some(entry) = freeze_entry(&recorder, file, src, short_tags)
        {
            let bytes = {
                let _arena = crate::mem::pause();
                retained_bytes(&entry)
            };
            store(filename, Arc::new(entry), bytes);
        } else {
            STAT_BYPASSES.fetch_add(1, Ordering::Relaxed);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Env {
        value: Cell<i64>,
        globals: Cell<usize>,
        exists: Cell<bool>,
        builtin: Cell<bool>,
    }
    impl CompileEnv for Env {
        fn class_exists(&self, _: &[u8]) -> bool {
            self.exists.get()
        }
        fn function_exists(&self, _: &[u8]) -> bool {
            self.exists.get()
        }
        fn function_is_builtin(&self, _: &[u8]) -> bool {
            self.builtin.get()
        }
        fn ct_eval_const(&self, n: &[u8]) -> Option<Zval> {
            (n == b"CACHE_VALUE").then(|| Zval::Long(self.value.get()))
        }
        fn auto_global(&self, _: &[u8]) {
            self.globals.set(self.globals.get() + 1);
        }
    }
    fn run(env: &dyn CompileEnv, name: &[u8], src: &[u8], short: bool) -> Output {
        let ast = php_parser::parse_with(src, short).unwrap();
        compile(env, &ast, name, src, short)
    }

    #[test]
    fn linked_class_cache_releases_declarations_from_cold_includes() {
        let env = Env::default();
        let name = b"cache-linked-class-lifetime.php";
        let src = b"<?php class CachedLibraryClass {}";
        let (cold, _) = run(&env, name, src, false).unwrap();
        let worker = lookup_cached(&env, name, src, false).unwrap();
        let cold_key = std::ptr::from_ref(&*cold.classes[0]);
        assert_ne!(cold_key, std::ptr::from_ref(&*worker.classes[0]));

        let link = |decl: &ClassDeclRef| {
            let mut vm = crate::Vm::new_for("fpm-fcgi");
            vm.fpm_fast_cache = true;
            vm.declare_class_ref(decl, true).unwrap()
        };
        link(&cold.classes[0]);
        WORKER_CACHE.with(|cell| assert!(cell.borrow().linked_classes.contains_key(&cold_key)));
        drop(cold);
        crate::reset_thread_state();
        WORKER_CACHE.with(|cell| assert!(!cell.borrow().linked_classes.contains_key(&cold_key)));

        let decl = &worker.classes[0];
        let linked = link(decl);
        crate::reset_thread_state();
        assert!(std::rc::Rc::ptr_eq(&linked, &link(decl)));
        crate::reset_thread_state();
    }

    #[test]
    fn worker_reuses_both_class_orders_and_releases_their_declaration() {
        use std::rc::Rc;

        let (file, _) = run(
            &Env::default(),
            b"cache-class-order.php",
            b"<?php class CachedTarget {} class Shift {}",
            false,
        )
        .unwrap();
        let key = std::ptr::from_ref(&*file.classes[0]);
        let link = |shift| {
            let mut vm = crate::Vm::new_for("fpm-fcgi");
            vm.fpm_fast_cache = true;
            let start = crate::class::class_count();
            if shift {
                vm.declare_class_ref(&file.classes[1], true).unwrap();
            }
            let target = vm.declare_class_ref(&file.classes[0], true).unwrap();
            // Neither cold nor warm links need to materialize Iterator.
            assert_eq!(crate::class::class_count(), start + 1 + usize::from(shift));
            let builtin = vm.find_class(b"ArrayIterator").unwrap();
            (target, builtin)
        };

        let a = link(false);
        crate::reset_thread_state();
        let b = link(true);
        crate::reset_thread_state();
        assert_ne!(a.0.id, b.0.id);
        assert_ne!(a.1.id, b.1.id);
        for (shift, expected) in [(false, &a), (true, &b)] {
            let (target, builtin) = link(shift);
            assert!(Rc::ptr_eq(&expected.0, &target));
            assert!(Rc::ptr_eq(&expected.1, &builtin));
            crate::reset_thread_state();
        }
        link(false);
        drop(file);
        crate::reset_thread_state();
        WORKER_CACHE.with(|cell| {
            let cache = cell.borrow();
            assert!(!cache.linked_classes.contains_key(&key));
            assert_eq!(cache.linked_spares, 0);
        });
    }

    #[test]
    fn class_variants_pin_the_active_result_and_evict_the_least_recent() {
        let mut variants = ClassVariants::new(1);
        variants.dirty = false;
        variants.replace(2, true);
        assert_eq!(variants.select(|&n| n == 1), None);
        assert_eq!(variants.active, 2);
        variants.dirty = false;
        assert_eq!(variants.select(|&n| n == 1), Some(&1));
        for n in 3..=MAX_CLASS_VARIANTS + 1 {
            variants.dirty = false;
            assert_eq!(
                variants.replace(n, true),
                usize::from(n <= MAX_CLASS_VARIANTS)
            );
        }
        variants.dirty = false;
        assert_eq!(variants.select(|&n| n == 2), None);
        assert_eq!(variants.select(|&n| n == 1), Some(&1));

        let mut full = ClassVariants::new(1);
        full.dirty = false;
        assert_eq!(full.replace(2, false), 0);
        assert!(full.older.is_empty());
    }

    #[test]
    fn hit_is_fresh_and_guards_constants_and_function_declarations() {
        let env = Env::default();
        let name = b"cache-dependencies-test.php";
        let src = b"<?php function f() { static $n = 0; return ++$n; } echo CACHE_VALUE;";
        let (a, _) = run(&env, name, src, true).unwrap();
        let entry = lookup(name, src, true).unwrap();
        let (b, _) = run(&env, name, src, true).unwrap();
        assert!(Arc::ptr_eq(&entry, &lookup(name, src, true).unwrap()));
        assert!(!crate::opcode::OpArrayRef::ptr_eq(&a.main, &b.main));
        a.functions[0].statics.borrow_mut().push(Zval::Long(9));
        assert!(b.functions[0].statics.borrow().is_empty());
        env.value.set(42);
        let (c, _) = run(&env, name, src, true).unwrap();
        assert!(c.main.literals.iter().any(|v| matches!(v, Zval::Long(42))));
        assert!(!Arc::ptr_eq(&entry, &lookup(name, src, true).unwrap()));
        env.exists.set(true);
        assert!(run(&env, name, src, true).is_err());
    }
    #[test]
    fn internal_function_identity_is_a_compile_dependency() {
        let env = Env::default();
        env.exists.set(true);
        let name = b"cache-internal-function-test.php";
        let src = b"<?php is_array($a);";
        let (normal, _) = run(&env, name, src, true).unwrap();
        let old = lookup(name, src, true).unwrap();
        assert!(
            !normal
                .main
                .ops
                .iter()
                .any(|op| op.code == crate::opcode::Opcode::TypeCheck)
        );
        env.builtin.set(true);
        let (special, _) = run(&env, name, src, true).unwrap();
        assert!(
            special
                .main
                .ops
                .iter()
                .any(|op| op.code == crate::opcode::Opcode::TypeCheck)
        );
        assert!(!Arc::ptr_eq(&old, &lookup(name, src, true).unwrap()));
        env.builtin.set(false);
        let (normal, _) = run(&env, name, src, true).unwrap();
        assert!(
            !normal
                .main
                .ops
                .iter()
                .any(|op| op.code == crate::opcode::Opcode::TypeCheck)
        );
    }

    #[test]
    fn inherited_signature_is_a_compile_dependency() {
        struct ParentEnv(RefCell<FuncRef>);
        impl CompileEnv for ParentEnv {
            fn class_exists(&self, name: &[u8]) -> bool {
                matches!(name, b"parenttype" | b"knownresult")
            }
            fn function_exists(&self, _: &[u8]) -> bool {
                false
            }
            fn inherited_methods(&self, class: &[u8], names: &[&[u8]]) -> Vec<Option<FuncRef>> {
                assert_eq!(class, b"parenttype");
                assert_eq!(names, [b"method"]);
                vec![Some(self.0.borrow().clone())]
            }
        }
        let parent_method = |src: &[u8]| {
            let ast = php_parser::parse(src).unwrap();
            let (file, _) =
                crate::compile::compile(&Env::default(), &ast, b"parent.php", src, false, false)
                    .unwrap();
            file.classes[0].methods[0].clone()
        };
        let env = ParentEnv(RefCell::new(parent_method(
            b"<?php class ParentType { function method(): mixed {} }",
        )));
        let name = b"cache-inherited-signature.php";
        let source = b"<?php class ChildType extends ParentType { function method(): Missing {} }";
        let (early, _) = run(&env, name, source, false).unwrap();
        let entry = lookup(name, source, false).unwrap();
        assert_eq!(early.classes.len(), 1);
        run(&env, name, source, false).unwrap();
        assert!(Arc::ptr_eq(&entry, &lookup(name, source, false).unwrap()));

        env.0.replace(parent_method(
            b"<?php class ParentType { function method(): KnownResult {} }",
        ));
        let (deferred, _) = run(&env, name, source, false).unwrap();
        assert!(deferred.classes.is_empty());
        assert!(
            deferred
                .main
                .ops
                .iter()
                .any(|op| op.code == Opcode::DeclareClass)
        );
        assert!(!Arc::ptr_eq(&entry, &lookup(name, source, false).unwrap()));
        env.0.replace(parent_method(
            b"<?php class ParentType { function method(): MISSING|Other {} }",
        ));
        let (early, _) = run(&env, name, source, false).unwrap();
        assert_eq!(early.classes.len(), 1);

        env.0.replace(parent_method(
            b"<?php class ParentType { function method(Missing $value) {} }",
        ));
        let (deferred, _) = run(
            &env,
            b"cache-inherited-parameter.php",
            b"<?php class ChildType extends ParentType { function method(object $value) {} }",
            false,
        )
        .unwrap();
        assert!(deferred.classes.is_empty());
        assert!(
            deferred
                .main
                .ops
                .iter()
                .any(|op| op.code == Opcode::DeclareClass)
        );
    }

    #[test]
    fn encoding_scan_is_bound_to_source_and_short_tag_mode() {
        let env = Env::default();
        let name = b"cache-encoding-mode.php";
        let src = b"<? declare(encoding='UTF-8');";
        for short in [false, true, false] {
            run(&env, name, src, short).unwrap();
            let entry = lookup(name, src, short).unwrap();
            assert!(entry.encoding_candidate.get().is_none());
            assert_eq!(entry.has_encoding_declare(), short);
            let hit = lookup(name, src, short).unwrap();
            assert_eq!(hit.encoding_candidate.get(), Some(&short));
            assert!(lookup(name, b"<? declare(encoding='ASCII');", short).is_none());
        }
    }

    #[test]
    fn source_mode_and_auto_global_activation() {
        let env = Env::default();
        let name = b"cache-source-mode-test.php";
        let src = b"<? echo $_REQUEST['x'];";
        run(&env, name, src, true).unwrap();
        let entry = lookup(name, src, true).unwrap();
        env.globals.set(0);
        run(&env, name, src, true).unwrap();
        assert!(env.globals.get() > 0);
        assert!(Arc::ptr_eq(&entry, &lookup(name, src, true).unwrap()));
        assert!(lookup(name, b"<? echo 2;", true).is_none());
        assert!(lookup(name, src, false).is_none());
        run(&env, name, src, false).unwrap();
        assert!(!Arc::ptr_eq(&entry, &lookup(name, src, false).unwrap()));
    }

    #[cfg(feature = "heap-accounting-shadow")]
    #[test]
    fn retained_cache_source_bytes_do_not_change_request_accounting() {
        let env = Env::default();
        let small = b"<?php echo 1;";
        let (ast, large) = {
            let _metadata = crate::mem::pause();
            // Initialize unrelated compiler/cache machinery before measuring.
            drop(run(&env, b"cache-source-metadata-warm.php", small, false).unwrap());
            let ast = php_parser::parse_with(small, false).unwrap();
            let mut large = small.to_vec();
            large.resize(128 * 1024, b' ');
            (ast, large)
        };
        let trace = |name: &[u8], source: &[u8]| {
            crate::mem::reset_request();
            crate::mem::calibrate();
            let (file, warnings) = compile(&env, &ast, name, source, false).unwrap();
            assert!(warnings.is_empty());
            let (live, observed) = crate::mem::accounting_comparison();
            assert_eq!(live, observed);
            drop(file);
            let (released, observed) = crate::mem::accounting_comparison();
            assert_eq!(released, observed);
            (live, released)
        };
        // Identical AST and equal-length filenames produce the same PHP code.
        // Retaining an additional source snapshot is solely cache metadata.
        assert_eq!(
            trace(b"cache-source-metadata-a.php", small),
            trace(b"cache-source-metadata-b.php", &large)
        );
    }
    #[test]
    fn retained_template_charge_matches_the_allocation_observer() {
        let env = Env::default();
        let source = br"<?php
            class CachedValue {
                public const int NUMBER = 10;
                public function words(string $start = 'prefix'): array {
                    static $seed = [1, 2];
                    return [$start, $seed, CACHE_VALUE];
                }
            }
            $invoke = static fn(int $n): int => $n + CACHE_VALUE;
            echo $invoke(3); return [1 => 2, 4 => 3];";
        let program = php_parser::parse_with(source, false).unwrap();
        let recorder = Recorder {
            strings: RefCell::new(Vec::new()),
            env: &env,
            reads: RefCell::new(Vec::new()),
            globals: RefCell::new(Vec::new()),
            supported: Cell::new(true),
        };
        let (file, warnings) = crate::compile::compile(
            &recorder,
            &program,
            b"compiled-retention.php",
            source,
            false,
            false,
        )
        .unwrap();
        assert!(warnings.is_empty() && recorder.supported.get());
        // A cold freeze may initialize thread-local host metadata that
        // outlives the entry. Compare the reusable tree after that first use.
        drop(freeze_entry(&recorder, &file, source, false).unwrap());
        let (entry, observed) = crate::mem::measure_untracked(|| {
            freeze_entry(&recorder, &file, source, false).unwrap()
        });
        assert_eq!(retained_bytes(&entry), observed);
    }

    #[test]
    fn worker_reuse_distinguishes_wide_maps_from_newly_cacheable_literals() {
        let env = Env::default();
        let name = b"cache-worker-array-policy.php";
        for (expr, expected) in [
            ("[0, 1, 2]", WorkerReuse::Normal),
            ("[8 => 1]", WorkerReuse::RequestOnly),
            ("[0, 9 => 1]", WorkerReuse::RequestOnly),
            ("[9 => 1]", WorkerReuse::Revalidate),
            ("[8234 => 1, 8235 => 2]", WorkerReuse::Revalidate),
            ("[[100 => 1], [1 => 2]]", WorkerReuse::RequestOnly),
        ] {
            let src = format!("<?php return {expr};");
            let src = src.as_bytes();
            run(&env, name, src, false).unwrap();
            let entry = lookup(name, src, false).unwrap_or_else(|| panic!("not cached: {expr}"));
            assert_eq!(entry.template.worker_reuse(), expected, "{expr}");
        }

        // Converting a packed table with holes compacts its live buckets.
        // Its generation records that history, so freezing must decline it.
        let compacted = b"<?php return [7 => 1, 16 => 2];";
        run(&env, name, compacted, false).unwrap();
        assert!(lookup(name, compacted, false).is_none());
    }

    #[test]
    fn sparse_literals_replay_bucket_positions_on_cache_and_index_hits() {
        use crate::array::ArrayHandle;

        let env = Env::default();
        let name = b"cache-sparse-literals.php";
        let src = b"<?php return [1 => 10, 3 => 20, 6 => 30, 7 => 40];";
        let (cold, _) = run(&env, name, src, false).unwrap();
        let warm = lookup_cached(&env, name, src, false).unwrap();
        assert_eq!(
            lookup(name, src, false).unwrap().template.worker_reuse(),
            WorkerReuse::RequestOnly
        );
        let ast = php_parser::parse_with(src, false).unwrap();
        let (_, _, index) = compile_for_index(&env, &ast, name, src, false).unwrap();
        let bytes = index.unwrap().encode_bytes().unwrap();
        let decoded = CompiledEntry::decode_bytes(&bytes).unwrap();
        let restored = decoded.instantiate_for(&env).unwrap();
        let literal = |file: &CompiledFile| {
            file.main
                .literals
                .iter()
                .find_map(|v| match v {
                    Zval::Arr(a) => Some(a.clone()),
                    _ => None,
                })
                .unwrap()
        };
        let original = literal(&cold);
        for file in [&cold, &warm, &restored] {
            let a = literal(file);
            assert!(a.is_packed() && crate::vm::gc::is_immutable(&a));
            assert_eq!((a.len(), a.used(), a.ip(), a.next_index()), (4, 8, 1, 8));
            let positions: Vec<_> = (0..8).filter(|&i| a.valid_pos(i) == i).collect();
            assert_eq!(positions, [1, 3, 6, 7]);
        }
        assert!(!ArrayHandle::ptr_eq(&original, &literal(&warm)));
        assert!(!ArrayHandle::ptr_eq(&literal(&warm), &literal(&restored)));
        assert!(lookup_cached(&env, name, b"<?php return [0];", false).is_none());
    }

    #[test]
    fn anonymous_classes_and_compile_warnings_decline_caching() {
        let env = Env::default();
        let name = b"cache-fallback-test.php";
        for src in [b"<?php new class {};".as_slice(), b"<?php use stdClass;"] {
            run(&env, name, src, true).unwrap();
            assert!(lookup(name, src, true).is_none());
        }
    }
    #[test]
    fn string_bindings_preserve_request_aliases_and_invalidate_alias_changes() {
        struct Strings(RefCell<(ZStr, ZStr)>);
        impl CompileEnv for Strings {
            fn class_exists(&self, _: &[u8]) -> bool {
                false
            }
            fn function_exists(&self, _: &[u8]) -> bool {
                false
            }
            fn ct_eval_const(&self, name: &[u8]) -> Option<Zval> {
                let pair = self.0.borrow();
                match name {
                    b"LEFT" => Some(Zval::Str(pair.0.clone())),
                    b"RIGHT" => Some(Zval::Str(pair.1.clone())),
                    _ => None,
                }
            }
        }
        let interned = || ZStr::interned(ZStr::from_slice(b"shared buffer").rc());
        let value = interned();
        let env = Strings(RefCell::new((value.clone(), value.clone())));
        let name = b"cache-string-bindings-test.php";
        let src = b"<?php echo LEFT, RIGHT;";
        let (first, _) = run(&env, name, src, true).unwrap();
        let entry = lookup(name, src, true).unwrap();
        let refs = value.rc().rc_count();
        drop(first);
        let (second, _) = run(&env, name, src, true).unwrap();
        assert!(Arc::ptr_eq(&entry, &lookup(name, src, true).unwrap()));
        assert_eq!(refs, value.rc().rc_count());
        assert!(second.main.literals.iter().any(|v| match v {
            Zval::Str(s) => ZStr::ptr_eq(s, &value),
            _ => false,
        }));
        drop(second);
        env.0.borrow_mut().1 = interned();
        run(&env, name, src, true).unwrap();
        assert!(!Arc::ptr_eq(&entry, &lookup(name, src, true).unwrap()));

        // An interned literal must not retain the dynamic constant's buffer
        // on either a cold compile or a cache hit.
        let dynamic = ZStr::from_slice(b"shared buffer");
        *env.0.borrow_mut() = (dynamic.clone(), dynamic.clone());
        let owners = dynamic.rc_count();
        for _ in 0..2 {
            let (unit, _) = run(&env, name, src, true).unwrap();
            assert_eq!(dynamic.rc_count(), owners);
            assert!(unit.main.literals.iter().any(|v| matches!(
                v, Zval::Str(s) if s.is_interned() && s == &dynamic
            )));
        }
    }
}
