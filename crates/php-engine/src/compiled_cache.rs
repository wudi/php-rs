//! Guarded memoization of successful, warning-free compiler results.
//!
//! The shared cache owns only immutable templates and plain dependency values.
//! A hit validates every runtime query made by compilation, replays deferred
//! auto-global activation, then instantiates fresh request-owned declarations.
//! Unsupported environments/values and anonymous-class RTD allocation use the
//! original compiler. Source reads and encoding diagnostics happen before here.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};

use crate::compile::{CResult, CompileEnv, CompiledFile, template::Template};
use crate::zval::{ZStr, Zval};

type Output = CResult<(CompiledFile, Vec<(i64, String, u32)>)>;

#[derive(Clone, PartialEq, Eq, Hash)]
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

#[derive(Clone, PartialEq, Eq, Hash)]
enum Read {
    Class(Vec<u8>, bool),
    Function(Vec<u8>, bool),
    BuiltinFunction(Vec<u8>, bool),
    FunctionLocation(Vec<u8>, Option<(Vec<u8>, u32)>),
    Constant(Vec<u8>, Option<Scalar>),
    Stub(bool),
    Multibyte(bool),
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
            let ptr = std::rc::Rc::as_ptr(&s.rc()) as usize;
            let alias = *aliases.entry(ptr).or_insert(i);
            (s.is_valid_utf8() == binding.utf8
                && s.is_interned() == binding.interned
                && alias == binding.alias)
                .then_some(s)
        })
        .collect()
}

struct Entry {
    bindings: Vec<StringBinding>,
    source: Vec<u8>,
    short_tags: bool,
    template: Template,
    reads: Vec<Read>,
    globals: Vec<Vec<u8>>,
}

struct Cached {
    entry: Arc<Entry>,
    bytes: usize,
    used: u64,
}

#[derive(Default)]
struct Cache {
    entries: HashMap<Vec<u8>, Cached>,
    bytes: usize,
    clock: u64,
}

const MAX_BYTES: usize = 128 * 1024 * 1024;
const MAX_ENTRIES: usize = 2048;
static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(|| Mutex::new(Cache::default()));

fn lookup(filename: &[u8], src: &[u8], short_tags: bool) -> Option<Arc<Entry>> {
    let _arena = crate::mem::pause();
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.clock = cache.clock.saturating_add(1);
    let clock = cache.clock;
    let entry = cache.entries.get_mut(filename)?;
    if entry.entry.short_tags != short_tags || entry.entry.source != src {
        return None;
    }
    entry.used = clock;
    Some(entry.entry.clone())
}

fn store(filename: &[u8], entry: Arc<Entry>, bytes: usize) {
    let bytes = bytes.saturating_add(filename.len() + std::mem::size_of::<Cached>());
    if bytes > MAX_BYTES {
        return;
    }
    let _arena = crate::mem::pause();
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(old) = cache.entries.remove(filename) {
        cache.bytes -= old.bytes;
    }
    while cache.bytes + bytes > MAX_BYTES || cache.entries.len() >= MAX_ENTRIES {
        let key = cache
            .entries
            .iter()
            .min_by_key(|(_, e)| e.used)
            .map(|(k, _)| k.clone())
            .unwrap();
        cache.bytes -= cache.entries.remove(&key).unwrap().bytes;
    }
    cache.clock = cache.clock.saturating_add(1);
    let used = cache.clock;
    cache.bytes += bytes;
    cache
        .entries
        .insert(filename.to_vec(), Cached { entry, bytes, used });
}

pub(crate) fn compile(
    env: &dyn CompileEnv,
    prog: &php_ast::Program,
    filename: &[u8],
    src: &[u8],
    short_tags: bool,
) -> Output {
    if let Some(entry) = lookup(filename, src, short_tags) {
        // No lock is held while querying the request or allocating its code.
        if entry.reads.iter().all(|read| read.matches(env)) {
            if let Some(bindings) = bind_strings(&entry, env) {
                for name in &entry.globals {
                    env.auto_global(name);
                }
                return Ok((entry.template.instantiate(&bindings), Vec::new()));
            }
        }
    }
    let recorder = Recorder {
        strings: RefCell::new(Vec::new()),
        env,
        reads: RefCell::new(Vec::new()),
        globals: RefCell::new(Vec::new()),
        supported: Cell::new(true),
    };
    let rtd = crate::compile::rtd_key();
    let result = crate::compile::compile(&recorder, prog, filename, src, false, short_tags);
    if let Ok((file, warnings)) = &result {
        if warnings.is_empty() && recorder.supported.get() && rtd == crate::compile::rtd_key() {
            let (entry, bytes) = crate::mem::measure_untracked(|| {
                let strings = recorder.strings.borrow();
                let buffers: Vec<_> = strings.iter().map(|(_, s)| s.clone()).collect();
                let template = Template::freeze(file, &buffers)?;
                let mut aliases = HashMap::new();
                let bindings = strings
                    .iter()
                    .enumerate()
                    .map(|(i, (name, s))| {
                        let ptr = std::rc::Rc::as_ptr(&s.rc()) as usize;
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
                Some(Arc::new(Entry {
                    bindings,
                    source: src.to_vec(),
                    short_tags,
                    template,
                    reads,
                    globals,
                }))
            });
            if let Some(entry) = entry {
                store(filename, entry, bytes);
            }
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
    fn hit_is_fresh_and_guards_constants_and_function_declarations() {
        let env = Env::default();
        let name = b"cache-dependencies-test.php";
        let src = b"<?php function f() { static $n = 0; return ++$n; } echo CACHE_VALUE;";
        let (a, _) = run(&env, name, src, true).unwrap();
        let entry = lookup(name, src, true).unwrap();
        let (b, _) = run(&env, name, src, true).unwrap();
        assert!(Arc::ptr_eq(&entry, &lookup(name, src, true).unwrap()));
        assert!(!std::rc::Rc::ptr_eq(&a.main, &b.main));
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
        let value = ZStr::from_slice(b"shared buffer");
        let env = Strings(RefCell::new((value.clone(), value.clone())));
        let name = b"cache-string-bindings-test.php";
        let src = b"<?php echo LEFT, RIGHT;";
        let (first, _) = run(&env, name, src, true).unwrap();
        let entry = lookup(name, src, true).unwrap();
        let refs = std::rc::Rc::strong_count(&value.rc());
        drop(first);
        let (second, _) = run(&env, name, src, true).unwrap();
        assert!(Arc::ptr_eq(&entry, &lookup(name, src, true).unwrap()));
        assert_eq!(refs, std::rc::Rc::strong_count(&value.rc()));
        assert!(second.main.literals.iter().any(|v| match v {
            Zval::Str(s) => std::rc::Rc::ptr_eq(&s.rc(), &value.rc()),
            _ => false,
        }));
        drop(second);
        env.0.borrow_mut().1 = ZStr::from_slice(b"shared buffer");
        run(&env, name, src, true).unwrap();
        assert!(!Arc::ptr_eq(&entry, &lookup(name, src, true).unwrap()));
    }
}
