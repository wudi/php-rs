//! The interpreter loop (zend_vm_execute-style) for the core opcode subset.

use std::cell::RefCell;
use std::rc::Rc;

use php_vm::{Key, Num, ObjRef, PhpArray, PhpStr, Value};


/// Rewrite CV slot operands in a copied op list through a slot map
/// (for running included code in the caller's variable scope).
fn remap_cvs(ops: &[crate::Op], map: &[Option<usize>]) -> Vec<crate::Op> {
    fn remap(o: &Option<crate::Operand>, map: &[Option<usize>]) -> Option<crate::Operand> {
        match o {
            Some(crate::Operand::Cvs(i)) => map
                .get(*i as usize)
                .and_then(|m| *m)
                .map(|new_i| crate::Operand::Cvs(new_i as u32)),
            other => other.clone(),
        }
    }
    ops.iter()
        .map(|op| crate::Op {
            kind: op.kind,
            op1: remap(&op.op1, map),
            op2: remap(&op.op2, map),
            result: remap(&op.result, map),
            args: op
                .args
                .iter()
                .map(|a| remap(&Some(a.clone()), map).unwrap())
                .collect(),
            arg_names: op.arg_names.clone(), arg_refs: Vec::new(), arg_paths: Vec::new(), spread: op.spread.clone(),
            jump: op.jump,
            line: op.line,
            discard: op.discard,
        })
        .collect()
}

/// The PHP builtin exception class hierarchy (SPL + core subset).
const BUILTIN_EXCEPTIONS: &[(&str, &str)] = &[
    ("Exception", ""),
    ("Error", ""),
    ("TypeError", "Error"),
    ("ValueError", "Error"),
    ("ArgumentCountError", "TypeError"),
    ("ArithmeticError", "Error"),
    ("DivisionByZeroError", "ArithmeticError"),
    ("AssertionError", "Error"),
    ("RuntimeException", "Exception"),
    ("LogicException", "Exception"),
    ("InvalidArgumentException", "LogicException"),
    ("OutOfBoundsException", "LogicException"),
    ("DomainException", "LogicException"),
    ("LengthException", "LogicException"),
    ("BadFunctionCallException", "LogicException"),
    ("BadMethodCallException", "LogicException"),
    ("UnexpectedValueException", "RuntimeException"),
    ("ReflectionException", "Exception"),
];

/// Is this a builtin (or user-subclass-of-builtin) exception class?
fn is_builtin_exception(class: &str) -> bool {
    BUILTIN_EXCEPTIONS.iter().any(|(n, _)| *n == class)
}

fn builtin_exception_parent(class: &str) -> Option<&'static str> {
    BUILTIN_EXCEPTIONS
        .iter()
        .find(|(n, _)| *n == class)
        .and_then(|(_, p)| if p.is_empty() { None } else { Some(*p) })
}

/// Methods every builtin exception supports (subset).
fn builtin_exception_method(obj: &Value, method: &str) -> Option<Value> {
    let o = match obj {
        Value::Object(o) => o,
        _ => return None,
    };
    let prop = |name: &[u8]| {
        o.props
            .borrow()
            .get(&php_vm::Key::Str(PhpStr::new(name.to_vec())))
            .cloned()
            .unwrap_or(Value::Null)
    };
    match method {
        "getMessage" => Some(prop(b"message")),
        "getCode" => Some(prop(b"code")),
        "getFile" => Some(prop(b"file")),
        "getLine" => Some(prop(b"line")),
        "getPrevious" => Some(Value::Null),
        "getTrace" => Some(prop(b"trace")),
        "getTraceAsString" => {
            // rebuild "#i file(line): fn(args)" from the stored trace
            let mut out = String::new();
            if let Value::Array(t) = prop(b"trace") {
                for (i, (_, frame)) in t.iter().enumerate() {
                    if let Value::Array(f) = frame {
                        let g = |k: &str| -> Option<String> {
                            f.get(&php_vm::Key::Str(PhpStr::new(k.as_bytes().to_vec())))
                                .map(|v| String::from_utf8_lossy(&to_string(v)).into_owned())
                        };
                        let file = g("file").unwrap_or_default();
                        let line = g("line").unwrap_or_default();
                        let func = g("function").unwrap_or_default();
                        let args = match f.get(&php_vm::Key::Str(PhpStr::new(b"args".to_vec()))) {
                            Some(Value::Array(a)) => a
                                .iter()
                                .map(|(_, v)| trace_arg(v))
                                .collect::<Vec<_>>()
                                .join(", "),
                            _ => String::new(),
                        };
                        if file == "[internal function]" {
                            out.push_str(&format!("#{i} {file}: {func}({args})\n"));
                        } else {
                            out.push_str(&format!("#{i} {file}({line}): {func}({args})\n"));
                        }
                    }
                }
            }
            out.push_str(&format!("#{} {{main}}", {
                // count frames
                match prop(b"trace") {
                    Value::Array(t) => t.len(),
                    _ => 0,
                }
            }));
            Some(Value::Str(PhpStr::new(out.into_bytes())))
        }
        "__toString" => Some(Value::Str(PhpStr::new(
            format!(
                "{}: {}",
                o.class,
                exception_message(obj)
            )
            .into_bytes(),
        ))),
        _ => None,
    }
}

/// The iterator cursor object attached to ArrayObject/ArrayIterator.
struct ObjIter {
    position: RefCell<i64>,
}

fn obj_iter(obj: &Value) -> Option<Rc<ObjIter>> {
    // position rides as an Rc'd value in props; store as Int prop mutated in place
    // (PhpArray stores values, so keep position in a side table keyed by ptr)
    if let Value::Object(o) = obj {
        let ptr = Rc::as_ptr(o) as usize;
        return SPL_ITERS.with(|m| m.borrow().get(&ptr).cloned());
    }
    None
}

fn obj_iter_mut(obj: &Value) -> Option<Rc<ObjIter>> {
    obj_iter(obj)
}

thread_local! {
    static SPL_ITERS: RefCell<std::collections::HashMap<usize, Rc<ObjIter>>> =
        RefCell::new(std::collections::HashMap::new());
}

fn obj_iter_ensure(obj: &Value) -> Rc<ObjIter> {
    if let Value::Object(o) = obj {
        let ptr = Rc::as_ptr(o) as usize;
        return SPL_ITERS.with(|m| {
            let mut m = m.borrow_mut();
            m.entry(ptr).or_insert_with(|| Rc::new(ObjIter { position: RefCell::new(0) })).clone()
        });
    }
    unreachable!()
}

/// Read an exception object's "message" property.
fn exception_message(ex: &Value) -> String {
    if let Value::Object(o) = ex {
        if let Some(Value::Str(m)) = o.props.borrow().get(&php_vm::Key::Str(PhpStr::new(b"message".to_vec()))) {
            return String::from_utf8_lossy(&m.bytes).into_owned();
        }
    }
    String::new()
}

/// A suspended generator frame.
pub struct GenFrame {
    ops: Vec<crate::Op>,
    pc: usize,
    cvs: Vec<Value>,
    tmps: Vec<Value>,
    cv_names: Vec<String>,
    class_ctx: Option<String>,
    /// The generator's return value (set when the body returns).
    ret: Option<Value>,
    /// Pending `yield from` source iterator, if resuming inside one.
    from: Option<Value>,
    /// Cursor when the from-source is an array.
    from_pos: i64,
}

impl GenFrame {
    fn from_pos(&self) -> Option<i64> {
        Some(self.from_pos)
    }

    fn set_from_pos(&mut self, p: i64) {
        self.from_pos = p;
    }
}

/// One step of generator execution.
enum GenStep {
    Yielded(Value, Value),
    Returned(Value),
    Threw(Value),
}

#[derive(Clone)]
enum Callable {
    Direct(Value),
    Method(String, String, Option<Value>),
}

pub struct Interp {
    /// CV slots for the (single, top-level) frame for now.
    pub cvs: Vec<Value>,
    pub output: Vec<u8>,
    functions: std::collections::HashMap<String, crate::Function>,
    classes: std::collections::HashMap<String, crate::ClassDef>,
    enums: std::collections::HashMap<String, crate::compile::EnumDef>,
    closures: std::collections::HashMap<u64, (crate::Function, Vec<String>)>,
    // name of the function being invoked (for error messages)
    caller_fn_name: String,
    // generator frames keyed by a counter id
    gens: std::collections::HashMap<u64, GenFrame>,
    // the key most recently yielded per generator (foreach key binding)
    last_gen_key: RefCell<std::collections::HashMap<u64, Value>>,
    // the value most recently yielded per generator (current())
    last_gen_current: RefCell<std::collections::HashMap<u64, Value>>,
    // exception raised inside a builtin's callback (thrown at the callsite)
    builtin_error: Option<Value>,
    // user-defined constants (define()).
    constants: std::collections::HashMap<Vec<u8>, Value>,
    // object handle counter for var_dump/print_r numbering.
    next_obj_handle: u64,
    // output buffer stack; echo appends to the innermost buffer when active.
    ob_stack: Vec<(Vec<u8>, Option<Value>)>,
    // error_reporting() level (E_ALL & ~E_NOTICE etc. bitmask).
    error_reporting_level: i64,
    // `@` suppression nesting depth.
    silence_depth: u32,
    // silence depth saved at each TryBegin: jumping to a catch handler
    // unwinds any `@` opened inside the try body (EndSilence was skipped).
    try_silence: Vec<u32>,
    // stack of user error handlers (set_error_handler).
    error_handlers: Vec<Value>,
    // stack of user exception handlers (set_exception_handler).
    exception_handlers: Vec<Value>,
    // all user-class objects ever constructed, for shutdown __destruct.
    live_objects: Vec<Rc<ObjRef>>,
    // dir of each file in the include chain (php resolves nested relative
    // includes against the including file's directory, then cwd)
    include_dirs: Vec<String>,
    // internal array cursors keyed by Rc<PhpArray> address (current/next…)
    array_cursors: std::collections::HashMap<usize, usize>,
    // Closure::bind receivers keyed by closure id.
    closure_this: std::collections::HashMap<u64, Value>,
    // Closure::bind scopes (class names) keyed by closure id.
    closure_scope: std::collections::HashMap<u64, String>,
    // First-class-callable targets keyed by synthetic closure id (10M+).
    fcc_targets: std::collections::HashMap<u64, Callable>,
    // User call stack for stack traces:
    // (file, line, call description, raw argv).
    call_stack: Vec<(String, u32, String, Vec<Value>)>,
    // call_stack depth at each running frame's entry.
    frame_stack_base: Vec<usize>,
    // raw argv of each running user frame (func_get_args/arg/num_args).
    frame_argvs: Vec<Vec<Value>>,
    next_fcc_id: u64,
    // preg matches to write into the third argument's CV (by-ref emulation).
    pending_matches: Option<PhpArray>,
    // preg_replace replacement count to write into the 5th argument's CV.
    pending_count: Option<i64>,
    // property hooks currently executing (class, prop) — inner accesses
    // bypass the hooks and use the backing storage.
    active_hooks: std::collections::HashSet<(String, String)>,
    next_gen_id: u64,
    /// static $x values keyed by compile-time declaration id.
    statics: std::collections::HashMap<u64, Value>,
    /// Next free static id — eval'd code compiles with fresh ids after it.
    next_static_id: u64,
    /// Class static properties keyed by (class, prop name).
    class_statics: std::collections::HashMap<(String, String), Value>,
    /// Static props whose array-default keys were constant-resolved already.
    static_defaults_resolved: std::collections::HashSet<(String, String)>,
    /// The top-level (main) frame's CVs — `global` binds these by name.
    globals: Vec<Value>,
    global_names: Vec<String>,
    /// CV index -> static id (per frame; reset on frame swap).
    static_cvs: Vec<Option<u64>>,
    /// CV index -> global slot (per frame; reset on frame swap).
    global_cvs: Vec<Option<usize>>,
    /// CV names of the running frame (for global name lookup).
    current_cv_names: Vec<String>,
    /// Whether each CV of the running frame was ever assigned (for
    /// undefined-variable warnings).
    defined_cvs: Vec<bool>,
    /// True while executing the main (top-level) frame — global slot
    /// replacements (MakeRef) must sync into `globals`.
    frame_is_main: bool,
    /// The class context of the running frame (for self::/parent::).
    current_class: Option<String>,
    /// Whether the running function declares `&` (returns by reference).
    cur_ret_by_ref: bool,
    /// Indices of active TryBegin opcodes in the running frame.
    try_stack: Vec<usize>,
    /// Exception being delivered to a catch handler.
    pending_exception: Option<Value>,
    /// Entry script name (for fatal error output).
    pub entry_file: String,
    /// Last executed op's line (approximation until op lines land).
    current_line: u32,
    /// Working directory for resolving include paths.
    pub cwd: String,
    /// Canonical paths already included (for *_once).
    included: std::collections::HashSet<String>,
    /// Per-category locale names (LC_COLLATE..LC_MESSAGES), index = category.
    locales: [String; 6],
}

impl Interp {
    pub fn new(n_cvs: usize) -> Interp {
        Interp {
            cvs: vec![Value::Null; n_cvs],
            output: Vec::new(),
            functions: std::collections::HashMap::new(),
            classes: std::collections::HashMap::new(),
            enums: std::collections::HashMap::new(),
            closures: std::collections::HashMap::new(),
            caller_fn_name: String::new(),
            gens: std::collections::HashMap::new(),
            next_gen_id: 0,
            last_gen_key: RefCell::new(std::collections::HashMap::new()),
            last_gen_current: RefCell::new(std::collections::HashMap::new()),
            builtin_error: None,
            constants: std::collections::HashMap::new(),
            next_obj_handle: 0,
            ob_stack: Vec::new(),
            error_reporting_level: 30719, // E_ALL
            silence_depth: 0,
            try_silence: Vec::new(),
            error_handlers: Vec::new(),
            exception_handlers: Vec::new(),
            live_objects: Vec::new(),
            include_dirs: Vec::new(),
            array_cursors: std::collections::HashMap::new(),
            closure_this: std::collections::HashMap::new(),
            closure_scope: std::collections::HashMap::new(),
            fcc_targets: std::collections::HashMap::new(),
            call_stack: Vec::new(),
            frame_stack_base: Vec::new(),
            frame_argvs: Vec::new(),
            next_fcc_id: 10_000_000,
            pending_matches: None,
            pending_count: None,
            active_hooks: std::collections::HashSet::new(),
            statics: std::collections::HashMap::new(),
            next_static_id: 0,
            class_statics: std::collections::HashMap::new(),
            static_defaults_resolved: std::collections::HashSet::new(),
            globals: Vec::new(),
            global_names: Vec::new(),
            static_cvs: Vec::new(),
            global_cvs: Vec::new(),
            current_cv_names: Vec::new(),
            defined_cvs: Vec::new(),
            frame_is_main: false,
            current_class: None,
            cur_ret_by_ref: false,
            try_stack: Vec::new(),
            pending_exception: None,
            entry_file: String::new(),
            current_line: 0,
            cwd: std::env::current_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            included: std::collections::HashSet::new(),
            // macOS default: C everywhere except LC_CTYPE=C.UTF-8
            locales: ["C".into(), "C.UTF-8".into(), "C".into(), "C".into(), "C".into(), "C".into()],
        }
    }

    pub fn load_functions(&mut self, fns: std::collections::HashMap<String, crate::Function>) {
        self.functions = fns;
    }

    /// Seed the eval static-id allocator after the program's own ids.
    pub fn set_static_base(&mut self, base: u64) {
        self.next_static_id = base;
    }

    pub fn load_closures(
        &mut self,
        closures: std::collections::HashMap<u64, (crate::Function, Vec<String>)>,
    ) {
        self.closures = closures;
    }

    pub fn load_enums(&mut self, enums: std::collections::HashMap<String, crate::compile::EnumDef>) {
        self.enums = enums;
    }

    /// Register builtin classes that exist as names without user code.
    pub fn load_builtin_classes(&mut self) {
        let def = |name: &str| crate::ClassDef {
            name: name.to_string(),
            extends: None,
            interfaces: Vec::new(),
            methods: Default::default(),
            props: Vec::new(),
            consts: Default::default(),
            attrs: Vec::new(),
        };
        for n in ["Closure", "stdClass", "WeakMap", "ArrayObject", "ArrayIterator",
                  "Iterator", "IteratorAggregate", "Countable", "ArrayAccess",
                  "Stringable", "Traversable", "Throwable", "UnitEnum", "BackedEnum",
                  "Stringable", "JsonSerializable", "Generator", "Attribute"] {
            self.classes.entry(n.to_string()).or_insert_with(|| def(n));
        }
    }

    pub fn load_classes(&mut self, classes: std::collections::HashMap<String, crate::ClassDef>) {
        // fill in each def's own name; seed static properties
        for (name, def) in classes {
            let mut def = def;
            def.name = name.clone();
            for (pname, default, is_static, _pty, _vis, _svis) in &def.props {
                if *is_static {
                    self.class_statics
                        .entry((name.clone(), pname.clone()))
                        .or_insert_with(|| default.clone().unwrap_or(Value::Null));
                }
            }
            self.classes.insert(name, def);
        }
    }

    pub fn run(&mut self, ops: &[crate::Op], cv_names: &[String]) {
        // superglobals ($_SERVER…) exist even when the script never names
        // them; add slots so `global $_SERVER` / `$_SERVER['x']` work
        for sg in ["_SERVER", "_GET", "_POST", "_COOKIE", "_FILES", "_REQUEST", "_ENV"] {
            if !cv_names.iter().any(|n| n == sg) {
                self.cvs.push(Value::Array(Rc::new(PhpArray::new())));
            }
        }
        let mut cv_names: Vec<String> = cv_names.to_vec();
        for sg in ["_SERVER", "_GET", "_POST", "_COOKIE", "_FILES", "_REQUEST", "_ENV"] {
            if !cv_names.iter().any(|n| n == sg) {
                cv_names.push(sg.to_string());
            }
        }
        // $_SERVER basics (argv-ish entries other code tests for)
        {
            let mut server = PhpArray::new();
            for (k, v) in [
                ("SCRIPT_NAME", self.entry_file.as_str()),
                ("PHP_SELF", self.entry_file.as_str()),
                ("REQUEST_TIME", ""),
            ] {
                server.insert(
                    php_vm::Key::Str(PhpStr::new(k.as_bytes().to_vec())),
                    if v.is_empty() {
                        Value::Int(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0))
                    } else {
                        Value::Str(PhpStr::new(v.as_bytes().to_vec()))
                    },
                );
            }
            let slot = cv_names.iter().position(|n| n == "_SERVER").unwrap();
            self.cvs[slot] = Value::Array(Rc::new(server));
        }
        // The main frame's CVs become shared Ref cells so `global $x` in
        // functions can alias the same storage.
        for cv in &mut self.cvs {
            let v = std::mem::replace(cv, Value::Null);
            *cv = Value::Ref(Rc::new(RefCell::new(v)));
        }
        self.globals = self.cvs.clone();
        self.global_names = cv_names.to_vec();
        self.frame_is_main = true;
        self.current_cv_names = cv_names.to_vec();
        let mut tmps: Vec<Value> = Vec::new();
        match self.run_frame(ops, &mut tmps) {
            Ok(_) => {}
            Err(ex) if !self.exception_handlers.is_empty() => {
                // set_exception_handler: the handler replaces the fatal
                // output entirely (php calls it with the exception, after
                // the script is unwound)
                let h = self.exception_handlers.last().cloned().unwrap();
                let _ = self.call_callback(&h, &[ex]);
            }
            Err(ex) => {
                // Uncaught exception — match php 8.5 CLI output exactly
                let cname = match &ex {
                    Value::Object(o) => o.class.to_string(),
                    _ => "Exception".to_string(),
                };
                let msg = exception_message(&ex);
                // the exception's own line (captured at construction)
                let line = match &ex {
                    Value::Object(o) => o
                        .props
                        .borrow()
                        .get(&php_vm::Key::Str(PhpStr::new(b"line".to_vec())))
                        .and_then(|v| match v {
                            Value::Int(i) if *i > 0 => Some(*i as u32),
                            _ => None,
                        })
                        .unwrap_or(self.current_line),
                    _ => self.current_line,
                };
                let mut trace = String::new();
                // prefer the trace captured at construction; fall back to
                // the live call stack (non-Exception throwables)
                let captured = match &ex {
                    Value::Object(o) => o
                        .props
                        .borrow()
                        .get(&php_vm::Key::Str(PhpStr::new(b"trace".to_vec())))
                        .cloned(),
                    _ => None,
                };
                let n = if let Some(Value::Array(t)) = captured {
                    let items: Vec<Value> = t.iter().map(|(_, v)| v.clone()).collect();
                    for (i, item) in items.iter().enumerate() {
                        if let Value::Array(f) = item {
                            let g = |k: &str| -> Option<String> {
                                f.get(&php_vm::Key::Str(PhpStr::new(k.as_bytes().to_vec())))
                                    .map(|v| String::from_utf8_lossy(&to_string(v)).into_owned())
                            };
                            let file = g("file").unwrap_or_default();
                            let ln = g("line").unwrap_or_default();
                            let func = g("function").unwrap_or_default();
                            let args = match f.get(&php_vm::Key::Str(PhpStr::new(b"args".to_vec()))) {
                                Some(Value::Array(a)) => a
                                    .iter()
                                    .map(|(_, v)| trace_arg(v))
                                    .collect::<Vec<_>>()
                                    .join(", "),
                                _ => String::new(),
                            };
                            if file == "[internal function]" {
                                trace.push_str(&format!("#{i} {file}: {func}({args})\n"));
                            } else {
                                trace.push_str(&format!("#{i} {file}({ln}): {func}({args})\n"));
                            }
                        }
                    }
                    items.len()
                } else {
                    // frames innermost-first, then {main}
                    let frames = &self.call_stack;
                    for (i, (f, l, desc, _)) in frames.iter().enumerate().rev() {
                        trace.push_str(&format!("#{i} {f}({l}): {desc}\n", i = frames.len() - 1 - i, f = f, l = l, desc = desc));
                    }
                    frames.len()
                };
                trace.push_str(&format!("#{n} {{main}}\n"));
                self.output.extend_from_slice(
                    format!(
                        "\nFatal error: Uncaught {cname}: {msg} in {file}:{line}\nStack trace:\n{trace}  thrown in {file} on line {line}\n",
                        file = self.entry_file,
                        line = line
                    )
                    .as_bytes(),
                );
            }
        }
        // shutdown: run destructors on objects still alive, LIFO
        // (an entry holding the last Rc was dropped earlier — skip it)
        let mut seen = std::collections::HashSet::new();
        while let Some(o) = self.live_objects.pop() {
            // one __destruct per handle even if constructed twice via refs
            if !seen.insert(o.handle) {
                continue;
            }
            let class = o.class.to_string();
            if self.find_method(&class, "__destruct").is_some() {
                let v = Value::Object(o);
                let _ = self.call_method(&v, "__destruct", &[]);
            }
        }
        // script end: flush any remaining ob buffers, innermost first,
        // running each buffer's filter callback
        while let Some((buf, cb)) = self.ob_stack.pop() {
            let data = self.filter_ob_data(buf, cb);
            self.write_ob_output(&data);
        }
    }

    /// Run an ob buffer's filter callback over its data.
    fn filter_ob_data(&mut self, buf: Vec<u8>, cb: Option<Value>) -> Vec<u8> {
        match cb {
            Some(h) => self
                .call_callback(&h, &[Value::Str(PhpStr::new(buf))])
                .map(|v| to_string(&v))
                .unwrap_or_default(),
            None => buf,
        }
    }

    /// Flushed ob data goes to the enclosing buffer or the real output.
    fn write_ob_output(&mut self, data: &[u8]) {
        match self.ob_stack.last_mut() {
            Some((parent, _)) => parent.extend_from_slice(data),
            None => self.output.extend_from_slice(data),
        }
    }

    /// Deep dim-path write: `root` walked along `keys` (already-resolved
    /// values) with copy-on-write, writing `val` at the leaf. Ref element
    /// cells (foreach &$v, explicit &$a[0]) are written through, never
    /// created — no leftover cells to fold. Returns the new root value.
    fn deep_dim_write(&mut self, root: Value, keys: &[Value], val: Value) -> Value {
        let Some((last, parents)) = keys.split_last() else {
            return root;
        };
        // clone each intermediate level (COW) so we can write back up
        let mut levels: Vec<(Rc<PhpArray>, crate::Key)> = Vec::new();
        let mut cur = root;
        for k in parents {
            if matches!(cur, Value::Null) {
                cur = Value::Array(Rc::new(PhpArray::new()));
            }
            let Value::Array(a) = cur else {
                // scalar intermediate: "Cannot use a scalar value as an array"
                return self.error_value("Cannot use a scalar value as an array");
            };
            let key = crate::value_key(k);
            levels.push((a.clone(), key.clone()));
            cur = a.get(&key).cloned().unwrap_or(Value::Null);
        }
        // write the leaf into cur (auto-vivify null)
        match &mut cur {
            Value::Array(a) => {
                let a = Rc::make_mut(a);
                let key = crate::value_key(last);
                if let Some(Value::Ref(cell)) = a.get(&key).cloned() {
                    *cell.borrow_mut() = val;
                } else {
                    a.insert(key, val);
                }
            }
            // string offset write: $s[0] = 'H'. Numeric AND leading-numeric
            // offsets both index ("0idx" → 0); fully non-numeric keys are a
            // TypeError. Applies at any chain depth (the path targets the
            // string element itself).
            Value::Str(s) => {
                let idx = match last {
                    Value::Int(i) => Some(*i),
                    Value::Str(sk) => match php_vm::num_str(&sk.bytes) {
                        Some(php_vm::Num::Int(i)) => Some(i),
                        _ => match leading_num(&sk.bytes) {
                            Some(NumVal::Int(i)) => Some(i),
                            Some(NumVal::Float(f)) => Some(f as i64),
                            None => None,
                        },
                    },
                    _ => None,
                };
                if idx.is_none() {
                    if let Value::Str(sk) = last {
                        let _ = sk;
                        return self.type_error(
                            "Cannot access offset of type string on string",
                        );
                    }
                }
                if let Some(i) = idx {
                    let rep = match &val {
                        Value::Str(b) if b.bytes.len() == 1 => b.bytes[0],
                        Value::Int(n) => *n as u8,
                        _ => 0,
                    };
                    let s = Rc::make_mut(s);
                    if (i as usize) == s.bytes.len() {
                        s.bytes.push(rep);
                    } else if (i as usize) < s.bytes.len() {
                        s.bytes[i as usize] = rep;
                    }
                }
            }
            Value::Null => {
                let mut a = PhpArray::new();
                a.insert(crate::value_key(last), val);
                cur = Value::Array(Rc::new(a));
            }
            // scalar leaf: "Cannot use a scalar value as an array"
            _ => return self.error_value("Cannot use a scalar value as an array"),
        }
        // propagate back up the chain
        for (a, key) in levels.into_iter().rev() {
            let mut a2 = (*a).clone();
            // keep shared Ref cells (aliases) intact
            let v = if let Some(Value::Ref(r)) = a2.get(&key).cloned() {
                Value::Ref(r)
            } else {
                cur.clone()
            };
            a2.insert(key, v);
            cur = Value::Array(Rc::new(a2));
        }
        cur
    }

    /// Execute one frame; Err carries a thrown exception value.
    fn run_frame(&mut self, ops: &[crate::Op], tmps: &mut Vec<Value>) -> Result<Value, Value> {
        let mut pc = 0usize;
        // silence depth at frame entry; a throw unwinding out of this frame
        // must not leak an elevated depth (EndSilence never ran)
        let entry_silence = self.silence_depth;
        let r = self.run_frame_body(ops, tmps, pc);
        self.silence_depth = entry_silence;
        r
    }

    fn run_frame_body(&mut self, ops: &[crate::Op], tmps: &mut Vec<Value>, mut pc: usize) -> Result<Value, Value> {
        // trace entries pushed by calls in THIS frame unwind with it
        let base = self.call_stack.len();
        self.frame_stack_base.push(base);
        let r = self.run_frame_ops(ops, tmps, pc);
        self.frame_stack_base.pop();
        // frames unwound by a throw keep their entries until the trace is
        // consumed (uncaught print) or a catch handler truncates
        r
    }

    fn run_frame_ops(&mut self, ops: &[crate::Op], tmps: &mut Vec<Value>, mut pc: usize) -> Result<Value, Value> {
        while pc < ops.len() {
            let op = &ops[pc];
            self.current_line = op.line;
            match op.kind {
                crate::OpKind::FetchVar => {
                    // ${expr}: resolve a runtime-named variable; unknown
                    // names grow the current variable table
                    let name = String::from_utf8_lossy(&to_string(&self.load(op.op1.as_ref().unwrap(), tmps))).into_owned();
                    let v = match self.current_cv_names.iter().position(|n| *n == name) {
                        Some(i) => self.cvs.get(i).cloned().unwrap_or(Value::Null).deref_clone(),
                        None => {
                            self.current_cv_names.push(name.clone());
                            self.cvs.push(Value::Null);
                            Value::Null
                        }
                    };
                    self.store(&op.result, v, tmps);
                    pc += 1;
                }
                crate::OpKind::StoreVar => {
                    // ${expr} = v: resolve the name, store into that slot
                    let name = String::from_utf8_lossy(&to_string(&self.load(op.op1.as_ref().unwrap(), tmps))).into_owned();
                    let v = self.load(op.op2.as_ref().unwrap(), tmps);
                    match self.current_cv_names.iter().position(|n| *n == name) {
                        Some(i) => {
                            // write through a Ref slot (main-frame pre-wrap)
                            if let Value::Ref(cell) = &self.cvs[i] {
                                *cell.borrow_mut() = v;
                            } else {
                                self.cvs[i] = v;
                            }
                        }
                        None => {
                            self.current_cv_names.push(name);
                            self.cvs.push(v);
                        }
                    }
                    pc += 1;
                }
                crate::OpKind::FetchDimW => {
                    // writable dim fetch: base[key] becomes a Ref cell in
                    // the base's own array; AssignDim then writes through
                    let key = self.load(op.op2.as_ref().unwrap(), tmps);
                    let mut arr = self.load(op.op1.as_ref().unwrap(), tmps);
                    if matches!(arr, Value::Null) {
                        arr = Value::Array(Rc::new(PhpArray::new()));
                    }
                    if let Value::Array(a) = &arr {
                        let mut a = (**a).clone();
                        let k = crate::value_key(&key);
                        let existing = match a.get(&k).cloned() {
                            Some(Value::Ref(r)) => Some(Value::Ref(r)),
                            _ => None,
                        };
                        let cell = match existing {
                            Some(Value::Ref(r)) => r,
                            _ => {
                                let cur = a.get(&k).cloned().unwrap_or(Value::Null);
                                let r = Rc::new(RefCell::new(cur));
                                a.insert(k, Value::Ref(r.clone()));
                                self.store(&op.op1, Value::Array(Rc::new(a)), tmps);
                                r
                            }
                        };
                        self.store(&op.result, Value::Ref(cell), tmps);
                    } else {
                        self.store(&op.result, Value::Null, tmps);
                    }
                    pc += 1;
                }
                crate::OpKind::FetchElemRef => {
                    // foreach by-ref: op1 = base CV, op2 = position;
                    // convert that element of the CV's array into a Ref cell
                    // and return the cell (body writes then alias the element)
                    let pos = self
                        .load(op.op2.as_ref().unwrap(), tmps)
                        .deref_clone();
                    let pos = match pos {
                        Value::Int(i) => i,
                        _ => 0,
                    };
                    let v = match op.op1.as_ref().unwrap() {
                        o @ crate::Operand::Cvs(_) => {
                            let base = self.load(o, tmps);
                            match base {
                                Value::Array(arr) => {
                                    // unbox Ref cells no longer aliased by the
                                    // loop variable (their only holder is the
                                    // array itself) — PHP folds these back.
                                    // Must run before the clone below, which
                                    // would bump every cell's refcount.
                                    let fold_keys: Vec<php_vm::Key> = arr
                                        .iter()
                                        .filter(|(_, v)| matches!(v, Value::Ref(r) if Rc::strong_count(r) == 1))
                                        .map(|(k, _)| k)
                                        .collect();
                                    let need_fold = !fold_keys.is_empty();
                                    let mut arr2 = if need_fold {
                                        let mut a2 = (*arr).clone();
                                        for k in fold_keys {
                                            if let Some(Value::Ref(r)) = a2.get(&k).cloned() {
                                                let v = r.borrow().clone();
                                                a2.insert(k, v);
                                            }
                                        }
                                        self.store(
                                            &Some(o.clone()),
                                            Value::Array(Rc::new(a2.clone())),
                                            tmps,
                                        );
                                        a2
                                    } else {
                                        (*arr).clone()
                                    };
                                    let items: Vec<php_vm::Key> =
                                        arr2.iter().map(|(k, _)| k).collect();
                                    if (pos as usize) >= items.len() {
                                        Value::Null
                                    } else {
                                        let key = items[pos as usize].clone();
                                        let cur = arr2.get(&key).cloned().unwrap_or(Value::Null);
                                        let cell = match cur {
                                            Value::Ref(r) => r,
                                            v => {
                                                let r = Rc::new(RefCell::new(v));
                                                arr2.insert(key, Value::Ref(r.clone()));
                                                self.store(
                                                    &Some(o.clone()),
                                                    Value::Array(Rc::new(arr2)),
                                                    tmps,
                                                );
                                                r
                                            }
                                        };
                                        Value::Ref(cell)
                                    }
                                }
                                _ => Value::Null,
                            }
                        }
                        _ => Value::Null,
                    };
                    self.store(&op.result, v, tmps);
                    pc += 1;
                }
                crate::OpKind::ObjRewind => {
                    // foreach over an object at loop start: resolve
                    // IteratorAggregate chains to the inner iterator, then
                    // rewind() it
                    let mut jumped_to_handler = false;
                    let mut subj = self.load(op.op1.as_ref().unwrap(), tmps);
                    // IteratorAggregate::getIterator (possibly chained)
                    let mut agg_class = String::new();
                    for _ in 0..8 {
                        let Value::Object(o) = &subj else { break };
                        let class = o.class.to_string();
                        let aggregates = self
                            .classes
                            .get(&class)
                            .map(|d| {
                                d.interfaces.iter().any(|i| i == "IteratorAggregate")
                                    || d.interfaces.iter().any(|i| i == "Traversable")
                            })
                            .unwrap_or(false)
                            || self
                                .class_is_a(&class, "IteratorAggregate");
                        if aggregates {
                            agg_class = class.clone();
                            match self.call_method(&subj, "getIterator", &[]) {
                                Ok(inner) => {
                                    // must be traversable
                                    let ok = match &inner {
                                        Value::Generator(_)
                                        | Value::Array(_) => false,
                                        Value::Object(io) => {
                                            let ic = io.class.to_string();
                                            self.class_is_a(&ic, "Iterator")
                                                || self.class_is_a(&ic, "Traversable")
                                                || self.class_is_a(&ic, "IteratorAggregate")
                                                || matches!(
                                                    ic.as_str(),
                                                    "ArrayObject" | "ArrayIterator" | "Generator"
                                                )
                                        }
                                        _ => false,
                                    };
                                    if !ok && !agg_class.is_empty() {
                                        // zend throws a plain Exception here
                                        let mut props = PhpArray::new();
                                        props.insert(
                                            php_vm::Key::Str(PhpStr::new(b"message".to_vec())),
                                            Value::Str(PhpStr::new(
                                                format!(
                                                    "Objects returned by {agg_class}::getIterator() must be traversable or implement interface Iterator"
                                                )
                                                .into_bytes(),
                                            )),
                                        );
                                        props.insert(
                                            php_vm::Key::Str(PhpStr::new(b"line".to_vec())),
                                            Value::Int(op.line as i64),
                                        );
                                        let ex = Value::Object(Rc::new(ObjRef {
                                            class: Rc::from("Exception"),
                                            handle: 0,
                                            props: RefCell::new(props),
                                        }));
                                        match self.catch_in_frame(ops, pc, &ex) {
                                            Some(h) => {
                                                self.pending_exception = Some(ex);
                                                pc = h;
                                                jumped_to_handler = true;
                                                break;
                                            }
                                            None => return Err(ex),
                                        }
                                    }
                                    subj = inner;
                                    continue;
                                }
                                Err(_) => break,
                            }
                        }
                        break;
                    }
                    if !jumped_to_handler {
                        if let Value::Object(o) = &subj {
                            let class = o.class.to_string();
                            let has_rewind = self.find_method(&class, "rewind").is_some()
                                || matches!(class.as_str(), "ArrayObject" | "ArrayIterator" | "Generator");
                            if has_rewind {
                                let _ = self.call_method(&subj, "rewind", &[]);
                            }
                        }
                        // the resolved iterator feeds the loop
                        self.store(&op.op1, subj, tmps);
                        pc += 1;
                    }
                }
                crate::OpKind::FoldCells => {
                    // fold unaliased Ref cells of the base CV's array
                    if let Some(o @ crate::Operand::Cvs(_)) = op.op1.as_ref() {
                        if let Value::Array(arr) = self.load(o, tmps) {
                            let fold: Vec<php_vm::Key> = arr
                                .iter()
                                .filter(|(_, v)| matches!(v, Value::Ref(r) if Rc::strong_count(r) == 1))
                                .map(|(k, _)| k)
                                .collect();
                            if !fold.is_empty() {
                                let mut a2 = (*arr).clone();
                                for k in fold {
                                    if let Some(Value::Ref(r)) = a2.get(&k).cloned() {
                                        let v = r.borrow().clone();
                                        a2.insert(k, v);
                                    }
                                }
                                self.store(&Some(o.clone()), Value::Array(Rc::new(a2)), tmps);
                            }
                        }
                    }
                    pc += 1;
                }
                crate::OpKind::Echo => {
                    self.warn_undefined(op.op1.as_ref());
                    let v = self.load(op.op1.as_ref().unwrap(), tmps);
                    self.echo(&v);
                    pc += 1;
                }
                crate::OpKind::Assign => {
                    // op1 = destination (CV/TMP), op2 = value, result = value copy target
                    let v = self.load(op.op2.as_ref().unwrap(), tmps);
                    self.store(&op.op1, v.clone(), tmps);
                    self.store(&op.result, v, tmps);
                    pc += 1;
                }
                crate::OpKind::Return => {
                    let v = self.load(op.op1.as_ref().unwrap(), tmps);
                    // `function &f() { return $x; }` — a CV operand returns
                    // its Ref cell (aliasing); anything else notices and
                    // returns by value
                    if self.cur_ret_by_ref {
                        match op.op1.as_ref().unwrap() {
                            crate::Operand::Cvs(i) => {
                                let idx = *i as usize;
                                if !matches!(self.cvs.get(idx), Some(Value::Ref(_))) {
                                    let cur = self.cvs.get(idx).cloned().unwrap_or(Value::Null);
                                    let cell = Rc::new(RefCell::new(cur));
                                    self.cvs[idx] = Value::Ref(cell.clone());
                                    return Ok(Value::Ref(cell));
                                }
                                return Ok(self.cvs[idx].clone());
                            }
                            _ => {
                                self.raise_error(
                                    8,
                                    "Only variable references should be returned by reference",
                                );
                            }
                        }
                    }
                    return Ok(v);
                }
                crate::OpKind::ThrowOp => {
                    let ex = self.load(op.op1.as_ref().unwrap(), tmps);
                    match self.catch_in_frame(ops, pc, &ex) {
                        Some(h) => {
                            self.pending_exception = Some(ex);
                            pc = h;
                        }
                        None => return Err(ex),
                    }
                }
                crate::OpKind::TryBegin => {
                    self.try_stack.push(pc);
                    self.try_silence.push(self.silence_depth);
                    pc += 1;
                }
                crate::OpKind::TryEnd => {
                    self.try_stack.pop();
                    self.try_silence.pop();
                    pc += 1;
                }
                crate::OpKind::MakeFcc => {
                    // op1 = callee (fn name / object / "Cls::m"), op2 = method name
                    let callee = self.load(op.op1.as_ref().unwrap(), tmps);
                    let mname = String::from_utf8_lossy(&to_string(&self.load(op.op2.as_ref().unwrap(), tmps))).into_owned();
                    let target = if !mname.is_empty() {
                        Callable::Method(String::new(), mname, Some(callee))
                    } else {
                        match &callee {
                            Value::Str(s) => {
                                let t = String::from_utf8_lossy(&s.bytes).into_owned();
                                if let Some((cls, m)) = t.split_once("::") {
                                    Callable::Method(cls.to_string(), m.to_string(), None)
                                } else {
                                    Callable::Direct(callee.clone())
                                }
                            }
                            _ => Callable::Direct(callee.clone()),
                        }
                    };
                    let id = self.next_fcc_id;
                    self.next_fcc_id += 1;
                    self.fcc_targets.insert(id, target);
                    let cv = Value::Closure(Rc::new(php_vm::ClosureVal {
                        id,
                        bound: RefCell::new(std::collections::HashMap::new()),
                    }));
                    self.store(&op.result, cv, tmps);
                    pc += 1;
                }
                crate::OpKind::MakeClosure => {
                    let id = match op.op1.as_ref() {
                        Some(crate::Operand::Const(Value::Int(i))) => *i as u64,
                        _ => 0,
                    };
                    // capture current values of the use variables by name
                    let uses = self.closures.get(&id).map(|(_, u)| u.clone()).unwrap_or_default();
                    let mut bound = std::collections::HashMap::new();
                    for name in uses {
                        let v = self
                            .current_cv_names
                            .iter()
                            .position(|n| *n == name)
                            .and_then(|i| self.cvs.get(i))
                            .cloned()
                            .unwrap_or(Value::Null);
                        bound.insert(name, v);
                    }
                    let cv = Value::Closure(Rc::new(php_vm::ClosureVal {
                        id,
                        bound: RefCell::new(bound),
                    }));
                    self.store(&op.result, cv, tmps);
                    pc += 1;
                }
                crate::OpKind::RethrowPending => {
                    if let Some(ex) = self.pending_exception.clone() {
                        // locate the try this finally belongs to; search strictly
                        // outside it so we do not loop back into the same finally
                        let mut t = pc;
                        let mut floor = 0usize;
                        while t > 0 {
                            t -= 1;
                            if ops[t].kind == crate::OpKind::TryBegin {
                                floor = t;
                                break;
                            }
                        }
                        match self.catch_in_frame_from(ops, floor, &ex, 0) {
                            Some(h) => {
                                pc = h;
                            }
                            None => return Err(ex),
                        }
                    } else {
                        pc += 1;
                    }
                }
                crate::OpKind::CatchBind => {
                    // entering a handler unwinds `@`s opened inside the try
                    if let Some(d) = self.try_silence.pop() {
                        self.silence_depth = d;
                    }
                    // and discards trace entries from unwound frames
                    if let Some(base) = self.frame_stack_base.last().copied() {
                        self.call_stack.truncate(base);
                    }
                    if let Some(ex) = self.pending_exception.take() {
                        let vname = String::from_utf8_lossy(&to_string(&self.load(op.op1.as_ref().unwrap(), tmps))).into_owned();
                        if !vname.is_empty() {
                            if let Some(slot) = self.current_cv_names.iter().position(|n| *n == vname) {
                                self.cvs[slot] = ex;
                            } else {
                                // the var was not otherwise used in this frame — append
                                self.current_cv_names.push(vname.clone());
                                self.cvs.push(ex);
                            }
                        }
                    }
                    pc += 1;
                }
                crate::OpKind::BeginSilence => {
                    self.silence_depth += 1;
                    pc += 1;
                }
                crate::OpKind::EndSilence => {
                    self.silence_depth = self.silence_depth.saturating_sub(1);
                    pc += 1;
                }
                crate::OpKind::Jmp => {
                    pc = op.jump.unwrap();
                }
                crate::OpKind::JmpZEx => {
                    let v = self.load(op.op1.as_ref().unwrap(), tmps);
                    if v.is_falsy() {
                        pc = op.jump.unwrap();
                    } else {
                        pc += 1;
                    }
                }
                crate::OpKind::JmpNz => {
                    let v = self.load(op.op1.as_ref().unwrap(), tmps);
                    if !v.is_falsy() {
                        pc = op.jump.unwrap();
                    } else {
                        pc += 1;
                    }
                }
                crate::OpKind::JmpNzEx => {
                    let v = self.load(op.op1.as_ref().unwrap(), tmps);
                    if !v.is_falsy() {
                        pc = op.jump.unwrap();
                    } else {
                        pc += 1;
                    }
                }
                crate::OpKind::DoFcalls => {
                    // __invoke objects
                    {
                        let cv = self.load(op.op1.as_ref().unwrap(), tmps);
                        if let Value::Object(_) = &cv {
                            let argv_pre: Vec<Value> =
                                op.args.iter().map(|o| self.load(o, tmps)).collect();
                            let v = match self.call_method(&cv, "__invoke", &argv_pre) {
                                Ok(v) => v,
                                Err(ex) => match self.catch_in_frame(ops, pc, &ex) {
                                    Some(h) => {
                                        self.pending_exception = Some(ex);
                                        pc = h;
                                        continue;
                                    }
                                    None => return Err(ex),
                                },
                            };
                            self.store(&op.result, v, tmps);
                            pc += 1;
                            continue;
                        }
                    }
                    // closure call when op1 is the callee value directly:
                    // the compiler marks it via a `first-class callee` const name;
                    // for `Call(callee_expr, args)` with non-Name callee the
                    // operand holds the closure value
                    let callee_val = self.load(op.op1.as_ref().unwrap(), tmps);
                    let loaded: Vec<Value> = op.args.iter().map(|o| self.load(o, tmps)).collect();
                    let (argv, arg_names) = self.expand_spread(&loaded, &op.spread, &op.arg_names);
                    if let Value::Closure(cl) = &callee_val.clone() {
                        let cfn = self.closures.get(&cl.id).map(|(f, _)| f.clone());
                        let (argv, settle) = if let Some(f) = cfn {
                            if !op.spread.iter().any(|&s| s)
                                && arg_names.iter().all(|n| n.is_none())
                                && f.by_ref.iter().any(|&b| b)
                            {
                                self.lift_ref_args(&f, op, tmps)
                            } else {
                                (argv, Vec::new())
                            }
                        } else {
                            (argv, Vec::new())
                        };
                        let mut argv = argv;
                        let v = self.invoke_closure(cl, &argv);
                        if let Some(f) = self.closures.get(&cl.id).map(|(f, _)| f.clone()) {
                            self.settle_ref_args(&f, op, &settle, tmps, &mut argv);
                        }
                        let v = match v {
                            Ok(v) => v,
                            Err(ex) => match self.catch_in_frame(ops, pc, &ex) {
                                Some(h) => {
                                    self.pending_exception = Some(ex);
                                    pc = h;
                                    continue;
                                }
                                None => return Err(ex),
                            },
                        };
                        self.store(&op.result, v, tmps);
                        pc += 1;
                        continue;
                    }
                    let name = String::from_utf8_lossy(&to_string(&callee_val)).into_owned();
                    if matches!(name.as_str(), "array_push" | "array_pop" | "array_shift" | "array_unshift" | "sort" | "rsort") {
                        // in-place array mutations: read arg0's slot, mutate, write back
                        let arr = argv.first().cloned().unwrap_or(Value::Null);
                        let (result, new_arr) = match (name.as_str(), &arr) {
                            ("array_push", Value::Array(a)) => {
                                let mut a2 = (**a).clone();
                                for v in argv.iter().skip(1) {
                                    a2.push(v.clone());
                                }
                                (Value::Int(a2.len() as i64), Value::Array(Rc::new(a2)))
                            }
                            ("array_pop", Value::Array(a)) => {
                                let mut items: Vec<Value> = a.iter().map(|(_, v)| v.clone()).collect();
                                let last = items.pop().unwrap_or(Value::Null);
                                (last, Value::Array(PhpArray::packed(items)))
                            }
                            ("array_shift", Value::Array(a)) => {
                                let mut items: Vec<Value> = a.iter().map(|(_, v)| v.clone()).collect();
                                let first = if items.is_empty() { Value::Null } else { items.remove(0) };
                                (first, Value::Array(PhpArray::packed(items)))
                            }
                            ("array_unshift", Value::Array(a)) => {
                                let mut items: Vec<Value> = argv.iter().skip(1).cloned().collect();
                                items.extend(a.iter().map(|(_, v)| v.clone()));
                                (Value::Int(items.len() as i64), Value::Array(PhpArray::packed(items)))
                            }
                            ("sort" | "rsort", Value::Array(a)) => {
                                let mut items: Vec<Value> = a.iter().map(|(_, v)| v.clone()).collect();
                                if name == "sort" {
                                    items.sort_by(|x, y| compare(x, y, true).cmp(&0));
                                } else {
                                    items.sort_by(|x, y| compare(y, x, true).cmp(&0));
                                }
                                (Value::Bool(true), Value::Array(PhpArray::packed(items)))
                            }
                            _ => (Value::Bool(false), arr.clone()),
                        };
                        if let Some(a0) = op.args.first() {
                            match a0 {
                                crate::Operand::Cvs(i) => {
                                    let slot = &mut self.cvs[*i as usize];
                                    if let Value::Ref(cell) = slot {
                                        *cell.borrow_mut() = new_arr;
                                    } else {
                                        *slot = new_arr;
                                    }
                                }
                                crate::Operand::Tmp(i) => {
                                    if tmps.len() <= *i as usize {
                                        tmps.resize(*i as usize + 1, Value::Null);
                                    }
                                    tmps[*i as usize] = new_arr;
                                }
                                _ => {}
                            }
                        }
                        self.store(&op.result, result, tmps);
                        pc += 1;
                        continue;
                    }
                    if name == "array_multisort" {
                        // args: array, [order|flag]…, array, … — flags follow
                        // the array they apply to
                        let mut arrays: Vec<(Vec<Value>, Vec<Key>)> = Vec::new();
                        let mut err = None;
                        for a in argv.iter() {
                            match a {
                                Value::Array(arr) => arrays.push((
                                    arr.iter().map(|(_, v)| v.clone()).collect(),
                                    arr.iter().map(|(k, _)| k.clone()).collect(),
                                )),
                                Value::Int(_) => {}
                                _ => {
                                    err = Some(runtime_error(
                                        "TypeError",
                                        "array_multisort(): Argument #1 ($array) must be an array or a sort flag",
                                    ));
                                    break;
                                }
                            }
                        }
                        if err.is_none() && arrays.is_empty() {
                            err = Some(runtime_error(
                                "ArgumentCountError",
                                "array_multisort() expects at least 1 argument, 0 given",
                            ));
                        }
                        if err.is_none() {
                            let n = arrays[0].0.len();
                            if arrays.iter().any(|(v, _)| v.len() != n) {
                                err = Some(runtime_error(
                                    "ValueError",
                                    "Array sizes are inconsistent",
                                ));
                            }
                        }
                        if err.is_none() {
                            // per-array (order, flag) from the args that follow it
                            let mut specs: Vec<(i64, i64)> = Vec::new();
                            let (mut cur_order, mut cur_flag) = (4i64, 0i64);
                            let mut arr_idx = 0usize;
                            for a in argv.iter() {
                                match a {
                                    Value::Array(_) => {
                                        if arr_idx > 0 {
                                            specs.push((cur_order, cur_flag));
                                        }
                                        arr_idx += 1;
                                        (cur_order, cur_flag) = (4, 0);
                                    }
                                    Value::Int(v) if *v == 3 || *v == 4 => cur_order = *v,
                                    Value::Int(v) => cur_flag = *v,
                                    _ => {}
                                }
                            }
                            specs.push((cur_order, cur_flag));
                            let n = arrays[0].0.len();
                            let mut idx: Vec<usize> = (0..n).collect();
                            let vals: Vec<Vec<Value>> =
                                arrays.iter().map(|(v, _)| v.clone()).collect();
                            // stable multi-key sort: later arrays break ties of
                            // earlier ones (zend applies arrays in order)
                            idx.sort_by(|&x, &y| {
                                for (ai, (ord, fl)) in specs.iter().enumerate() {
                                    let av = &vals[ai][x];
                                    let bv = &vals[ai][y];
                                    let c = match fl {
                                        1 => compare_num(av, bv), // SORT_NUMERIC
                                        2 => cmp_bytes(&to_string(av), &to_string(bv)), // SORT_STRING
                                        _ => compare(av, bv, true), // SORT_REGULAR
                                    };
                                    let c = if *ord == 3 { -c } else { c };
                                    if c != 0 {
                                        return c.cmp(&0);
                                    }
                                }
                                std::cmp::Ordering::Equal
                            });
                            // rebuild: int keys reindex, string keys are kept
                            let new_arrays: Vec<PhpArray> = arrays
                                .iter()
                                .map(|(v, keys)| {
                                    let mut out = PhpArray::new();
                                    let all_str =
                                        keys.iter().all(|k| matches!(k, Key::Str(_)));
                                    for &i in &idx {
                                        if all_str {
                                            out.insert(keys[i].clone(), v[i].clone());
                                        } else {
                                            out.push(v[i].clone());
                                        }
                                    }
                                    out
                                })
                                .collect();
                            // write each array back to its argument operand
                            // (operands holding flags — constants — are skipped
                            // by matching on the loaded value)
                            let mut ai = 0usize;
                            for a0 in op.args.iter() {
                                if !matches!(self.load(a0, tmps), Value::Array(_)) {
                                    continue;
                                }
                                match a0 {
                                    crate::Operand::Cvs(i) => {
                                        let slot = &mut self.cvs[*i as usize];
                                        let v = Value::Array(Rc::new(new_arrays[ai].clone()));
                                        if let Value::Ref(cell) = slot {
                                            *cell.borrow_mut() = v;
                                        } else {
                                            *slot = v;
                                        }
                                        ai += 1;
                                    }
                                    crate::Operand::Tmp(i) => {
                                        if tmps.len() <= *i as usize {
                                            tmps.resize(*i as usize + 1, Value::Null);
                                        }
                                        tmps[*i as usize] =
                                            Value::Array(Rc::new(new_arrays[ai].clone()));
                                        ai += 1;
                                    }
                                    _ => {}
                                }
                            }
                        }
                        if let Some(e) = err {
                            match self.catch_in_frame(ops, pc, &e) {
                                Some(h) => {
                                    self.pending_exception = Some(e);
                                    pc = h;
                                }
                                None => return Err(e),
                            }
                            continue;
                        }
                        self.store(&op.result, Value::Bool(true), tmps);
                        pc += 1;
                        continue;
                    }
                    if name == "usort" {
                        // in-place sort: arg0's operand is rewritten afterwards
                        self.call_stack.push((
                            self.entry_file.clone(),
                            self.current_line,
                            format!("usort({})", argv.iter().map(|v| trace_arg(v)).collect::<Vec<_>>().join(", ")),
                            argv.clone(),
                        ));
                        let (sorted, err) = match argv.first() {
                            Some(Value::Array(arr)) => {
                                let mut items: Vec<Value> =
                                    arr.iter().map(|(_, v)| v.clone()).collect();
                                let cb = argv.get(1).cloned().unwrap_or(Value::Null);
                                let mut err = None;
                                for i in 1..items.len() {
                                    let mut j = i;
                                    while j > 0 {
                                        match self.call_callback(
                                            &cb,
                                            &[items[j - 1].clone(), items[j].clone()],
                                        ) {
                                            Ok(v) => {
                                                if to_num(&v).as_i64() > 0 {
                                                    items.swap(j - 1, j);
                                                    j -= 1;
                                                } else {
                                                    break;
                                                }
                                            }
                                            Err(e) => {
                                                err = Some(e);
                                                break;
                                            }
                                        }
                                    }
                                    if err.is_some() {
                                        break;
                                    }
                                }
                                (items, err)
                            }
                            _ => (Vec::new(), None),
                        };
                        if let Some(e) = err {
                            self.call_stack.pop();
                            match self.catch_in_frame(ops, pc, &e) {
                                Some(h) => {
                                    self.pending_exception = Some(e);
                                    pc = h;
                                }
                                None => return Err(e),
                            }
                            continue;
                        }
                        self.call_stack.pop();
                        // store the sorted array back into arg0's slot
                        if let Some(a0) = op.args.first() {
                            match a0 {
                                crate::Operand::Cvs(i) => {
                                    let slot = &mut self.cvs[*i as usize];
                                    if let Value::Ref(cell) = slot {
                                        *cell.borrow_mut() =
                                            Value::Array(PhpArray::packed(sorted));
                                    } else {
                                        *slot = Value::Array(PhpArray::packed(sorted));
                                    }
                                }
                                crate::Operand::Tmp(i) => {
                                    if tmps.len() <= *i as usize {
                                        tmps.resize(*i as usize + 1, Value::Null);
                                    }
                                    tmps[*i as usize] = Value::Array(PhpArray::packed(sorted));
                                }
                                _ => {}
                            }
                        }
                        self.store(&op.result, Value::Bool(true), tmps);
                        pc += 1;
                        continue;
                    }
                    if let Some(func) = self.functions.get(&name).cloned() {
                        if func.is_generator {
                            let v = self.start_generator(&func, &argv);
                            self.store(&op.result, v, tmps);
                            pc += 1;
                            continue;
                        }
                    }
                    let v = if let Some(func) = self.functions.get(&name).cloned() {
                        let saved_fname = std::mem::replace(&mut self.caller_fn_name, name.clone());
                        // #[\Deprecated] notice / #[\NoDiscard] warning
                        if func.attrs.iter().any(|(n, _)| n == "Deprecated") {
                            self.deprecation_notice(&func, None, &name);
                        }
                        if op.discard && func.attrs.iter().any(|(n, _)| n == "NoDiscard") {
                            self.nodiscard_warning("function", &name);
                        }
                        // named arguments bind by parameter name
                        let argv = self.reorder_named(&argv, &arg_names, &func.params, &func.defaults);
                        // by-ref params without spread/named: re-load the
                        // operands keeping Ref cells so they alias the caller
                        let (mut argv, settle) = if !op.spread.iter().any(|&s| s)
                            && arg_names.iter().all(|n| n.is_none())
                            && func.by_ref.iter().any(|&b| b)
                        {
                            self.lift_ref_args(&func, op, tmps)
                        } else {
                            (argv, Vec::new())
                        };
                        let v = self.invoke_with_class_and_this(&func, &argv, None, None);
                        self.settle_ref_args(&func, op, &settle, tmps, &mut argv);
                        self.caller_fn_name = saved_fname;
                        let v = match v {
                            Ok(v) => v,
                            Err(ex) => match self.catch_in_frame(ops, pc, &ex) {
                                Some(h) => {
                                    self.pending_exception = Some(ex);
                                    pc = h;
                                    continue;
                                }
                                None => return Err(ex),
                            },
                        };
                        self.store(&op.result, v, tmps);
                        pc += 1;
                        continue;
                        #[allow(unreachable_code)]
                        // userland function: new frame (Rust recursion; an
                        // explicit VM stack replaces this for generators later)
                        // Prepare the callee's frame first, while self.cvs is
                        // still the caller's (by-ref slots must alias it).
                        let mut frame = vec![Value::Null; func.ops.cv_names.len()];
                        for (i, p) in func.params.iter().enumerate() {
                            let is_ref = func.by_ref.get(i).copied().unwrap_or(false);
                            let slot = func.ops.cv_names.iter().position(|n| n == p);
                            if is_ref {
                                if let (Some(argop), Some(slot)) = (op.args.get(i), slot) {
                                    let cur = self.load(argop, tmps);
                                    let cell = Rc::new(RefCell::new(cur.deref_clone()));
                                    let refv = Value::Ref(cell);
                                    // alias the caller's slot to the shared cell
                                    self.store(&Some(argop.clone()), refv.clone(), tmps);
                                    frame[slot] = refv;
                                }
                            } else if let Some(slot) = slot {
                                let val = argv.get(i).cloned().or_else(|| func.defaults.get(i).cloned().flatten().map(|d| self.resolve_const_default(&d)));
                                frame[slot] = val.unwrap_or(Value::Null);
                            }
                        }
                        let saved = std::mem::replace(&mut self.cvs, frame);
        // defined: parameters and $this bind at entry; locals start undefined
let mut dfl = vec![false; func.ops.cv_names.len()];
for (i, p) in func.params.iter().enumerate() {
    if let Some(slot) = func.ops.cv_names.iter().position(|n| n == p) {
        dfl[slot] = true;
    }
}
if let Some(slot) = func.ops.cv_names.iter().position(|n| n == "this") {
    dfl[slot] = true;
}
for (slot, name) in func.ops.cv_names.iter().enumerate() {
    if ["_SERVER", "_GET", "_POST", "_COOKIE", "_FILES", "_REQUEST", "_ENV"].contains(&name.as_str()) {
        dfl[slot] = true;
    }
}
let saved_defined = std::mem::replace(&mut self.defined_cvs, dfl);
                        let saved_statics = std::mem::take(&mut self.static_cvs);
                        let saved_globals = std::mem::take(&mut self.global_cvs);
                        let saved_names =
                            std::mem::replace(&mut self.current_cv_names, func.ops.cv_names.clone());
                        let mut ftmps: Vec<Value> = Vec::new();
                        let ret = self.run_frame(&func.ops.ops, &mut ftmps);
                        self.cvs = saved;
        self.defined_cvs = saved_defined;
                        self.static_cvs = saved_statics;
                        self.global_cvs = saved_globals;
                        self.current_cv_names = saved_names;
                        match ret {
                            Ok(v) => v,
                            Err(ex) => match self.catch_in_frame(ops, pc, &ex) {
                                Some(h) => {
                                    self.pending_exception = Some(ex);
                                    pc = h;
                                    continue;
                                }
                                None => return Err(ex),
                            },
                        }
                    } else {
                        // callback-taking builtins get a trace frame for
                        // the builtin call itself (php shows array_map(...))
                        let cb_builtin = matches!(
                            name.as_str(),
                            "array_map" | "array_filter" | "array_walk"
                                | "usort" | "uasort" | "uksort" | "preg_replace_callback"
                        );
                        if cb_builtin {
                            let desc = format!(
                                "{name}({})",
                                argv.iter().map(|v| trace_arg(v)).collect::<Vec<_>>().join(", ")
                            );
                            self.call_stack.push((
                                self.entry_file.clone(),
                                self.current_line,
                                desc,
                                argv.clone(),
                            ));
                        }
                        let v = self.call(&name, &argv);
                        if cb_builtin {
                            self.call_stack.pop();
                        }
                        v
                    };
                    // preg_* fills $matches by reference; find the first CV
                    // argument after the pattern/subject
                    if let Some(m) = self.pending_matches.take() {
                        let target = op
                            .args
                            .iter()
                            .skip(1)
                            .find_map(|a| match a {
                                crate::Operand::Cvs(i) => Some(*i),
                                _ => None,
                            });
                        if let Some(i) = target {
                            let slot = &mut self.cvs[i as usize];
                            if let Value::Ref(cell) = slot {
                                *cell.borrow_mut() = Value::Array(Rc::new(m));
                            } else {
                                *slot = Value::Array(Rc::new(m));
                            }
                        }
                    }
                    // preg_replace's &$count: exactly the 5th argument slot
                    if let Some(n) = self.pending_count.take() {
                        if let Some(crate::Operand::Cvs(i)) = op.args.get(4) {
                            let slot = &mut self.cvs[*i as usize];
                            if let Value::Ref(cell) = slot {
                                *cell.borrow_mut() = Value::Int(n);
                            } else {
                                *slot = Value::Int(n);
                            }
                        }
                    }
                    // a callback inside the builtin threw
                    if let Some(ex) = self.builtin_error.take() {
                        match self.catch_in_frame(ops, pc, &ex) {
                            Some(h) => {
                                self.pending_exception = Some(ex);
                                pc = h;
                                continue;
                            }
                            None => return Err(ex),
                        }
                    }
                    // builtins signal errors via typed exception objects
                    let v = match is_runtime_error_value(&v) {
                        Some(ex) => match self.catch_in_frame(ops, pc, &ex) {
                            Some(h) => {
                                self.pending_exception = Some(ex);
                                pc = h;
                                continue;
                            }
                            None => return Err(ex),
                        },
                        None => v,
                    };
                    self.store(&op.result, v, tmps);
                    pc += 1;
                }
                crate::OpKind::New => {
                    let cname = String::from_utf8_lossy(&to_string(&self.load(op.op1.as_ref().unwrap(), tmps))).into_owned();
                    // by-ref ctor params: lift Ref cells at the call site
                    let ctor = self.find_method(&cname, "__construct");
                    let (mut argv, settle): (Vec<Value>, Vec<(usize, bool)>) = match &ctor {
                        Some(f) if !op.spread.iter().any(|&s| s) && f.by_ref.iter().any(|&b| b) => {
                            self.lift_ref_args(f, op, tmps)
                        }
                        _ => (
                            op.args.iter().map(|o| self.load(o, tmps)).collect(),
                            Vec::new(),
                        ),
                    };
                    match self.construct(&cname, &argv) {
                        Ok(v) => {
                            if let Some(f) = &ctor {
                                self.settle_ref_args(f, op, &settle, tmps, &mut argv);
                            }
                            self.store(&op.result, v, tmps);
                            pc += 1;
                        }
                        Err(ex) => match self.catch_in_frame(ops, pc, &ex) {
                            Some(h) => {
                                self.pending_exception = Some(ex);
                                pc = h;
                            }
                            None => return Err(ex),
                        },
                    }
                }
                crate::OpKind::MethodCall => {
                    let obj = self.load(op.op1.as_ref().unwrap(), tmps);
                    let mname = String::from_utf8_lossy(&to_string(&self.load(op.op2.as_ref().unwrap(), tmps))).into_owned();
                    let loaded: Vec<Value> = op.args.iter().map(|o| self.load(o, tmps)).collect();
                    let (argv, arg_names) = self.expand_spread(&loaded, &op.spread, &op.arg_names);
                    // #[\NoDiscard]: warn when the statement discards the result
                    if op.discard {
                        if let Value::Object(o) = &obj {
                            let class = o.class.to_string();
                            if self
                                .find_method(&class, &mname)
                                .map(|f| f.attrs.iter().any(|(n, _)| n == "NoDiscard"))
                                .unwrap_or(false)
                            {
                                self.nodiscard_warning("method", &format!("{class}::{mname}"));
                            }
                        }
                    }
                    // named arguments bind by the method's parameter names
                    let (argv, mfunc): (Vec<Value>, Option<crate::Function>) = match &obj {
                        Value::Object(o) => {
                            let class = o.class.to_string();
                            match self.find_method(&class, &mname) {
                                Some(f) => {
                                    let argv = self.reorder_named(&argv, &arg_names, &f.params, &f.defaults);
                                    (argv, Some(f))
                                }
                                None => (argv, None),
                            }
                        }
                        _ => (argv, None),
                    };
                    // by-ref params: lift Ref cells at the call site
                    let (mut argv, settle) = match &mfunc {
                        Some(f) if !op.spread.iter().any(|&s| s)
                            && arg_names.iter().all(|n| n.is_none())
                            && f.by_ref.iter().any(|&b| b) =>
                        {
                            self.lift_ref_args(f, op, tmps)
                        }
                        _ => (argv, Vec::new()),
                    };
                    let v = match self.call_method(&obj, &mname, &argv) {
                        Ok(v) => v,
                        Err(ex) => match self.catch_in_frame(ops, pc, &ex) {
                            Some(h) => {
                                self.pending_exception = Some(ex);
                                pc = h;
                                continue;
                            }
                            None => return Err(ex),
                        },
                    };
                    if let Some(f) = &mfunc {
                        self.settle_ref_args(f, op, &settle, tmps, &mut argv);
                    }
                    // a builtin method (reflection invoke) threw
                    if let Some(ex) = self.builtin_error.take() {
                        match self.catch_in_frame(ops, pc, &ex) {
                            Some(h) => {
                                self.pending_exception = Some(ex);
                                pc = h;
                                continue;
                            }
                            None => return Err(ex),
                        }
                    }
                    // methods signal errors via typed exception objects too
                    let v = match is_runtime_error_value(&v) {
                        Some(ex) => match self.catch_in_frame(ops, pc, &ex) {
                            Some(h) => {
                                self.pending_exception = Some(ex);
                                pc = h;
                                continue;
                            }
                            None => return Err(ex),
                        },
                        None => v,
                    };
                    self.store(&op.result, v, tmps);
                    pc += 1;
                }
                crate::OpKind::StaticCallOp => {
                    let word = String::from_utf8_lossy(&to_string(&self.load(op.op1.as_ref().unwrap(), tmps))).into_owned();
                    let mname = String::from_utf8_lossy(&to_string(&self.load(op.op2.as_ref().unwrap(), tmps))).into_owned();
                    let loaded: Vec<Value> = op.args.iter().map(|o| self.load(o, tmps)).collect();
                    let (argv, arg_names) = self.expand_spread(&loaded, &op.spread, &op.arg_names);
                    // resolve parent/self/static against the running frame's $this
                    let this_slot = self.current_cv_names.iter().position(|n| n == "this");
                    let this = this_slot.and_then(|i| self.cvs.get(i)).cloned();
                    // Closure::bind
                    if word == "Closure" && (mname == "bind" || mname == "fromCallable") {
                        let v = self.closure_bind(&argv);
                        self.store(&op.result, v, tmps);
                        pc += 1;
                        continue;
                    }
                    // enum static methods: from, tryFrom, cases
                    if let Some(def) = self.enums.get(&word).cloned() {
                        let v = match mname.as_str() {
                            "from" | "tryFrom" => {
                                let needle = argv.first().cloned().unwrap_or(Value::Null);
                                let found = def.cases.iter().find(|c| {
                                    def.consts.get(*c).map(|v| v.loose_eq(&needle)).unwrap_or(false)
                                });
                                match (found, mname.as_str()) {
                                    (Some(c), _) => Value::EnumCase(Rc::new(php_vm::EnumCaseVal {
                                        enum_name: word.clone(),
                                        name: c.clone(),
                                        value: def.consts.get(c).cloned().unwrap_or(Value::Null),
                                    })),
                                    (None, "from") => {
                                        // ValueError
                                        let mut props = PhpArray::new();
                                        props.insert(
                                            php_vm::Key::Str(PhpStr::new(b"message".to_vec())),
                                            Value::Str(PhpStr::new(
                                                format!("\"{}\" is not a valid backing value for enum {word}", String::from_utf8_lossy(&to_string(&needle))).into_bytes(),
                                            )),
                                        );
                                        return Err(Value::Object(Rc::new(ObjRef {
                                            class: Rc::from("ValueError"),
                                            handle: 0,
                                            props: RefCell::new(props),
                                        })));
                                    }
                                    (None, _) => Value::Null,
                                }
                            }
                            "cases" => {
                                let mut out = PhpArray::new();
                                for c in &def.cases {
                                    out.push(Value::EnumCase(Rc::new(php_vm::EnumCaseVal {
                                        enum_name: word.clone(),
                                        name: c.clone(),
                                        value: def.consts.get(c).cloned().unwrap_or(Value::Null),
                                    })));
                                }
                                Value::Array(Rc::new(out))
                            }
                            _ => Value::Null,
                        };
                        self.store(&op.result, v, tmps);
                        pc += 1;
                        continue;
                    }
                    let target_class = self.resolve_class_word(&word);
                    // parent::__construct on builtin exception bases
                    if mname == "__construct"
                        && (is_builtin_exception(&target_class)
                            || self.builtin_exception(&target_class, "Exception")
                            || self.builtin_exception(&target_class, "Error"))
                        && this.is_some()
                    {
                        if let Some(Value::Object(o)) = &this {
                            let mut props = o.props.borrow_mut();
                            if let Some(m) = argv.first() {
                                props.insert(
                                    php_vm::Key::Str(PhpStr::new(b"message".to_vec())),
                                    m.clone(),
                                );
                            }
                            if let Some(c) = argv.get(1) {
                                props.insert(php_vm::Key::Str(PhpStr::new(b"code".to_vec())), c.clone());
                            }
                        }
                        self.store(&op.result, Value::Null, tmps);
                        pc += 1;
                        continue;
                    }
                    let func = self.find_method(&target_class, &mname);
                    // #[\Deprecated] notice / #[\NoDiscard] warning
                    if let Some(f) = &func {
                        if f.attrs.iter().any(|(n, _)| n == "Deprecated") {
                            let f = f.clone();
                            // name the DECLARING class
                            let decl = self
                                .find_method_in(&target_class, &mname)
                                .map(|(c, _)| c)
                                .unwrap_or_else(|| target_class.clone());
                            self.deprecation_notice(&f, Some(&decl), &mname);
                        }
                        if op.discard && f.attrs.iter().any(|(n, _)| n == "NoDiscard") {
                            self.nodiscard_warning("method", &format!("{target_class}::{mname}"));
                        }
                    }
                    let v = match (func, &this) {
                        (Some(f), Some(obj)) => {
                            // parent::method() with $this: receiver keeps $this,
                            // class context is the resolved target
                            let argv = self.reorder_named(&argv, &arg_names, &f.params, &f.defaults);
                            self.invoke_with_class_and_this(
                                &f,
                                &argv,
                                Some(target_class.clone()),
                                Some(obj.clone()),
                            )
                        }
                        (Some(f), None) => {
                            // static call: class context = resolved target class
                            let argv = self.reorder_named(&argv, &arg_names, &f.params, &f.defaults);
                            // by-ref params: lift Ref cells at the call site
                            let (mut argv, settle) = if !op.spread.iter().any(|&s| s)
                                && arg_names.iter().all(|n| n.is_none())
                                && f.by_ref.iter().any(|&b| b)
                            {
                                self.lift_ref_args(&f, op, tmps)
                            } else {
                                (argv, Vec::new())
                            };
                            let r = self.invoke_with_class(&f, &argv, Some(target_class.clone()));
                            self.settle_ref_args(&f, op, &settle, tmps, &mut argv);
                            r
                        }
                        (None, _) => {
                            // __callStatic fallback for undefined static methods
                            match self.find_method(&target_class, "__callStatic") {
                                Some(f) => self.invoke_with_class(
                                    &f,
                                    &[
                                        Value::Str(PhpStr::new(mname.as_bytes().to_vec())),
                                        Value::Array(PhpArray::packed(argv.clone())),
                                    ],
                                    Some(target_class.clone()),
                                ),
                                None => Ok(self.error_value(&format!(
                                    "Call to undefined method {target_class}::{mname}()"
                                ))),
                            }
                        }
                    };
                    let v = match v {
                        Ok(v) => v,
                        Err(ex) => match self.catch_in_frame(ops, pc, &ex) {
                            Some(h) => {
                                self.pending_exception = Some(ex);
                                pc = h;
                                continue;
                            }
                            None => return Err(ex),
                        },
                    };
                    // static calls signal errors via typed objects too
                    let v = match is_runtime_error_value(&v) {
                        Some(ex) => match self.catch_in_frame(ops, pc, &ex) {
                            Some(h) => {
                                self.pending_exception = Some(ex);
                                pc = h;
                                continue;
                            }
                            None => return Err(ex),
                        },
                        None => v,
                    };
                    self.store(&op.result, v, tmps);
                    pc += 1;
                }
                crate::OpKind::Inc => {
                    let path = self.load(op.op1.as_ref().unwrap(), tmps);
                    let flag = match op.op2.as_ref() {
                        Some(crate::Operand::Const(Value::Int(i))) => *i,
                        _ => 0,
                    };
                    let v = self.do_include(&path, flag as u8, tmps);
                    // an exception thrown inside the included/eval'd code
                    if let Some(ex) = self.builtin_error.take() {
                        match self.catch_in_frame(ops, pc, &ex) {
                            Some(h) => {
                                self.pending_exception = Some(ex);
                                pc = h;
                                continue;
                            }
                            None => return Err(ex),
                        }
                    }
                    self.store(&op.result, v, tmps);
                    pc += 1;
                }
                crate::OpKind::StaticInit => {
                    let id = match op.op2.as_ref() {
                        Some(crate::Operand::Const(Value::Int(i))) => *i as u64,
                        _ => 0,
                    };
                    if !self.statics.contains_key(&id) {
                        let init = op
                            .args
                            .first()
                            .map(|o| self.load(o, tmps))
                            .unwrap_or(Value::Null);
                        self.statics.insert(id, init);
                    }
                    // bind the CV to the static's current value (by value;
                    // write-back happens via StaticSet at function exit — for
                    // the common patterns we copy through on every reference)
                    let v = self.statics.get(&id).cloned().unwrap_or(Value::Null);
                    self.store(&op.op1, v, tmps);
                    // track which CVs are statics in this frame for write-back
                    if let Some(crate::Operand::Cvs(i)) = &op.op1 {
                        if self.static_cvs.len() <= *i as usize {
                            self.static_cvs.resize(*i as usize + 1, None);
                        }
                        self.static_cvs[*i as usize] = Some(id);
                    }
                    pc += 1;
                }
                crate::OpKind::BindGlobal => {
                    // global $x: share the main frame's Ref cell for the name
                    if let Some(crate::Operand::Cvs(i)) = &op.op1 {
                        let name = self.current_cv_names.get(*i as usize).cloned();
                        if let Some(name) = name {
                            if self.defined_cvs.len() <= *i as usize {
                                self.defined_cvs.resize(*i as usize + 1, false);
                            }
                            self.defined_cvs[*i as usize] = true;
                            if let Some(gslot) = self.global_names.iter().position(|n| *n == name) {
                                // alias: copy the shared Ref cell into this frame
                                self.cvs[*i as usize] = self.globals[gslot].clone();
                                if self.global_cvs.len() <= *i as usize {
                                    self.global_cvs.resize(*i as usize + 1, None);
                                }
                                self.global_cvs[*i as usize] = Some(gslot);
                            }
                        }
                    }
                    pc += 1;
                }
                crate::OpKind::MakeRef => {
                    // op1 = destination slot, op2 = source slot: share one Ref cell
                    let src_val = self.load(op.op2.as_ref().unwrap(), tmps);
                    // tmps hold call results — alias when that call returned
                    // by ref; load() would deref, so read the slot directly
                    let raw = match op.op2.as_ref().unwrap() {
                        crate::Operand::Tmp(i) => tmps.get(*i as usize).cloned(),
                        crate::Operand::Cvs(i) => self.cvs.get(*i as usize).cloned(),
                        _ => None,
                    };
                    let src = raw.unwrap_or_else(|| src_val.clone());
                    let mut set_slot = |o: &Option<crate::Operand>, v: Value| {
                        // slot REPLACE, not store-through: `$b =& ...` makes
                        // $b the reference itself (run() pre-wraps main CVs
                        // in cells, so store() would nest into them)
                        match o {
                            Some(crate::Operand::Cvs(i)) => {
                                if self.defined_cvs.len() <= *i as usize {
                                    self.defined_cvs.resize(*i as usize + 1, false);
                                }
                                self.defined_cvs[*i as usize] = true;
                                self.cvs[*i as usize] = v.clone();
                                // main-frame slot replacement must stay
                                // visible through `global $x` (globals copy)
                                if self.frame_is_main {
                                    if let Some(gslot) = self
                                        .global_names
                                        .iter()
                                        .position(|n| Some(n) == self.current_cv_names.get(*i as usize))
                                    {
                                        if self.globals.len() > gslot {
                                            self.globals[gslot] = v;
                                        }
                                    }
                                }
                            }
                            Some(crate::Operand::Tmp(i)) => {
                                if tmps.len() <= *i as usize {
                                    tmps.resize(*i as usize + 1, Value::Null);
                                }
                                tmps[*i as usize] = v;
                            }
                            _ => {}
                        }
                    };
                    match (op.op2.as_ref().unwrap(), src) {
                        // source already IS a reference — alias the same cell
                        (_, Value::Ref(cell)) => {
                            let refv = Value::Ref(cell);
                            set_slot(&op.op1, refv.clone());
                            set_slot(&op.op2, refv);
                        }
                        // plain variable: box it, both slots share the cell
                        (crate::Operand::Cvs(_), v) => {
                            let cell = Rc::new(RefCell::new(v.deref_clone()));
                            let refv = Value::Ref(cell);
                            set_slot(&op.op1, refv.clone());
                            set_slot(&op.op2, refv);
                        }
                        // not a variable (constant, value-returning call):
                        // php assigns by value + a notice
                        (_, v) => {
                            self.raise_error(8, "Only variables should be assigned by reference");
                            self.store(&op.op1, v, tmps);
                        }
                    }
                    pc += 1;
                }
                crate::OpKind::UnsetOp => {
                    match (op.op1.as_ref(), op.op2.as_ref()) {
                        // unset($a[k]): op1 = array base, op2 = key
                        (Some(base), Some(key)) => {
                            let k = self.load(key, tmps);
                            let mut arr = self.load(base, tmps);
                            // ArrayAccess objects
                            if let Value::Object(_) = &arr {
                                let _ = self.call_method(&arr, "offsetUnset", &[k]);
                                pc += 1;
                                continue;
                            }
                            if let Value::Array(a) = &mut arr {
                                Rc::make_mut(a).unset(&crate::value_key(&k));
                            }
                            self.store(&Some(base.clone()), arr, tmps);
                        }
                        // unset($v)
                        (Some(crate::Operand::Cvs(i)), None) => {
                            self.cvs[*i as usize] = Value::Null;
                        }
                        (Some(crate::Operand::Tmp(i)), None) => {
                            if tmps.len() > *i as usize {
                                tmps[*i as usize] = Value::Null;
                            }
                        }
                        _ => {}
                    }
                    pc += 1;
                }
                crate::OpKind::AssignStaticProp => {
                    // op1 = class word, op2 = prop name, value in result
                    let word = String::from_utf8_lossy(&to_string(&self.load(op.op1.as_ref().unwrap(), tmps))).into_owned();
                    let pname = String::from_utf8_lossy(&to_string(&self.load(op.op2.as_ref().unwrap(), tmps))).into_owned();
                    let val = self.load(op.result.as_ref().unwrap(), tmps);
                    let target = self.resolve_class_word(&word);
                    self.class_statics.insert((target, pname), val);
                    pc += 1;
                }
                crate::OpKind::AssignDimProp => {
                    // op1 = object, op2 = key (Null = append), value in result,
                    // args[0] = property name
                    let obj = self.load(op.op1.as_ref().unwrap(), tmps);
                    let key = self.load(op.op2.as_ref().unwrap(), tmps);
                    let val = self.load(op.result.as_ref().unwrap(), tmps);
                    let pname = op.args.first().map(|o| self.load(o, tmps)).unwrap_or(Value::Null);
                    if let Value::Object(o) = &obj {
                        let mut props = o.props.borrow().clone();
                        if let Some(slot) =
                            props.get_mut(&crate::value_key(&pname))
                        {
                            if let Value::Array(a) = slot {
                                let a = Rc::make_mut(a);
                                match key {
                                    Value::Null => a.push(val),
                                    k => a.insert(crate::value_key(&k), val),
                                }
                            } else {
                                // auto-vivify: property becomes an array
                                let mut a = PhpArray::new();
                                match key {
                                    Value::Null => a.push(val),
                                    k => a.insert(crate::value_key(&k), val),
                                }
                                *slot = Value::Array(Rc::new(a));
                            }
                        } else {
                            let mut a = PhpArray::new();
                            match key {
                                Value::Null => a.push(val),
                                k => a.insert(crate::value_key(&k), val),
                            }
                            props.insert(crate::value_key(&pname), Value::Array(Rc::new(a)));
                        }
                        *o.props.borrow_mut() = props;
                    }
                    pc += 1;
                }
                crate::OpKind::AssignProp => {
                    // op1 = object, op2 = prop name, value in result
                    let obj = self.load(op.op1.as_ref().unwrap(), tmps);
                    let name = self.load(op.op2.as_ref().unwrap(), tmps);
                    let val = self.load(op.result.as_ref().unwrap(), tmps);
                    if let Value::Object(o) = &obj {
                        let class = o.class.to_string();
                        let prop_str = String::from_utf8_lossy(&to_string(&name)).into_owned();
                        // property hooks: set hook intercepts writes
                        let set_hook = format!("__hookSet_{prop_str}");
                        let key = (class.clone(), prop_str.clone());
                        if !self.active_hooks.contains(&key)
                            && self.find_method(&class, &set_hook).is_some()
                        {
                            self.active_hooks.insert(key);
                            let argv2 = vec![val.clone()];
                            let _ = self.call_method(&obj, &set_hook, &argv2);
                            self.active_hooks.remove(&(class, prop_str));
                            pc += 1;
                            continue;
                        }
                        let declared_exists = o.props.borrow().get(&crate::value_key(&name)).is_some()
                            || self
                                .classes
                                .get(&class)
                                .map(|d| find_prop_meta(&class, d, &prop_str, self).is_some())
                                .unwrap_or(false);
                        if !declared_exists && self.find_method(&class, "__set").is_some() {
                            let argv2 = vec![Value::Str(PhpStr::new(to_string(&name))), val.clone()];
                            let v = self.call_method(&obj, "__set", &argv2);
                            if let Err(ex) = v {
                                match self.catch_in_frame(ops, pc, &ex) {
                                    Some(h) => {
                                        self.pending_exception = Some(ex);
                                        pc = h;
                                        continue;
                                    }
                                    None => return Err(ex),
                                }
                            }
                            pc += 1;
                            continue;
                        }
                        // declared type check (weak mode)
                        let prop_name = String::from_utf8_lossy(&to_string(&name)).into_owned();
                        let declared = self
                            .classes
                            .get(&class)
                            .and_then(|d| find_prop_meta(&class, d, &prop_name, self));
                        if let Some((t, vis, set_vis, defc)) = declared {
                            // asymmetric write visibility takes precedence on
                            // writes; scope check is against the DEFINING class
                            if set_vis > 0 {
                                let caller_class = self.current_class.clone();
                                let allowed = match &caller_class {
                                    Some(c) => {
                                        if set_vis == 2 {
                                            c == &defc
                                        } else {
                                            self.class_is_a(c, &defc)
                                        }
                                    }
                                    None => false,
                                };
                                if !allowed {
                                    let scope = caller_class.clone().unwrap_or_else(|| "global scope".into());
                                    let m = if set_vis != vis {
                                        format!(
                                            "Cannot modify {}(set) property {}::${} from {scope}",
                                            if set_vis == 2 { "private" } else { "protected" },
                                            defc,
                                            prop_name
                                        )
                                    } else {
                                        format!(
                                            "Cannot access {} property {}::${}",
                                            if set_vis == 2 { "private" } else { "protected" },
                                            defc,
                                            prop_name
                                        )
                                    };
                                    let ex = self.error_value(&m);
                                    match self.catch_in_frame(ops, pc, &ex) {
                                        Some(h) => {
                                            self.pending_exception = Some(ex);
                                            pc = h;
                                            continue;
                                        }
                                        None => return Err(ex),
                                    }
                                }
                            }
                            // visibility check (against the defining class)
                            if vis > 0 {
                                let caller_class = self.current_class.clone();
                                let allowed = match &caller_class {
                                    Some(c) => {
                                        if vis == 2 {
                                            c == &defc
                                        } else {
                                            self.class_is_a(c, &defc)
                                        }
                                    }
                                    None => false,
                                };
                                if !allowed {
                                    let m = format!(
                                        "Cannot access {} property {}::${}",
                                        if vis == 2 { "private" } else { "protected" },
                                        defc,
                                        prop_name
                                    );
                                    let ex = self.error_value(&m);
                                    match self.catch_in_frame(ops, pc, &ex) {
                                        Some(h) => {
                                            self.pending_exception = Some(ex);
                                            pc = h;
                                            continue;
                                        }
                                        None => return Err(ex),
                                    }
                                }
                            }
                            if let Some(pt) = &t {
                                if self.coerce_arg(&val, &Some(pt.clone())).is_err() {
                                    let m = format!(
                                        "Cannot assign {} to property {}::${} of type {}",
                                        get_type_name(&val),
                                        class,
                                        String::from_utf8_lossy(&to_string(&name)),
                                        type_name(pt)
                                    );
                                    let ex = self.type_error(&m);
                                    match self.catch_in_frame(ops, pc, &ex) {
                                        Some(h) => {
                                            self.pending_exception = Some(ex);
                                            pc = h;
                                            continue;
                                        }
                                        None => return Err(ex),
                                    }
                                }
                            }
                        }
                        o.props.borrow_mut().insert(crate::value_key(&name), val);
                    }
                    pc += 1;
                }
                crate::OpKind::AssignDimDeep => {
                    // op1 = root, op2 = value, args = index path (outermost
                    // first; Null marks an append `[]`)
                    let val = self.load(op.op2.as_ref().unwrap(), tmps);
                    let root = self.load(op.op1.as_ref().unwrap(), tmps);
                    if let Value::Object(_) = &root {
                        let k0 = op
                            .args
                            .first()
                            .map(|o| self.load(o, tmps))
                            .unwrap_or(Value::Null);
                        let _ = self.call_method(&root, "offsetSet", &[k0, val]);
                        pc += 1;
                        continue;
                    }
                    // resolve append keys (Null) against each level's next_free
                    let mut resolved: Vec<Value> = Vec::with_capacity(op.args.len());
                    let mut cur = root.clone();
                    for o in &op.args {
                        let k = self.load(o, tmps);
                        let k = if matches!(k, Value::Null) {
                            match &cur {
                                Value::Array(a) => Value::Int(a.next_index()),
                                _ => Value::Int(0),
                            }
                        } else {
                            k
                        };
                        match &cur {
                            Value::Array(a) => {
                                let key = crate::value_key(&k);
                                cur = a.get(&key).cloned().unwrap_or(Value::Null);
                            }
                            _ => cur = Value::Null,
                        }
                        resolved.push(k);
                    }
                    let new_root = self.deep_dim_write(root, &resolved, val);
                    if let Some(ex) = is_runtime_error_value(&new_root) {
                        match self.catch_in_frame(ops, pc, &ex) {
                            Some(h) => {
                                self.pending_exception = Some(ex);
                                pc = h;
                                continue;
                            }
                            None => return Err(ex),
                        }
                    }
                    self.store(&op.op1, new_root, tmps);
                    pc += 1;
                }
                crate::OpKind::AssignDim => {
                    // op1 = array CV/TMP, op2 = key (Null = append), result/value in result
                    let key = self.load(op.op2.as_ref().unwrap(), tmps);
                    let val = self.load(op.result.as_ref().unwrap(), tmps);
                    let mut arr = self.load(op.op1.as_ref().unwrap(), tmps);
                    // ArrayAccess objects: append uses [] -> offsetSet(null, v)
                    if let Value::Object(_) = &arr {
                        let k = if matches!(key, Value::Null) { Value::Null } else { key };
                        let _ = self.call_method(&arr, "offsetSet", &[k, val]);
                        pc += 1;
                        continue;
                    }
                    // null auto-vivifies into an array ($b[0] = x on unset $b)
                    if matches!(arr, Value::Null) {
                        arr = Value::Array(Rc::new(PhpArray::new()));
                    }
                    match &mut arr {
                        Value::Array(a) => {
                            let a = Rc::make_mut(a);
                            // writing over a Ref element goes through the cell
                            // (the element is aliased, e.g. foreach &$v)
                            if let k @ Value::Null = key {
                                let _ = k;
                                a.push(val);
                            } else {
                                let k = crate::value_key(&key);
                                if let Some(Value::Ref(cell)) = a.get(&k).cloned() {
                                    *cell.borrow_mut() = val;
                                } else {
                                    a.insert(k, val);
                                }
                            }
                        }
                        Value::Str(s) => {
                            // string offset write: $s[0] = 'H'
                            let idx = match &key {
                                Value::Int(i) => Some(*i),
                                Value::Str(sk) => match php_vm::num_str(&sk.bytes) {
                                    Some(php_vm::Num::Int(i)) => Some(i),
                                    _ => None,
                                },
                                _ => None,
                            };
                            if let Some(i) = idx {
                                let rep = match &val {
                                    Value::Str(b) if b.bytes.len() == 1 => b.bytes[0],
                                    Value::Int(n) => *n as u8,
                                    _ => continue,
                                };
                                let s = Rc::make_mut(s);
                                if (i as usize) == s.bytes.len() {
                                    s.bytes.push(rep);
                                } else if (i as usize) < s.bytes.len() {
                                    s.bytes[i as usize] = rep;
                                }
                            }
                        }
                        _ => {}
                    }
                    // store back: through a Ref cell base (chained writes)
                    // or into the plain (CV) slot
                    match op.op1.as_ref().unwrap() {
                        crate::Operand::Cvs(i) => {
                            if let Value::Ref(cell) = &self.cvs[*i as usize] {
                                *cell.borrow_mut() = arr;
                            } else {
                                self.store(&op.op1, arr, tmps);
                            }
                        }
                        crate::Operand::Tmp(i) => {
                            if let Some(Value::Ref(cell)) = tmps.get(*i as usize) {
                                *cell.borrow_mut() = arr;
                            } else {
                                self.store(&op.op1, arr, tmps);
                            }
                        }
                        _ => self.store(&op.op1, arr, tmps),
                    }
                    pc += 1;
                }
                crate::OpKind::AddArrayElement => {
                    // result holds the array under construction
                    let mut arr = op
                        .result
                        .as_ref()
                        .map(|o| self.load(o, tmps))
                        .unwrap_or(Value::Array(PhpArray::packed(Vec::new())));
                    let val = self.load(op.op1.as_ref().unwrap(), tmps);
                    let key = op.op2.as_ref().map(|o| self.load(o, tmps));
                    if let Value::Array(a) = &mut arr {
                        let a = Rc::make_mut(a);
                        match key {
                            Some(k) => a.insert(crate::value_key(&k), val),
                            None => a.push(val),
                        }
                    }
                    self.store(&op.result, arr, tmps);
                    pc += 1;
                }
                kind => {
                    // undefined-variable warning on reads of never-assigned
                    // CVs (PHP 8 E_WARNING); array-fetch and string ops read
                    // their bases through this path
                    if matches!(
                        kind,
                        crate::OpKind::FetchDimR
                            | crate::OpKind::Concat
                            | crate::OpKind::CastString
                            | crate::OpKind::CoalesceOp
                    ) {
                        self.warn_undefined(op.op1.as_ref());
                    }
                    let a = op.op1.as_ref().map(|o| self.load(o, tmps));
                    let b = op.op2.as_ref().map(|o| self.load(o, tmps));
                    let v = self.execute(kind, a, b);
                    // runtime error signals (undefined constants etc.) throw
                    let v = match is_runtime_error_value(&v) {
                        Some(ex) => match self.catch_in_frame(ops, pc, &ex) {
                            Some(h) => {
                                self.pending_exception = Some(ex);
                                pc = h;
                                continue;
                            }
                            None => return Err(ex),
                        },
                        None => v,
                    };
                    if let Some(res) = &op.result {
                        self.store(&Some(res.clone()), v, tmps);
                    }
                    pc += 1;
                }
            }
        }
        Ok(Value::Null)
    }

    fn execute(&mut self, kind: crate::OpKind, a: Option<Value>, b: Option<Value>) -> Value {
        use crate::OpKind::*;
        let a = a.unwrap_or(Value::Null);
        match &kind {
            Add | Sub | Mul | Div | Mod | Pow | Sl | Sr | BitAnd | BitOr | BitXor => {
                // leading-numeric string operand ("5x"): E_WARNING, prefix used
                for v in [&a, b.as_ref().unwrap_or(&Value::Null)] {
                    if let Value::Str(s) = v {
                        if matches!(num_str_kind(&s.bytes), NumStrKind::Leading) {
                            self.raise_error(2, "A non-numeric value encountered");
                        }
                    }
                }
                arith(kind, &a, b.as_ref().unwrap_or(&Value::Null))
            }
            Concat => {
                let l = self.stringify(&a);
                let r = self.stringify(b.as_ref().unwrap_or(&Value::Null));
                let mut s = l;
                s.extend(r);
                Value::Str(PhpStr::new(s))
            }
            IsEqual => Value::Bool(a.loose_eq(b.as_ref().unwrap_or(&Value::Null))),
            IsNotEqual => Value::Bool(!a.loose_eq(b.as_ref().unwrap_or(&Value::Null))),
            IsIdentical => Value::Bool(strict_eq(&a, b.as_ref().unwrap_or(&Value::Null))),
            IsNotIdentical => Value::Bool(!strict_eq(&a, b.as_ref().unwrap_or(&Value::Null))),
            IsSmaller => Value::Bool(compare(&a, b.as_ref().unwrap_or(&Value::Null), true) < 0),
            IsSmallerOrEqual => Value::Bool(compare(&a, b.as_ref().unwrap_or(&Value::Null), true) <= 0),
            IsGreater => Value::Bool(compare(&a, b.as_ref().unwrap_or(&Value::Null), false) > 0),
            IsGreaterOrEqual => Value::Bool(compare(&a, b.as_ref().unwrap_or(&Value::Null), false) >= 0),
            Spaceship => Value::Int(compare(&a, b.as_ref().unwrap_or(&Value::Null), true) as i64),
            Bool | BoolXor => Value::Bool(a.is_falsy() ^ b.as_ref().unwrap_or(&Value::Null).is_falsy()),
            BoolNot => Value::Bool(a.is_falsy()),
            UnaryMinus => match a {
                Value::Int(i) => Value::Int(-i),
                Value::Float(f) => Value::Float(-f),
                Value::Null => Value::Int(0),
                v => Value::Float(-to_num(&v).as_f64()),
            },
            BitNot => match a {
                Value::Int(i) => Value::Int(!i),
                Value::Str(s) => {
                    Value::Str(PhpStr::new(s.bytes.iter().map(|b| !b).collect()))
                }
                v => Value::Int(!to_num(&v).as_i64()),
            },
            CastString => Value::Str(PhpStr::new(self.stringify(&a))),
            CoalesceOp => Value::Bool(!matches!(a, Value::Null)),
            IssetOp => Value::Bool(!matches!(a, Value::Null)),
            CloneOp => {
                // deep-ish copy: new Rc with cloned props, then __clone;
                // op2 (when present) holds the clone-with overrides array
                if let Value::Object(o) = &a {
                    let mut props = o.props.borrow().clone();
                    if let Some(Value::Array(ov)) = &b {
                        let class = o.class.to_string();
                        for (k, v) in ov.iter() {
                            let key = k.clone();
                            let pname = match &key {
                                php_vm::Key::Int(i) => i.to_string(),
                                php_vm::Key::Str(s) => String::from_utf8_lossy(&s.bytes).into_owned(),
                            };
                            // write-visibility rules (set-vis), like AssignProp
                            if let Some(def) = self.classes.get(&class) {
                                if let Some((_, _, set_vis, _defc)) =
                                    find_prop_meta(&class, def, &pname, self)
                                {
                                    if set_vis > 0 {
                                        let caller = self.current_class.clone();
                                        let allowed = match &caller {
                                            Some(c) => {
                                                if set_vis == 2 {
                                                    c == &class
                                                } else {
                                                    self.class_is_a(c, &class)
                                                }
                                            }
                                            None => false,
                                        };
                                        if !allowed {
                                            let m = if set_vis == 2 {
                                                format!(
                                                    "Cannot modify private(set) property {class}::${pname} from {}",
                                                    caller.unwrap_or_else(|| "global scope".into())
                                                )
                                            } else {
                                                format!(
                                                    "Cannot access protected property {class}::${pname}"
                                                )
                                            };
                                            return self.error_value(&m);
                                        }
                                    }
                                }
                            }
                            // unknown key -> dynamic property (deprecation)
                            if self.classes.get(&class).map(|d| find_prop_meta(&class, d, &pname, self).is_none()).unwrap_or(true)
                                && props.get(&crate::value_key(&Value::Str(PhpStr::new(pname.as_bytes().to_vec())))).is_none()
                            {
                                let msg = format!(
                                    "Creation of dynamic property {}::${} is deprecated",
                                    class, pname
                                );
                                let out = format!(
                                    "\nDeprecated: {msg} in {file} on line {line}\n",
                                    file = self.entry_file,
                                    line = self.current_line
                                );
                                match self.ob_stack.last_mut() {
                                    Some((buf, _)) => buf.extend_from_slice(out.as_bytes()),
                                    None => self.output.extend_from_slice(out.as_bytes()),
                                }
                            }
                            props.insert(key, v.clone());
                        }
                    }
                    self.next_obj_handle += 1;
                    let newobj = Value::Object(Rc::new(ObjRef {
                        class: o.class.clone(),
                        handle: self.next_obj_handle,
                        props: RefCell::new(props),
                    }));
                    let class = o.class.to_string();
                    if self.find_method(&class, "__clone").is_some() {
                        if let Ok(_) = self.call_method(&newobj, "__clone", &[]) {
                            return newobj;
                        }
                    }
                    return newobj;
                }
                a.clone()
            }
            FetchConst => {
                let name = to_string(&a);
                if let Some(v) = self.constants.get(&name) {
                    return v.clone();
                }
                match name.as_slice() {
                    b"E_ALL" => Value::Int(30719),
                    b"E_ERROR" | b"E_PARSE" | b"E_CORE_ERROR" | b"E_COMPILE_ERROR" => Value::Int(1),
                    b"E_WARNING" | b"E_CORE_WARNING" | b"E_COMPILE_WARNING" => Value::Int(2),
                    b"E_NOTICE" => Value::Int(8),
                    b"E_STRICT" => Value::Int(2048),
                    b"E_DEPRECATED" | b"E_USER_DEPRECATED" => Value::Int(8192),
                    b"E_USER_ERROR" => Value::Int(256),
                    b"E_USER_WARNING" => Value::Int(512),
                    b"E_USER_NOTICE" => Value::Int(1024),
                    b"M_PI" => Value::Float(std::f64::consts::PI),
                    b"M_E" => Value::Float(std::f64::consts::E),
                    b"PHP_INT_MAX" => Value::Int(i64::MAX),
                    b"PHP_INT_MIN" => Value::Int(i64::MIN),
                    b"PHP_INT_SIZE" => Value::Int(8),
                    b"PHP_FLOAT_EPSILON" => Value::Float(f64::EPSILON),
                    b"PHP_EOL" => Value::Str(PhpStr::new(b"\n".to_vec())),
                    b"PHP_VERSION" => Value::Str(PhpStr::new(b"8.5.11".to_vec())),
                    b"PHP_OS" => Value::Str(PhpStr::new(b"Darwin".to_vec())),
                    b"PHP_OS_FAMILY" => Value::Str(PhpStr::new(b"Darwin".to_vec())),
                    b"PHP_EXTRA_VERSION" => Value::Str(PhpStr::new(Vec::new())),
                    b"PHP_MAJOR_VERSION" => Value::Int(8),
                    b"PHP_MINOR_VERSION" => Value::Int(5),
                    b"PHP_RELEASE_VERSION" => Value::Int(11),
                    b"PHP_VERSION_ID" => Value::Int(80511),
                    b"PHP_DEBUG" => Value::Bool(false),
                    b"PHP_ZTS" => Value::Bool(false),
                    b"PHP_SAPI" => Value::Str(PhpStr::new(b"cli".to_vec())),
                    b"PATH_SEPARATOR" => Value::Str(PhpStr::new(b":".to_vec())),
                    b"DIRECTORY_SEPARATOR" => Value::Str(PhpStr::new(b"/".to_vec())),
                    b"M_SQRT2" => Value::Float(std::f64::consts::SQRT_2),
                    b"INF" => Value::Float(f64::INFINITY),
                    b"NAN" => Value::Float(f64::NAN),
                    b"LC_ALL" => Value::Int(0),
                    b"LC_COLLATE" => Value::Int(1),
                    b"LC_CTYPE" => Value::Int(2),
                    b"LC_MONETARY" => Value::Int(3),
                    b"LC_NUMERIC" => Value::Int(4),
                    b"LC_TIME" => Value::Int(5),
                    b"LC_MESSAGES" => Value::Int(6),
                    b"SORT_ASC" => Value::Int(4),
                    b"SORT_DESC" => Value::Int(3),
                    b"SORT_REGULAR" => Value::Int(0),
                    b"SORT_NUMERIC" => Value::Int(1),
                    b"SORT_STRING" => Value::Int(2),
                    b"SORT_LOCALE_STRING" => Value::Int(5),
                    b"SORT_NATURAL" => Value::Int(6),
                    b"SORT_FLAG_CASE" => Value::Int(8),
                    b"STR_PAD_RIGHT" => Value::Int(1),
                    b"STR_PAD_LEFT" => Value::Int(0),
                    b"STR_PAD_BOTH" => Value::Int(2),
                    b"ARRAY_FILTER_USE_KEY" => Value::Int(2),
                    b"ARRAY_FILTER_USE_BOTH" => Value::Int(1),
                    b"COUNT_NORMAL" => Value::Int(0),
                    b"COUNT_RECURSIVE" => Value::Int(1),
                    b"ENT_COMPAT" => Value::Int(2),
                    b"ENT_QUOTES" => Value::Int(3),
                    b"ENT_NOQUOTES" => Value::Int(0),
                    b"ENT_IGNORE" => Value::Int(4),
                    b"ENT_SUBSTITUTE" => Value::Int(8),
                    b"ENT_DISALLOWED" => Value::Int(128),
                    b"ENT_HTML401" => Value::Int(0),
                    b"ENT_XML1" => Value::Int(16),
                    b"ENT_XHTML" => Value::Int(32),
                    b"ENT_HTML5" => Value::Int(48),
                    b"PHP_ROUND_HALF_UP" => Value::Int(1),
                    b"PHP_ROUND_HALF_DOWN" => Value::Int(2),
                    b"PHP_ROUND_HALF_EVEN" => Value::Int(3),
                    b"PHP_ROUND_HALF_ODD" => Value::Int(4),
                    b"JSON_ERROR_NONE" => Value::Int(0),
                    b"JSON_ERROR_SYNTAX" => Value::Int(4),
                    b"JSON_FORCE_OBJECT" => Value::Int(16),
                    b"JSON_PRETTY_PRINT" => Value::Int(128),
                    b"JSON_UNESCAPED_SLASHES" => Value::Int(64),
                    b"JSON_UNESCAPED_UNICODE" => Value::Int(256),
                    b"JSON_THROW_ON_ERROR" => Value::Int(4194304),
                    b"PREG_PATTERN_ORDER" => Value::Int(1),
                    b"PREG_SET_ORDER" => Value::Int(2),
                    b"PREG_SPLIT_NO_EMPTY" => Value::Int(1),
                    b"PREG_OFFSET_CAPTURE" => Value::Int(256),
                    b"FILE_APPEND" => Value::Int(8),
                    b"LOCK_EX" => Value::Int(2),
                    b"SEEK_SET" => Value::Int(0),
                    b"SEEK_CUR" => Value::Int(1),
                    b"SEEK_END" => Value::Int(2),
                    _ => {
                        // PHP 8: undefined constant is an Error
                        let mut props = PhpArray::new();
                        props.insert(
                            php_vm::Key::Str(PhpStr::new(b"message".to_vec())),
                            Value::Str(PhpStr::new(
                                format!("Undefined constant \"{}\"", String::from_utf8_lossy(&name)).into_bytes(),
                            )),
                        );
                        return Value::Object(Rc::new(ObjRef {
                            class: Rc::from("Error"),
                            handle: 0,
                            props: RefCell::new(props),
                        }));
                    }
                }
            }
            IsNotNull => Value::Bool(!matches!(a, Value::Null)),
            GenAlive => {
                // generator exhausted probe: false when the subject is a
                // generator AND the last fetch yielded null (frame returned)
                match &a {
                    Value::Generator(g) => {
                        let null = matches!(b, Some(Value::Null) | None);
                        Value::Bool(!(null && g.borrow().done))
                    }
                    _ => Value::Bool(true),
                }
            }
            GenValid => {
                // op1 = subject, op2 = pos (array/plain-object) or last
                // fetched (legacy); validity precedes the fetch
                let pos = match &b {
                    Some(Value::Int(i)) => Some(*i),
                    _ => None,
                };
                match &a {
                    Value::Generator(g) => Value::Bool(!g.borrow().done),
                    Value::Array(arr) => match pos {
                        Some(p) => Value::Bool((p as usize) < arr.len()),
                        None => Value::Bool(!matches!(b, Some(Value::Null))),
                    },
                    Value::Object(o) => {
                        let class = o.class.to_string();
                        let has_valid = self.find_method(&class, "valid").is_some()
                            || matches!(class.as_str(), "ArrayObject" | "ArrayIterator" | "Generator");
                        if has_valid {
                            match self.call_method(&a, "valid", &[]) {
                                Ok(v) => v,
                                Err(_) => Value::Bool(false),
                            }
                        } else {
                            // plain object: pos < visible-prop count
                            let n = o.props.borrow().len();
                            let _ = n;
                            let props = o
                                .props
                                .borrow()
                                .iter()
                                .filter(|(k, _)| {
                                    // visibility from the current scope
                                    match k {
                                        php_vm::Key::Str(s) => {
                                            let name =
                                                String::from_utf8_lossy(&s.bytes).into_owned();
                                            match self.classes.get(&class) {
                                                Some(def) => {
                                                    match find_prop_meta(&class, def, &name, self)
                                                    {
                                                        Some((_, vis, _, _)) => {
                                                            vis == 0 || self.current_class.is_some()
                                                        }
                                                        None => true,
                                                    }
                                                }
                                                None => true,
                                            }
                                        }
                                        _ => true,
                                    }
                                })
                                .count();
                            let p = pos.unwrap_or(0);
                            Value::Bool((p as usize) < props)
                        }
                    }
                    _ => Value::Bool(!matches!(b, Some(Value::Null))),
                }
            }
            InstanceofOp => {
                let cname = String::from_utf8_lossy(&to_string(b.as_ref().unwrap_or(&Value::Null))).into_owned();
                match &a {
                    Value::Object(o) => Value::Bool(self.class_is_a(&o.class.to_string(), &cname)),
                    Value::EnumCase(ec) => Value::Bool(self.class_is_a(&ec.enum_name, &cname)),
                    Value::Null => Value::Bool(false),
                    _ => Value::Bool(false),
                }
            }
            FetchStaticProp => {
                let cname = String::from_utf8_lossy(&to_string(&a)).into_owned();
                let pname = String::from_utf8_lossy(&to_string(b.as_ref().unwrap_or(&Value::Null))).into_owned();
                let target = self.resolve_class_word(&cname);
                // first access: resolve constant-named keys in array defaults
                // (define("X",0) … array(X=>…) — the value folded as a string
                // key at compile time; the constant may exist only at runtime)
                if !self.static_defaults_resolved.contains(&(target.clone(), pname.clone())) {
                    self.static_defaults_resolved.insert((target.clone(), pname.clone()));
                    if let Some(v) = self.class_statics.get(&(target.clone(), pname.clone())) {
                        if let Value::Array(arr) = v {
                            let mut a2 = (**arr).clone();
                            let keys: Vec<php_vm::Key> = a2.iter().map(|(k, _)| k).collect();
                            let mut changed = false;
                            for k in keys {
                                if let php_vm::Key::Str(s) = &k {
                                    if let Some(cv) = self.constants.get(&s.bytes).cloned() {
                                        let val = a2.get(&k).cloned().unwrap_or(Value::Null);
                                        a2.unset(&k);
                                        a2.insert(crate::value_key(&cv), val);
                                        changed = true;
                                    }
                                }
                            }
                            if changed {
                                self.class_statics.insert((target.clone(), pname.clone()), Value::Array(Rc::new(a2)));
                            }
                        }
                    }
                }
                self.class_statics
                    .get(&(target, pname))
                    .cloned()
                    .unwrap_or(Value::Null)
            }
            FetchPropR => {
                let name = to_string(b.as_ref().unwrap_or(&Value::Null));
                // read visibility for declared properties
                if let Value::Object(o) = &a {
                    let class = o.class.to_string();
                    let prop_str = String::from_utf8_lossy(&name).into_owned();
                    if let Some(def) = self.classes.get(&class) {
                        if let Some((_, vis, _, _)) = find_prop_meta(&class, def, &prop_str, self) {
                            if vis > 0 {
                                let caller_class = self.current_class.clone();
                                let allowed = match &caller_class {
                                    Some(c) => {
                                        if vis == 2 {
                                            c == &class
                                        } else {
                                            self.class_is_a(c, &class)
                                        }
                                    }
                                    None => false,
                                };
                                if !allowed {
                                    let m = format!(
                                        "Cannot access {} property {}::${}",
                                        if vis == 2 { "private" } else { "protected" },
                                        class,
                                        prop_str
                                    );
                                    return self.type_error(&m);
                                }
                            }
                        }
                    }
                }
                // property hooks: get hook intercepts reads
                if let Value::Object(o) = &a {
                    let class = o.class.to_string();
                    let prop = String::from_utf8_lossy(&name).into_owned();
                    let key = (class.clone(), prop.clone());
                    let hook = format!("__hookGet_{prop}");
                    if !self.active_hooks.contains(&key)
                        && self.find_method(&class, &hook).is_some()
                    {
                        self.active_hooks.insert(key);
                        let v = self.call_method(&a, &hook, &[]);
                        self.active_hooks.remove(&(class, prop));
                        if let Ok(v) = v {
                            return v;
                        }
                    }
                }
                // __get fallback for missing declared properties
                if let Value::Object(o) = &a {
                    let class = o.class.to_string();
                    let has = o.props.borrow().get(&crate::value_key(b.as_ref().unwrap_or(&Value::Null))).is_some()
                        || find_prop_meta(&class, self.classes.get(&class).unwrap_or(&dummy_def()), &String::from_utf8_lossy(&name), self).is_some();
                    if !has && self.find_method(&class, "__get").is_some() {
                        match self.call_method(&a, "__get", &[Value::Str(PhpStr::new(name.clone()))]) {
                            Ok(v) => return v,
                            Err(ex) => {
                                // __get threw — surface via the builtin error
                                // channel (execute() can't propagate Err)
                                self.builtin_error = Some(ex);
                                return Value::Null;
                            }
                        }
                    }
                }
                if let Value::EnumCase(ec) = &a {
                    return if name == b"value" {
                        ec.value.clone()
                    } else if name == b"name" {
                        Value::Str(PhpStr::new(ec.name.as_bytes().to_vec()))
                    } else {
                        Value::Null
                    };
                }
                match &a {
                    Value::Object(o) => o
                        .props
                        .borrow()
                        .get(&php_vm::Key::Str(PhpStr::new(name)))
                        .cloned()
                        .unwrap_or(Value::Null),
                    _ => Value::Null,
                }
            }
            FetchClassConst => {
                let cname = to_string(&a);
                let const_name = to_string(b.as_ref().unwrap_or(&Value::Null));
                let cname = String::from_utf8_lossy(&cname).into_owned();
                let const_name = String::from_utf8_lossy(&const_name).into_owned();
                // enum case access: Suit::Hearts
                if let Some(def) = self.enums.get(&cname) {
                    if let Some(v) = def.consts.get(&const_name) {
                        return Value::EnumCase(Rc::new(php_vm::EnumCaseVal {
                            enum_name: cname.clone(),
                            name: const_name.clone(),
                            value: v.clone(),
                        }));
                    }
                    // ::from / ::tryFrom / ::cases handled via class-word calls
                }
                if const_name == "class" {
                    // Foo::class (case-insensitive keyword)
                    let resolved = self.resolve_class_word(&cname);
                    return Value::Str(PhpStr::new(resolved.into_bytes()));
                }
                self.lookup_class_const(&cname, &const_name)
            }
            UnsetOp => {
                // handled in run() for CVs (needs &mut cvs); scalar form here is a no-op
                Value::Null
            }
            FetchElem => {
                // foreach over ArrayAccess/iterator objects: current value
                if let Value::Object(o) = &a {
                    // builtin iterator methods (SPL ArrayObject etc.) dispatch
                    // through call_method; user iterators via find_method
                    let has_current = self.find_method(&o.class.to_string(), "current").is_some()
                        || matches!(o.class.to_string().as_str(), "ArrayObject" | "ArrayIterator" | "Generator");
                    if has_current {
                        if let Ok(v) = self.call_method(&a, "current", &[]) {
                            return v;
                        }
                    }
                    // plain object: iterate props visible from the calling
                    // scope (global: public only)
                    let pos = match &b {
                        Some(Value::Int(i)) => *i,
                        _ => 0,
                    };
                    let class = o.class.to_string();
                    let visible = |k: &php_vm::Key| -> bool {
                        match k {
                            php_vm::Key::Str(s) => {
                                let name = String::from_utf8_lossy(&s.bytes).into_owned();
                                match self.classes.get(&class) {
                                    Some(def) => match find_prop_meta(&class, def, &name, self) {
                                        Some((_, vis, _, _)) => {
                                            vis == 0
                                                || self.current_class.is_some()
                                        }
                                        None => true, // dynamic prop
                                    },
                                    None => true,
                                }
                            }
                            _ => true,
                        }
                    };
                    let props: Vec<_> = o
                        .props
                        .borrow()
                        .iter()
                        .filter(|(k, _)| visible(k))
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect();
                    if (pos as usize) < props.len() {
                        return props[pos as usize].1.clone();
                    }
                    return Value::Null;
                }
                // generators: advance one step and yield the value
                if let Value::Generator(_) = &a {
                    let gid = a.gen_id();
                    return match self.gen_step(&a) {
                        GenStep::Yielded(k, v) => {
                            self.last_gen_key.borrow_mut().insert(gid, k);
                            self.last_gen_current.borrow_mut().insert(gid, v.clone());
                            v
                        }
                        GenStep::Returned(_) | GenStep::Threw(_) => Value::Null,
                    };
                }
                let key = b.unwrap_or(Value::Null);
                let pos = match key {
                    Value::Int(i) => i,
                    _ => 0,
                };
                match &a {
                    Value::Array(arr) => {
                        let items: Vec<_> = arr.iter().collect();
                        if (pos as usize) < items.len() {
                            items[pos as usize].1.clone()
                        } else {
                            Value::Null
                        }
                    }
                    _ => Value::Null,
                }
            }
            FetchKey => {
                // foreach over objects: current key
                if let Value::Object(o) = &a {
                    let has_key = self.find_method(&o.class.to_string(), "key").is_some()
                        || matches!(o.class.to_string().as_str(), "ArrayObject" | "ArrayIterator");
                    if has_key {
                        if let Ok(k) = self.call_method(&a, "key", &[]) {
                            return k;
                        }
                    }
                    // plain object: prop name at pos
                    let pos = match &b {
                        Some(Value::Int(i)) => *i,
                        _ => 0,
                    };
                    let props: Vec<_> = o.props.borrow().iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                    if (pos as usize) < props.len() {
                        return match props[pos as usize].0 {
                            php_vm::Key::Int(i) => Value::Int(i),
                            php_vm::Key::Str(ref s) => Value::Str(s.clone()),
                        };
                    }
                    return Value::Null;
                }
                // generators: the step was already advanced by FetchElem in the
                // same iteration; cache the last key per generator id
                if let Value::Generator(_) = &a {
                    return self.last_gen_key.borrow().get(&a.gen_id()).cloned().unwrap_or(Value::Null);
                }
                let key = b.unwrap_or(Value::Null);
                let pos = match key {
                    Value::Int(i) => i,
                    _ => 0,
                };
                match &a {
                    Value::Array(arr) => {
                        let items: Vec<_> = arr.iter().collect();
                        if (pos as usize) < items.len() {
                            match items[pos as usize].0.clone() {
                                php_vm::Key::Int(i) => Value::Int(i),
                                php_vm::Key::Str(s) => Value::Str(s),
                            }
                        } else {
                            Value::Null
                        }
                    }
                    _ => Value::Null,
                }
            }
            PostIncOp => {
                // foreach cursor advance; op2 may carry the subject (objects)
                let subject = b.or(Some(a.clone())).unwrap_or(Value::Null);
                if let Value::Object(o) = &subject {
                    let has_next = self.find_method(&o.class.to_string(), "next").is_some()
                        || matches!(o.class.to_string().as_str(), "ArrayObject" | "ArrayIterator");
                    if has_next {
                        let _ = self.call_method(&subject, "next", &[]);
                        return Value::Int(0);
                    }
                    // plain object: advance the pos counter (op1)
                    return Value::Int(to_num(&a).as_i64() + 1);
                }
                match a {
                    Value::Int(i) => Value::Int(i + 1),
                    v => Value::Int(to_num(&v).as_i64() + 1),
                }
            }
            CastInt => match &a {
                Value::Null => Value::Int(0),
                Value::Bool(b) => Value::Int(*b as i64),
                Value::Int(i) => Value::Int(*i),
                Value::Float(f) => Value::Int(*f as i64),
                Value::Str(_) => Value::Int(to_num(&a).as_i64()),
                _ => Value::Int(1),
            },
            CastFloat => Value::Float(to_num(&a).as_f64()),
            CastBool => Value::Bool(!a.is_falsy()),
            FetchDimR => {
                let key = b.unwrap_or(Value::Null);
                // ArrayAccess objects
                if let Value::Object(_) = &a {
                    if let Ok(v) = self.call_method(&a, "offsetGet", &[key.clone()]) {
                        return v;
                    }
                }
                match &a {
                    Value::Array(arr) => {
                        let k = crate::value_key(&key);
                        match arr.get(&k) {
                            Some(v) => v.clone(),
                            None => {
                                // PHP 8: "Undefined array key" warning
                                let kdesc = match &k {
                                    php_vm::Key::Int(i) => format!("{i}"),
                                    php_vm::Key::Str(s) => format!(
                                        "\"{}\"",
                                        String::from_utf8_lossy(&s.bytes)
                                    ),
                                };
                                self.raise_error(2, &format!("Undefined array key {kdesc}"));
                                Value::Null
                            }
                        }
                    }
                    Value::Str(s) => {
                        // string offset: numeric-string key -> byte; a
                        // non-numeric key reads offset 0 (php 8 warns)
                        let idx = match key {
                            Value::Int(i) => Some(i),
                            Value::Str(sk) => match php_vm::num_str(&sk.bytes) {
                                Some(php_vm::Num::Int(i)) => Some(i),
                                _ => Some(0),
                            },
                            _ => None,
                        };
                        match idx {
                            Some(i) if i >= 0 && (i as usize) < s.bytes.len() => {
                                Value::Str(PhpStr::new(vec![s.bytes[i as usize]]))
                            }
                            _ => Value::Str(PhpStr::new(Vec::new())),
                        }
                    }
                    Value::Null => {
                        self.raise_error(2, "Trying to access array offset on null");
                        Value::Null
                    }
                    _ => Value::Null,
                }
            }
            FetchDimIs => {
                // BP_VAR_IS fetch: no warnings (the ?? left operand)
                let key = b.unwrap_or(Value::Null);
                if let Value::Object(_) = &a {
                    if let Ok(v) = self.call_method(&a, "offsetGet", &[key.clone()]) {
                        return v;
                    }
                }
                match &a {
                    Value::Array(arr) => arr
                        .get(&crate::value_key(&key))
                        .cloned()
                        .unwrap_or(Value::Null),
                    Value::Str(s) => {
                        let idx = match key {
                            Value::Int(i) => Some(i),
                            Value::Str(sk) => match php_vm::num_str(&sk.bytes) {
                                Some(php_vm::Num::Int(i)) => Some(i),
                                _ => Some(0),
                            },
                            _ => None,
                        };
                        match idx {
                            Some(i) if i >= 0 && (i as usize) < s.bytes.len() => {
                                Value::Str(PhpStr::new(vec![s.bytes[i as usize]]))
                            }
                            _ => Value::Str(PhpStr::new(Vec::new())),
                        }
                    }
                    _ => Value::Null,
                }
            }
            InitArray => Value::Array(PhpArray::packed(Vec::new())),
            _ => Value::Null,
        }
    }

    /// E_WARNING for reading a never-assigned CV (PHP 8 semantics).
    fn warn_undefined(&mut self, o: Option<&crate::Operand>) {
        if let Some(crate::Operand::Cvs(i)) = o {
            let idx = *i as usize;
            // run() pre-wraps main CVs in Ref cells, so the value check is
            // unreliable — the defined_cvs flag is the source of truth
            if !self.defined_cvs.get(idx).copied().unwrap_or(false) {
                let name = self.current_cv_names.get(idx).cloned().unwrap_or_default();
                self.raise_error(2, &format!("Undefined variable ${name}"));
            }
        }
    }

    fn load(&mut self, o: &crate::Operand, tmps: &mut Vec<Value>) -> Value {
        match o {
            crate::Operand::Const(v) => v.clone(),
            // loads dereference Ref cells (ZVAL_DEREF on read)
            crate::Operand::Cvs(i) => {
                let idx = *i as usize;
                if let Some(Some(id)) = self.static_cvs.get(idx) {
                    if let Some(v) = self.statics.get(id) {
                        return v.deref_clone();
                    }
                }
                self.cvs[idx].deref_clone()
            }
            crate::Operand::Tmp(i) => {
                tmps.get(*i as usize).cloned().unwrap_or(Value::Null).deref_clone()
            }
            crate::Operand::Lit(_i) => Value::Null,
        }
    }

    /// Rewrite argv for a by-ref-signature function: lift ref-taking slots.
    /// Returns argv plus the settle list: (arg index, array was shared) —
    /// after the call, unshared array cells dematerialize back to plain
    /// values (zend does this in SEND/FREE of the by-ref send).
    #[track_caller]
    /// Auto-vivify base[key0][key1]… and return the leaf's Ref cell (creating
    /// it) for by-ref dim-chain args. Returns None when a level isn't an
    /// array and can't be vivified (scalar base).
    fn dim_path_cell(
        &mut self,
        base: &crate::Operand,
        path: &[Value],
        tmps: &mut Vec<Value>,
    ) -> Option<Rc<RefCell<Value>>> {
        let mut cur = self.load(base, tmps);
        if matches!(cur, Value::Null) {
            cur = Value::Array(Rc::new(PhpArray::new()));
        }
        let Value::Array(a) = cur else {
            return None;
        };
        let mut levels: Vec<(Rc<PhpArray>, php_vm::Key)> = Vec::new();
        let mut arr = a;
        for k in &path[..path.len() - 1] {
            let key = crate::value_key(k);
            levels.push((arr.clone(), key.clone()));
            let next = match arr.get(&key).cloned() {
                Some(Value::Ref(r)) => Value::Ref(r),
                Some(Value::Array(_)) | None => {
                    let child = arr.get(&key).cloned().unwrap_or(Value::Null);
                    if matches!(child, Value::Null) {
                        Value::Array(Rc::new(PhpArray::new()))
                    } else {
                        child
                    }
                }
                _ => return None,
            };
            match next {
                Value::Array(a2) => arr = a2,
                Value::Ref(r) => match r.borrow().clone() {
                    Value::Array(a2) => {
                        // keep the ref; write-through continues inside
                        let a2 = a2.clone();
                        // future levels read through cells; simplest: convert
                        arr = a2;
                    }
                    _ => return None,
                },
                _ => return None,
            }
        }
        // leaf: ensure a cell at path.last() in arr
        let lkey = crate::value_key(path.last()?);
        let cell = match arr.get(&lkey).cloned() {
            Some(Value::Ref(r)) => r,
            Some(v) => {
                let r = Rc::new(RefCell::new(v.deref_clone()));
                let mut a2 = (*arr).clone();
                a2.insert(lkey.clone(), Value::Ref(r.clone()));
                arr = Rc::new(a2);
                r
            }
            None => {
                let r = Rc::new(RefCell::new(Value::Null));
                let mut a2 = (*arr).clone();
                a2.insert(lkey.clone(), Value::Ref(r.clone()));
                arr = Rc::new(a2);
                r
            }
        };
        // write back up the levels
        let mut cur_val = Value::Array(arr);
        for (a, key) in levels.into_iter().rev() {
            let mut a2 = (*a).clone();
            let v = if let Some(Value::Ref(r)) = a2.get(&key).cloned() {
                *r.borrow_mut() = cur_val;
                Value::Ref(r)
            } else {
                cur_val.clone()
            };
            a2.insert(key, v);
            cur_val = Value::Array(Rc::new(a2));
        }
        self.store(&Some(base.clone()), cur_val, tmps);
        Some(cell)
    }

    fn lift_ref_args(
        &mut self,
        func: &crate::Function,
        op: &crate::Op,
        tmps: &mut Vec<Value>,
    ) -> (Vec<Value>, Vec<(usize, bool)>) {
        let mut argv = Vec::with_capacity(op.args.len());
        let mut settle = Vec::new();
        for (i, o) in op.args.iter().enumerate() {
            if !func.by_ref.get(i).copied().unwrap_or(false) {
                argv.push(self.load(o, tmps));
                continue;
            }
            let origin = op.arg_refs.get(i).cloned().flatten();
            match (o, origin) {
                // array/prop arg: convert the element at its origin to a Ref
                (crate::Operand::Tmp(_), Some((base, crate::Operand::Lit(0)))) => {
                    // snapshot of a plain variable (earlier side-effecting
                    // arg forced the copy): by-ref lifts the CV itself
                    match &base {
                        crate::Operand::Cvs(i) => {
                            let idx = *i as usize;
                            match self.cvs[idx].clone() {
                                Value::Ref(_) => argv.push(self.cvs[idx].clone()),
                                v => {
                                    let cell = Rc::new(RefCell::new(v));
                                    self.cvs[idx] = Value::Ref(cell.clone());
                                    argv.push(Value::Ref(cell));
                                }
                            }
                        }
                        _ => argv.push(self.load(o, tmps)),
                    }
                }
                (crate::Operand::Tmp(_), Some((base, crate::Operand::Lit(depth)))) if depth >= 1 => {
                    // deep dim chain (Lit marker): walk the recorded path,
                    // auto-vivifying nulls, converting the leaf into a cell
                    let path: Vec<Value> = op
                        .arg_paths
                        .get(i)
                        .cloned()
                        .unwrap_or_default()
                        .iter()
                        .map(|o| self.load(o, tmps))
                        .collect();
                    if !path.is_empty() {
                        let cell = self.dim_path_cell(&base, &path, tmps);
                        if let Some(c) = cell {
                            settle.push((i, false));
                            argv.push(Value::Ref(c));
                            continue;
                        }
                    }
                    argv.push(self.load(o, tmps));
                }
                (crate::Operand::Tmp(_), Some((base, key))) => {
                    let mut b = self.load(&base, tmps);
                    // unset/null base auto-vivifies (refs($u1[0]) creates it)
                    if matches!(b, Value::Null) {
                        b = Value::Array(Rc::new(PhpArray::new()));
                    }
                    let k = self.load(&key, tmps);
                    if let Value::Array(a) = &b {
                        // cells persist only when the array itself is aliased
                        // by another by-ref argument of this same call (zend
                        // materializes them just for FETCH_DIM_W on refs);
                        // everything else folds back after the call
                        let shared = argv.iter().any(|other| {
                            if let Value::Ref(ocell) = other {
                                if let Value::Array(oa) = &ocell.borrow().deref_clone() {
                                    return Rc::ptr_eq(a, oa);
                                }
                            }
                            false
                        });
                        let mut a = (**a).clone();
                        let existing = match a.get(&crate::value_key(&k)) {
                            Some(Value::Ref(_)) => a.get(&crate::value_key(&k)).cloned(),
                            _ => None,
                        };
                        match existing {
                            // an explicit alias ($r = &$a[0]) already lives
                            // there — reuse its cell, never fold it back
                            Some(r @ Value::Ref(_)) => argv.push(r),
                            _ => {
                                let cur = a
                                    .get(&crate::value_key(&k))
                                    .cloned()
                                    .unwrap_or(Value::Null);
                                let cell = Rc::new(RefCell::new(cur.deref_clone()));
                                a.insert(crate::value_key(&k), Value::Ref(cell.clone()));
                                self.store(&Some(base.clone()), Value::Array(Rc::new(a)), tmps);
                                settle.push((i, shared));
                                argv.push(Value::Ref(cell));
                            }
                        }
                        continue;
                    }
                    argv.push(self.load(o, tmps));
                }
                (crate::Operand::Cvs(idx), _) => {
                    let idx = *idx as usize;
                    match self.cvs[idx].clone() {
                        Value::Ref(_) => argv.push(self.cvs[idx].clone()),
                        v => {
                            let cell = Rc::new(RefCell::new(v));
                            self.cvs[idx] = Value::Ref(cell.clone());
                            argv.push(Value::Ref(cell));
                        }
                    }
                }
                _ => argv.push(self.load(o, tmps)),
            }
        }
        (argv, settle)
    }

    /// After a by-ref call: dematerialize cells that ended up unshared —
    /// a plain-value array element or CV must not stay (or print as) a ref.
    fn settle_ref_args(&mut self, func: &crate::Function, op: &crate::Op, settle: &[(usize, bool)], tmps: &mut Vec<Value>, argv: &mut Vec<Value>) {
        // release our arg handles first so refcounts tell the truth below
        for v in argv.iter_mut() {
            *v = Value::Null;
        }
        for &(i, shared) in settle {
            if shared {
                continue;
            }
            let Some(Some((base, key))) = op.arg_refs.get(i).map(|o| o.clone()) else {
                continue;
            };
            if let crate::Operand::Lit(depth) = &key {
                // deep dim chain: fold the leaf cell back through the path
                if *depth >= 1 {
                    let path: Vec<Value> = op
                        .arg_paths
                        .get(i)
                        .cloned()
                        .unwrap_or_default()
                        .iter()
                        .map(|o| self.load(o, tmps))
                        .collect();
                    if !path.is_empty() {
                        // walk to the leaf's parent, folding the leaf cell
                        let mut cur = self.load(&base, tmps);
                        let mut levels: Vec<(Rc<PhpArray>, php_vm::Key)> = Vec::new();
                        for k in &path[..path.len() - 1] {
                            if let Value::Array(a) = &cur {
                                levels.push((a.clone(), crate::value_key(k)));
                                cur = a.get(&crate::value_key(k)).cloned().unwrap_or(Value::Null);
                            } else {
                                levels.clear();
                                break;
                            }
                        }
                        if let (Value::Array(a), Some(last)) = (&cur, path.last()) {
                            let mut a2 = (**a).clone();
                            let lkey = crate::value_key(last);
                            if let Some(Value::Ref(cell)) = a2.get(&lkey).cloned() {
                                // the walk's own clone keeps the count at 2
                                // count: array + a2's copy + this clone; an
                                // explicit & alias adds its own holder
                                if Rc::strong_count(&cell) <= 3 {
                                    let v = cell.borrow().clone();
                                    a2.insert(lkey, v);
                                }
                            }
                            let mut cur_val = Value::Array(Rc::new(a2));
                            for (a, key) in levels.into_iter().rev() {
                                let mut a2 = (*a).clone();
                                let v = if let Some(Value::Ref(r)) = a2.get(&key).cloned() {
                                    *r.borrow_mut() = cur_val;
                                    Value::Ref(r)
                                } else {
                                    cur_val.clone()
                                };
                                a2.insert(key, v);
                                cur_val = Value::Array(Rc::new(a2));
                            }
                            self.store(&Some(base.clone()), cur_val, tmps);
                        }
                    }
                }
                continue;
            }
            let b = self.load(&base, tmps);
            let k = self.load(&key, tmps);
            if let Value::Array(a) = &b {
                let mut a = (**a).clone();
                if let Some(Value::Ref(cell)) = a.get(&crate::value_key(&k)).cloned() {
                    // only the cell we created in the lift: fold it back
                    // to its plain value now that the call is over
                    let v = cell.borrow().clone();
                    a.insert(crate::value_key(&k), v);
                    self.store(&Some(base.clone()), Value::Array(Rc::new(a)), tmps);
                }
            }
        }
        let _ = func;
        // CV args: fold back when the callee was the only other holder
        for o in op.args.iter() {
            if let crate::Operand::Cvs(idx) = o {
                if let Value::Ref(cell) = &self.cvs[*idx as usize].clone() {
                    if Rc::strong_count(cell) == 1 {
                        let v = cell.borrow().clone();
                        self.cvs[*idx as usize] = v;
                    }
                }
            }
        }
    }

    /// Default parameter values may reference constants (f($a = CONST)):
    /// the compiler folds the NAME as a string placeholder; resolve it
    /// against the runtime constant table (recursing into array defaults).
    /// Literal string defaults equal to a constant name are rare collateral.
    fn resolve_const_default(&self, v: &Value) -> Value {
        match v {
            Value::Str(s) => self
                .constants
                .get(&s.bytes)
                .cloned()
                .unwrap_or_else(|| v.clone()),
            Value::Array(a) => {
                let mut out = PhpArray::new();
                for (k, val) in a.iter() {
                    // keys resolve too: array(THE_CONST => ...) → int key
                    let k = match k {
                        php_vm::Key::Str(s) => {
                            if let Some(cv) = self.constants.get(&s.bytes).cloned() {
                                crate::value_key(&cv)
                            } else {
                                php_vm::Key::Str(s.clone())
                            }
                        }
                        _ => k.clone(),
                    };
                    out.insert(k, self.resolve_const_default(val));
                }
                Value::Array(Rc::new(out))
            }
            _ => v.clone(),
        }
    }

    fn store(&mut self, o: &Option<crate::Operand>, v: Value, tmps: &mut Vec<Value>) {
        match o {
            Some(crate::Operand::Cvs(i)) => {
                // static/global bindings write through
                if let Some(Some(id)) = self.static_cvs.get(*i as usize) {
                    self.statics.insert(*id, v.clone());
                }
                let _ = &self.global_cvs;
                // write through Ref cells (ZEND_ASSIGN writes to the reference)
                if self.defined_cvs.len() <= *i as usize {
                    self.defined_cvs.resize(*i as usize + 1, false);
                }
                self.defined_cvs[*i as usize] = true;
                let slot = &mut self.cvs[*i as usize];
                if let Value::Ref(cell) = slot {
                    *cell.borrow_mut() = v;
                } else {
                    *slot = v;
                }
            }
            Some(crate::Operand::Tmp(i)) => {
                if tmps.len() <= *i as usize {
                    tmps.resize(*i as usize + 1, Value::Null);
                }
                tmps[*i as usize] = v;
            }
            _ => {}
        }
    }

    /// Builtin function dispatch (a real function table lands with the
    /// userland-functions milestone).
    fn call(&mut self, name: &str, argv: &[Value]) -> Value {
        match name {
            "count" | "sizeof" => match argv.first() {
                Some(Value::Array(a)) => Value::Int(a.len() as i64),
                Some(v @ Value::Object(_)) => match self.call_method(v, "count", &[]) {
                    Ok(n) => n,
                    Err(_) => Value::Int(0),
                },
                _ => Value::Int(0),
            },
            "strlen" => match argv.first() {
                // non-string args coerce silently (weak typing)
                Some(v) => Value::Int(to_string(v).len() as i64),
                None => Value::Int(0),
            },
            "var_dump" => {
                // dumps honor output buffering: swap output, then route the
                // bytes into the active ob buffer (php_output_wrapper)
                let swap = std::mem::take(&mut self.output);
                for v in argv {
                    self.var_dump(v, 0);
                }
                let dump = std::mem::replace(&mut self.output, swap);
                match self.ob_stack.last_mut() {
                    Some((buf, _)) => buf.extend(dump),
                    None => self.output.extend(dump),
                }
                Value::Null
            }
            "print_r" => {
                if let Some(v) = argv.first() {
                    let swap = std::mem::take(&mut self.output);
                    self.print_r(v, true);
                    let dump = std::mem::replace(&mut self.output, swap);
                    if matches!(argv.get(1), Some(Value::Bool(true))) {
                        return Value::Str(PhpStr::new(dump));
                    }
                    match self.ob_stack.last_mut() {
                        Some((buf, _)) => buf.extend(dump),
                        None => self.output.extend(dump),
                    }
                }
                Value::Bool(true)
            }
            "urlencode" => match argv.first() {
                Some(v) => Value::Str(PhpStr::new(
                    to_string(v)
                        .iter()
                        .flat_map(|c| match c {
                            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => vec![*c],
                            b' ' => vec![b'+'],
                            _ => format!("%{:02X}", c).into_bytes(),
                        })
                        .collect(),
                )),
                None => Value::Str(PhpStr::new(Vec::new())),
            },
            "rawurlencode" => match argv.first() {
                Some(v) => Value::Str(PhpStr::new(
                    to_string(v)
                        .iter()
                        .flat_map(|c| match c {
                            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => vec![*c],
                            _ => format!("%{:02X}", c).into_bytes(),
                        })
                        .collect(),
                )),
                None => Value::Str(PhpStr::new(Vec::new())),
            },
            "urldecode" | "rawurldecode" => match argv.first() {
                Some(v) => {
                    let b = to_string(v);
                    let mut out = Vec::with_capacity(b.len());
                    let mut i = 0;
                    while i < b.len() {
                        match b[i] {
                            b'%' if i + 2 < b.len() + 1 && i + 2 < b.len() + 1 => {
                                let hex = |c: u8| c.is_ascii_digit().then(|| c - b'0')
                                    .or_else(|| (b'a'..=b'f').contains(&c).then(|| c - b'a' + 10))
                                    .or_else(|| (b'A'..=b'F').contains(&c).then(|| c - b'A' + 10));
                                if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                                    out.push(h * 16 + l);
                                    i += 3;
                                } else {
                                    out.push(b[i]);
                                    i += 1;
                                }
                            }
                            b'+' if name == "urldecode" => {
                                out.push(b' ');
                                i += 1;
                            }
                            c => {
                                out.push(c);
                                i += 1;
                            }
                        }
                    }
                    Value::Str(PhpStr::new(out))
                }
                None => Value::Str(PhpStr::new(Vec::new())),
            },
            "strrev" => match argv.first() {
                Some(v) => Value::Str(PhpStr::new(to_string(v).iter().rev().copied().collect())),
                None => Value::Str(PhpStr::new(Vec::new())),
            },
            "strtolower" => match argv.first() {
                Some(v) => Value::Str(PhpStr::new(to_string(v).to_ascii_lowercase())),
                None => Value::Str(PhpStr::new(Vec::new())),
            },
            "strtoupper" => match argv.first() {
                Some(v) => Value::Str(PhpStr::new(to_string(v).to_ascii_uppercase())),
                None => Value::Str(PhpStr::new(Vec::new())),
            },
            "substr" => match (argv.first(), argv.get(1)) {
                (Some(Value::Str(s)), Some(Value::Int(start))) => {
                    let len = s.bytes.len() as i64;
                    let start = if *start < 0 { (*start + len).max(0) } else { *start };
                    let end = match argv.get(2) {
                        Some(Value::Int(l)) => {
                            if *l < 0 {
                                (len + *l).max(start)
                            } else {
                                (start + *l).min(len)
                            }
                        }
                        _ => len,
                    };
                    if start >= len {
                        Value::Str(PhpStr::new(Vec::new()))
                    } else {
                        Value::Str(PhpStr::new(s.bytes[start as usize..end as usize].to_vec()))
                    }
                }
                _ => Value::Str(PhpStr::new(Vec::new())),
            },
            "implode" => {
                // implode(glue, arr) | implode(arr)
                match (argv.first(), argv.get(1)) {
                    (Some(Value::Str(glue)), Some(Value::Array(arr))) => {
                        let parts: Vec<Vec<u8>> = arr.iter().map(|(_, v)| to_string(v)).collect();
                        let mut out = Vec::new();
                        for (i, p) in parts.iter().enumerate() {
                            if i > 0 {
                                out.extend(glue.bytes.iter().copied());
                            }
                            out.extend(p.iter().copied());
                        }
                        Value::Str(PhpStr::new(out))
                    }
                    (Some(Value::Array(arr)), None) | (None, Some(Value::Array(arr))) => {
                        let mut out = Vec::new();
                        for (_, v) in arr.iter() {
                            out.extend(to_string(v));
                        }
                        Value::Str(PhpStr::new(out))
                    }
                    _ => Value::Str(PhpStr::new(Vec::new())),
                }
            }
            "explode" => match (argv.first(), argv.get(1)) {
                (Some(Value::Str(sep)), Some(Value::Str(s))) => {
                    if sep.bytes.is_empty() {
                        return Value::Bool(false);
                    }
                    let mut arr = PhpArray::new();
                    let mut start = 0usize;
                    let b = &s.bytes;
                    let mut i = 0usize;
                    while i + sep.bytes.len() <= b.len() {
                        if &b[i..i + sep.bytes.len()] == &sep.bytes[..] {
                            arr.push(Value::Str(PhpStr::new(b[start..i].to_vec())));
                            i += sep.bytes.len();
                            start = i;
                        } else {
                            i += 1;
                        }
                    }
                    arr.push(Value::Str(PhpStr::new(b[start..].to_vec())));
                    Value::Array(Rc::new(arr))
                }
                _ => Value::Bool(false),
            },
            "trim" => match argv.first() {
                Some(Value::Str(s)) => {
                    let chars: &[u8] = match argv.get(1) {
                        Some(Value::Str(c)) => &c.bytes,
                        _ => b" \t\n\r\0\x0B",
                    };
                    let b = &s.bytes;
                    let start = b.iter().position(|c| !chars.contains(c)).unwrap_or(b.len());
                    let end = b.iter().rposition(|c| !chars.contains(c)).map(|i| i + 1).unwrap_or(start);
                    Value::Str(PhpStr::new(b[start..end.max(start)].to_vec()))
                }
                _ => Value::Str(PhpStr::new(Vec::new())),
            },
            "in_array" => match (argv.first(), argv.get(1)) {
                (Some(needle), Some(Value::Array(arr))) => {
                    let strict = argv.get(2).map(|v| !v.is_falsy()).unwrap_or(false);
                    let found = arr.iter().any(|(_, v)| {
                        if strict { strict_eq(needle, v) } else { needle.loose_eq(v) }
                    });
                    Value::Bool(found)
                }
                _ => Value::Bool(false),
            },
            "array_keys" => match argv.first() {
                Some(Value::Array(arr)) => {
                    let mut out = PhpArray::new();
                    for (k, _) in arr.iter() {
                        out.push(match k {
                            php_vm::Key::Int(i) => Value::Int(i),
                            php_vm::Key::Str(s) => Value::Str(s),
                        });
                    }
                    Value::Array(Rc::new(out))
                }
                _ => Value::Bool(false),
            },
            "array_values" => match argv.first() {
                Some(Value::Array(arr)) => {
                    Value::Array(PhpArray::packed(arr.iter().map(|(_, v)| v.clone()).collect()))
                }
                _ => Value::Bool(false),
            },
            "get_class" => match argv.first() {
                Some(Value::Object(o)) => Value::Str(PhpStr::new(o.class.as_bytes().to_vec())),
                _ => Value::Bool(false),
            },
            "get_parent_class" => match argv.first() {
                Some(Value::Object(o)) => {
                    let c = o.class.to_string();
                    match self.classes.get(&c).and_then(|d| d.extends.clone()) {
                        Some(p) => Value::Str(PhpStr::new(p.into_bytes())),
                        None => Value::Bool(false),
                    }
                }
                _ => Value::Bool(false),
            },
            "method_exists" => match (argv.first(), argv.get(1)) {
                (Some(Value::Object(o)), Some(Value::Str(m))) => {
                    Value::Bool(self.find_method(&o.class.to_string(), &String::from_utf8_lossy(&m.bytes)).is_some())
                }
                _ => Value::Bool(false),
            },
            "property_exists" => match (argv.first(), argv.get(1)) {
                (Some(Value::Object(o)), Some(Value::Str(m))) => Value::Bool(
                    o.props.borrow().get(&crate::value_key(&Value::Str(m.clone()))).is_some(),
                ),
                _ => Value::Bool(false),
            },
            "array_map" => {
                // array_map(callback, ...arrays) — multiple arrays call the
                // callback with one element from each, keyed by the FIRST array
                if let Some(cb) = argv.first().cloned() {
                    let arrays: Vec<Rc<PhpArray>> = argv
                        .iter()
                        .skip(1)
                        .filter_map(|v| match v {
                            Value::Array(a) => Some(a.clone()),
                            _ => None,
                        })
                        .collect();
                    if arrays.is_empty() {
                        return Value::Array(Rc::new(PhpArray::new()));
                    }
                    if arrays.len() == 1 {
                        let arr = arrays[0].clone();
                        let mut out = PhpArray::new();
                        for (k, v) in arr.iter() {
                            match self.call_callback(&cb, &[v.clone()]) {
                                Ok(r) => out.insert(k.clone(), r),
                                Err(e) => {
                                    self.builtin_error = Some(e);
                                    return Value::Null;
                                }
                            }
                        }
                        return Value::Array(Rc::new(out));
                    }
                    // multiple arrays: parallel iteration, int keys from 0
                    let len = arrays.iter().map(|a| a.len()).min().unwrap_or(0);
                    let mut out = PhpArray::new();
                    for i in 0..len {
                        let elems: Vec<Value> = arrays
                            .iter()
                            .map(|a| a.iter().nth(i).map(|(_, v)| v.clone()).unwrap_or(Value::Null))
                            .collect();
                        match self.call_callback(&cb, &elems) {
                            Ok(r) => out.push(r),
                            Err(e) => {
                                self.builtin_error = Some(e);
                                return Value::Null;
                            }
                        }
                    }
                    return Value::Array(Rc::new(out));
                }
                Value::Array(Rc::new(PhpArray::new()))
            }
            "array_filter" => {
                if let (Some(Value::Array(arr)), cb) = (argv.first(), argv.get(1)) {
                    let cb = cb.cloned();
                    let mut out = PhpArray::new();
                    for (k, v) in arr.iter() {
                        let keep = match &cb {
                            Some(f) => self
                                .call_callback(f, &[v.clone()])
                                .map(|r| !r.is_falsy())
                                .unwrap_or(true),
                            None => !v.is_falsy(),
                        };
                        if keep {
                            out.insert(k.clone(), v.clone());
                        }
                    }
                    return Value::Array(Rc::new(out));
                }
                Value::Array(Rc::new(PhpArray::new()))
            }
            "array_sum" => match argv.first() {
                Some(Value::Array(arr)) => {
                    let mut acc = Value::Int(0);
                    for (_, v) in arr.iter() {
                        acc = match (acc, v.clone()) {
                            (Value::Int(a), Value::Int(b)) => match a.checked_add(b) {
                                Some(s) => Value::Int(s),
                                None => Value::Float(a as f64 + b as f64),
                            },
                            (a, b) => Value::Float(to_num(&a).as_f64() + to_num(&b).as_f64()),
                        };
                    }
                    acc
                }
                _ => Value::Int(0),
            },
            "sprintf" => {
                if let Some(Value::Str(fmt)) = argv.first() {
                    let args: Vec<Value> = argv.iter().skip(1).cloned().collect();
                    let need = count_conversions(&fmt.bytes);
                    if need > args.len() {
                        let g = args.len();
                        let mut props = PhpArray::new();
                        props.insert(
                            php_vm::Key::Str(PhpStr::new(b"message".to_vec())),
                            Value::Str(PhpStr::new(
                                format!("{need} arguments are required, {g} given").into_bytes(),
                            )),
                        );
                        return Value::Object(Rc::new(ObjRef {
                            class: Rc::from("ArgumentCountError"),
                            handle: 0,
                            props: RefCell::new(props),
                        }));
                    }
                    return Value::Str(PhpStr::new(php_sprintf(&fmt.bytes, &args)));
                }
                Value::Str(PhpStr::new(Vec::new()))
            }
            "printf" => {
                if let Some(Value::Str(fmt)) = argv.first() {
                    let args: Vec<Value> = argv.iter().skip(1).cloned().collect();
                    let out = php_sprintf(&fmt.bytes, &args);
                    self.output.extend_from_slice(&out);
                    return Value::Int(out.len() as i64);
                }
                Value::Int(0)
            }
            "number_format" => {
                // number_format(num, decimals=0, dec_point='.', thousands_sep=',')
                let num = argv.first().map(|v| to_num(v).as_f64()).unwrap_or(0.0);
                let decimals = match argv.get(1) {
                    Some(Value::Int(d)) => *d,
                    _ => 0,
                };
                let dec_point = match argv.get(2) {
                    Some(Value::Str(s)) if !s.bytes.is_empty() => s.bytes[0],
                    _ => b'.',
                };
                let sep = match argv.get(3) {
                    Some(Value::Str(s)) if !s.bytes.is_empty() => s.bytes[0],
                    _ => b',',
                };
                let s = format!("{:.*}", decimals as usize, num.abs());
                let (int_part, frac) = match s.split_once('.') {
                    Some((i, f)) => (i.to_string(), f.to_string()),
                    None => (s, String::new()),
                };
                // group integer part in 3s
                let mut grouped = String::new();
                let bytes = int_part.as_bytes();
                let n = bytes.len();
                for (i, b) in bytes.iter().enumerate() {
                    if i > 0 && (n - i) % 3 == 0 {
                        grouped.push(sep as char);
                    }
                    grouped.push(*b as char);
                }
                let mut out = grouped.into_bytes();
                if decimals > 0 {
                    out.push(dec_point);
                    out.extend_from_slice(frac.as_bytes());
                }
                if num < 0.0 {
                    let mut neg = vec![b'-'];
                    neg.extend_from_slice(&out);
                    out = neg;
                }
                Value::Str(PhpStr::new(out))
            }
            "str_repeat" => match (argv.first(), argv.get(1)) {
                (Some(v), Some(count)) => {
                    let s = to_string(v);
                    let n = match count {
                        Value::Int(i) => *i,
                        Value::Float(f) => {
                            // implicit float→int with deprecation notice
                            if *f != f.trunc() {
                                self.raise_error(8192, &format!(
                                    "Implicit conversion from float {f} to int loses precision"
                                ));
                            }
                            *f as i64
                        }
                        _ => 0,
                    };
                    let mut out = Vec::with_capacity(s.len() * n.max(0) as usize);
                    for _ in 0..n {
                        out.extend_from_slice(&s);
                    }
                    Value::Str(PhpStr::new(out))
                }
                _ => Value::Str(PhpStr::new(Vec::new())),
            },
            "str_pad" => match (argv.first(), argv.get(1)) {
                (Some(Value::Str(s)), Some(Value::Int(len))) => {
                    let pad = match argv.get(2) {
                        Some(Value::Str(p)) if !p.bytes.is_empty() => p.bytes.clone(),
                        _ => b" ".to_vec(),
                    };
                    let typ = match argv.get(3) {
                        Some(Value::Int(t)) => *t,
                        _ => 0, // STR_PAD_RIGHT
                    };
                    let target = *len as usize;
                    let mut out = s.bytes.clone();
                    if out.len() < target {
                        let total = target - out.len();
                        let mut rep = |n: usize| -> Vec<u8> {
                            let mut v = Vec::with_capacity(n);
                            let mut i = 0;
                            while v.len() < n {
                                v.push(pad[i % pad.len()]);
                                i += 1;
                            }
                            v
                        };
                        match typ {
                            2 => {
                                // STR_PAD_LEFT
                                let mut left = rep(total);
                                left.extend_from_slice(&out);
                                out = left;
                            }
                            4 => {
                                // STR_PAD_BOTH
                                let half = total / 2;
                                let mut left = rep(half);
                                let right = rep(total - half);
                                left.extend_from_slice(&out);
                                left.extend_from_slice(&right);
                                out = left;
                            }
                            _ => {
                                // STR_PAD_RIGHT (default / 1)
                                out.extend(rep(total));
                            }
                        }
                    }
                    Value::Str(PhpStr::new(out))
                }
                _ => Value::Str(PhpStr::new(Vec::new())),
            },
            "ucfirst" => match argv.first() {
                Some(v) => {
                    let mut b = to_string(v);
                    if let Some(first) = b.first_mut() {
                        first.make_ascii_uppercase();
                    }
                    Value::Str(PhpStr::new(b))
                }
                None => Value::Str(PhpStr::new(Vec::new())),
            },
            "lcfirst" => match argv.first() {
                Some(v) => {
                    let mut b = to_string(v);
                    if let Some(first) = b.first_mut() {
                        first.make_ascii_lowercase();
                    }
                    Value::Str(PhpStr::new(b))
                }
                None => Value::Str(PhpStr::new(Vec::new())),
            },
            "strpos" => match (argv.first(), argv.get(1)) {
                (Some(Value::Str(h)), Some(Value::Str(n))) => {
                    let offset = match argv.get(2) {
                        Some(Value::Int(o)) => *o as usize,
                        _ => 0,
                    };
                    let hay = &h.bytes[offset.min(h.bytes.len())..];
                    match hay.windows(n.bytes.len().max(1)).position(|w| w == &n.bytes[..]) {
                        Some(p) => Value::Int(p as i64 + offset as i64),
                        None => Value::Bool(false),
                    }
                }
                _ => Value::Bool(false),
            },
            "str_contains" => match (argv.first(), argv.get(1)) {
                (Some(Value::Str(h)), Some(Value::Str(n))) => {
                    Value::Bool(h.bytes.windows(n.bytes.len().max(1)).any(|w| w == &n.bytes[..]))
                }
                _ => Value::Bool(false),
            },
            "str_starts_with" => match (argv.first(), argv.get(1)) {
                (Some(Value::Str(h)), Some(Value::Str(n))) => {
                    Value::Bool(h.bytes.starts_with(&n.bytes))
                }
                _ => Value::Bool(false),
            },
            "str_ends_with" => match (argv.first(), argv.get(1)) {
                (Some(Value::Str(h)), Some(Value::Str(n))) => {
                    Value::Bool(h.bytes.ends_with(&n.bytes))
                }
                _ => Value::Bool(false),
            },
            "str_replace" => match (argv.first(), argv.get(1), argv.get(2)) {
                (Some(Value::Str(from)), Some(Value::Str(to)), Some(Value::Str(s))) => {
                    Value::Str(PhpStr::new(str_replace_bytes(&from.bytes, &to.bytes, &s.bytes, 1)))
                }
                (Some(Value::Array(froms)), Some(Value::Str(to)), Some(Value::Str(s))) => {
                    let mut out = s.bytes.clone();
                    for (_, f) in froms.iter() {
                        if let Value::Str(f) = f {
                            out = str_replace_bytes(&f.bytes, &to.bytes, &out, -1);
                        }
                    }
                    Value::Str(PhpStr::new(out))
                }
                _ => Value::Str(PhpStr::new(Vec::new())),
            },
            "substr_count" => match (argv.first(), argv.get(1)) {
                (Some(Value::Str(h)), Some(Value::Str(n))) => {
                    if n.bytes.is_empty() {
                        return Value::Bool(false);
                    }
                    let mut count = 0i64;
                    let mut i = 0;
                    while i + n.bytes.len() <= h.bytes.len() {
                        if &h.bytes[i..i + n.bytes.len()] == &n.bytes[..] {
                            count += 1;
                            i += n.bytes.len();
                        } else {
                            i += 1;
                        }
                    }
                    Value::Int(count)
                }
                _ => Value::Int(0),
            },
            "array_push" => {
                // handled in DoFcalls for in-place semantics; here only count
                Value::Int(0)
            }
            "array_merge" => {
                let mut out = PhpArray::new();
                for a in argv {
                    if let Value::Array(arr) = a {
                        for (k, v) in arr.iter() {
                            match k {
                                // renumber integer keys sequentially
                                php_vm::Key::Int(_) => out.push(v.clone()),
                                php_vm::Key::Str(s) => {
                                    out.insert(php_vm::Key::Str(s.clone()), v.clone())
                                }
                            }
                        }
                    }
                }
                Value::Array(Rc::new(out))
            }
            "array_reverse" => match argv.first() {
                Some(Value::Array(arr)) => {
                    let mut items: Vec<Value> = arr.iter().map(|(_, v)| v.clone()).collect();
                    items.reverse();
                    Value::Array(PhpArray::packed(items))
                }
                _ => Value::Bool(false),
            },
            "array_slice" => match (argv.first(), argv.get(1)) {
                (Some(Value::Array(arr)), Some(Value::Int(off))) => {
                    let items: Vec<Value> = arr.iter().map(|(_, v)| v.clone()).collect();
                    let len = items.len() as i64;
                    let start = if *off < 0 { (*off + len).max(0) } else { *off.min(&len) };
                    let end = match argv.get(2) {
                        Some(Value::Int(l)) if *l < 0 => (len + *l).max(start),
                        Some(Value::Int(l)) => (start + *l).min(len),
                        _ => len,
                    };
                    Value::Array(PhpArray::packed(items[start as usize..end as usize].to_vec()))
                }
                _ => Value::Bool(false),
            },
            "json_encode" => match argv.first() {
                Some(v) => Value::Str(PhpStr::new(json_encode(v))),
                None => Value::Bool(false),
            },
            "json_decode" => {
                // json_decode(json, associative=false, depth=512, flags=0)
                if let Some(Value::Str(s)) = argv.first() {
                    let assoc = argv.get(1).map(|v| !v.is_falsy()).unwrap_or(false);
                    let mut p = JsonParser { b: &s.bytes, i: 0 };
                    p.ws();
                    if p.i >= p.b.len() {
                        return Value::Null;
                    }
                    let v = p.value(assoc);
                    p.ws();
                    if p.i != p.b.len() {
                        // trailing garbage: PHP returns null
                        return Value::Null;
                    }
                    return v.unwrap_or(Value::Null);
                }
                Value::Null
            }
            "range" => match (argv.first(), argv.get(1)) {
                (Some(Value::Int(a)), Some(Value::Int(b))) => {
                    let mut out = PhpArray::new();
                    if a <= b {
                        for i in *a..=*b {
                            out.push(Value::Int(i));
                        }
                    } else {
                        let mut i = *a;
                        while i >= *b {
                            out.push(Value::Int(i));
                            i -= 1;
                        }
                    }
                    Value::Array(Rc::new(out))
                }
                (Some(Value::Str(a)), Some(Value::Str(b))) if a.bytes.len() == 1 && b.bytes.len() == 1 => {
                    let mut out = PhpArray::new();
                    let (x, y) = (a.bytes[0], b.bytes[0]);
                    if x <= y {
                        for c in x..=y {
                            out.push(Value::Str(PhpStr::new(vec![c])));
                        }
                    } else {
                        let mut c = x;
                        while c >= y {
                            out.push(Value::Str(PhpStr::new(vec![c])));
                            c -= 1;
                        }
                    }
                    Value::Array(Rc::new(out))
                }
                _ => Value::Bool(false),
            },
            "gettype" => match argv.first() {
                Some(v) => Value::Str(PhpStr::new(
                    match v.deref_clone() {
                        Value::Null => b"NULL".to_vec(),
                        Value::Bool(_) => b"boolean".to_vec(),
                        Value::Int(_) => b"integer".to_vec(),
                        Value::Float(_) => b"double".to_vec(),
                        Value::Str(_) => b"string".to_vec(),
                        Value::Array(_) => b"array".to_vec(),
                        Value::Object(_) => b"object".to_vec(),
                        Value::Closure(_) | Value::Generator(_) => b"object".to_vec(),
                        Value::EnumCase(_) => b"enum".to_vec(),
                        Value::Ref(_) => b"NULL".to_vec(),
                    },
                )),
                None => Value::Str(PhpStr::new(b"NULL".to_vec())),
            },
            "is_null" => Value::Bool(matches!(argv.first().map(|v| v.deref_clone()), Some(Value::Null))),
            "is_bool" => Value::Bool(matches!(argv.first().map(|v| v.deref_clone()), Some(Value::Bool(_)))),
            "is_int" => Value::Bool(matches!(argv.first().map(|v| v.deref_clone()), Some(Value::Int(_)))),
            "is_float" => Value::Bool(matches!(argv.first().map(|v| v.deref_clone()), Some(Value::Float(_)))),
            "is_string" => Value::Bool(matches!(argv.first().map(|v| v.deref_clone()), Some(Value::Str(_)))),
            "is_array" => Value::Bool(matches!(argv.first().map(|v| v.deref_clone()), Some(Value::Array(_)))),
            "is_object" => Value::Bool(matches!(argv.first().map(|v| v.deref_clone()), Some(Value::Object(_) | Value::Closure(_) | Value::Generator(_)))),
            "is_numeric" => Value::Bool(match argv.first() {
                Some(Value::Int(_)) | Some(Value::Float(_)) => true,
                Some(Value::Str(s)) => php_vm::num_str(&s.bytes).is_some(),
                _ => false,
            }),
            "call_user_func" => {
                // callable forms: "fn", Closure, [obj|class, method], "Cls::m"
                match self.resolve_callable(argv.first()) {
                    Some(cb) => {
                        let rest: Vec<Value> = argv.iter().skip(1).cloned().collect();
                        match self.invoke_callback(&cb, &rest) {
                            Ok(v) => v,
                            Err(e) => {
                                self.builtin_error = Some(e);
                                Value::Null
                            }
                        }
                    }
                    None => Value::Null,
                }
            }
            "call_user_func_array" => {
                let args = match argv.get(1) {
                    Some(Value::Array(a)) => a.iter().map(|(_, v)| v.clone()).collect(),
                    _ => Vec::new(),
                };
                match self.resolve_callable(argv.first()) {
                    Some(cb) => match self.invoke_callback(&cb, &args) {
                        Ok(v) => v,
                        Err(e) => {
                            self.builtin_error = Some(e);
                            Value::Null
                        }
                    },
                    None => Value::Null,
                }
            }
            "func_num_args" => match self.frame_argvs.last() {
                Some(a) => Value::Int(a.len() as i64),
                None => self.value_error("func_num_args() must be called from a function context"),
            },
            "func_get_args" => match self.frame_argvs.last() {
                Some(a) => {
                    // PHP 8: current parameter values (mutations visible)
                    let func = self.caller_fn_name.clone();
                    let vals: Vec<Value> = (|| {
                        let f = self.functions.get(&func)?;
                        let mut out = Vec::with_capacity(a.len());
                        for (i, _) in a.iter().enumerate() {
                            let p = f.params.get(i)?;
                            let idx = f.ops.cv_names.iter().position(|n| n == p)?;
                            out.push(self.cvs.get(idx).cloned().unwrap_or(Value::Null).deref_clone());
                        }
                        Some(out)
                    })()
                    .unwrap_or_else(|| a.clone());
                    Value::Array(PhpArray::packed(vals))
                }
                None => self.value_error("func_get_args() cannot be called from the global scope"),
            },
            "func_get_arg" => {
                let pos = match argv.first().map(|v| v.deref_clone()) {
                    Some(Value::Int(i)) => i,
                    Some(Value::Str(s)) => String::from_utf8_lossy(&s.bytes)
                        .trim()
                        .parse::<i64>()
                        .unwrap_or(0),
                    Some(Value::Float(f)) => f as i64,
                    Some(Value::Bool(b)) => b as i64,
                    _ => 0,
                };
                if pos < 0 {
                    self.value_error(
                        "func_get_arg(): Argument #1 ($position) must be greater than or equal to 0",
                    )
                } else {
                    match self.frame_argvs.last() {
                        Some(a) if (pos as usize) < a.len() => {
                            // PHP 8: returns the CURRENT value of the
                            // parameter (mutations are visible). The running
                            // function's name sits in caller_fn_name.
                            let func = self.caller_fn_name.clone();
                            match (|| {
                                let f = self.functions.get(&func)?;
                                let p = f.params.get(pos as usize)?;
                                let idx = f.ops.cv_names.iter().position(|n| n == p)?;
                                self.cvs.get(idx).cloned().map(|v| v.deref_clone())
                            })() {
                                Some(v) => v,
                                None => a[pos as usize].clone(),
                            }
                        }
                        Some(_) => self.value_error(
                            "func_get_arg(): Argument #1 ($position) must be less than the number of the arguments passed to the currently executed function",
                        ),
                        None => self.value_error("func_get_arg() cannot be called from the global scope"),
                    }
                }
            }
            "assert" => match argv.first() {
                // zend.assertions default: evaluate, throw on falsy
                Some(v) if v.is_falsy() => {
                    let mut props = PhpArray::new();
                    props.insert(
                        php_vm::Key::Str(PhpStr::new(b"message".to_vec())),
                        Value::Str(PhpStr::new(b"assert(): assert(false) failed".to_vec())),
                    );
                    Value::Object(Rc::new(ObjRef {
                        class: Rc::from("AssertionError"),
                        handle: 0,
                        props: RefCell::new(props),
                    }))
                }
                _ => Value::Bool(true),
            },
            "is_callable" => Value::Bool(match argv.first() {
                Some(Value::Closure(_)) => true,
                Some(Value::Str(s)) => self
                    .functions
                    .contains_key(&String::from_utf8_lossy(&s.bytes).into_owned()),
                Some(Value::Object(_)) => true,
                _ => false,
            }),
            "isset" => {
                // isset() as a builtin is never called — the parser turns it
                // into Isset; kept for completeness
                Value::Bool(true)
            }
            "array_key_exists" => match (argv.first(), argv.get(1)) {
                (Some(k), Some(Value::Array(arr))) => {
                    Value::Bool(arr.get(&crate::value_key(k)).is_some())
                }
                _ => Value::Bool(false),
            },
            "current" => match argv.first() {
                Some(Value::Array(a)) => {
                    let pos = self.array_cursors.get(&(Rc::as_ptr(a) as usize)).copied().unwrap_or(0);
                    let items: Vec<Value> = a.iter().map(|(_, v)| v.clone()).collect();
                    items.get(pos).cloned().unwrap_or(Value::Bool(false))
                }
                _ => Value::Bool(false),
            },
            "key" => match argv.first() {
                Some(Value::Array(a)) => {
                    let pos = self.array_cursors.get(&(Rc::as_ptr(a) as usize)).copied().unwrap_or(0);
                    let items: Vec<php_vm::Key> = a.iter().map(|(k, _)| k).collect();
                    match items.get(pos) {
                        Some(php_vm::Key::Int(i)) => Value::Int(*i),
                        Some(php_vm::Key::Str(s)) => Value::Str(s.clone()),
                        None => Value::Null,
                    }
                }
                _ => Value::Null,
            },
            "next" | "prev" | "reset" | "end" => match argv.first() {
                Some(Value::Array(a)) => {
                    let key = Rc::as_ptr(a) as usize;
                    let len = a.len();
                    let pos = match name {
                        "next" => self.array_cursors.get(&key).copied().unwrap_or(0) + 1,
                        "prev" => self.array_cursors.get(&key).copied().unwrap_or(0).saturating_sub(1),
                        "reset" => 0,
                        _ => len.saturating_sub(1),
                    };
                    self.array_cursors.insert(key, pos);
                    let items: Vec<Value> = a.iter().map(|(_, v)| v.clone()).collect();
                    items.get(pos).cloned().unwrap_or(Value::Bool(false))
                }
                _ => Value::Bool(false),
            },
            "array_search" => match (argv.first(), argv.get(1)) {
                (Some(needle), Some(Value::Array(arr))) => {
                    for (k, v) in arr.iter() {
                        if needle.loose_eq(v) {
                            return match k {
                                php_vm::Key::Int(i) => Value::Int(i),
                                php_vm::Key::Str(s) => Value::Str(s),
                            };
                        }
                    }
                    Value::Bool(false)
                }
                _ => Value::Bool(false),
            },
            "array_keys_exists" => Value::Bool(false),
            "compact" => {
                let mut out = PhpArray::new();
                for name in argv {
                    if let Value::Str(n) = name {
                        let name = String::from_utf8_lossy(&n.bytes).into_owned();
                        match self.current_cv_names.iter().position(|c| *c == name) {
                            Some(slot) => {
                                let v = self.cvs.get(slot).cloned().unwrap_or(Value::Null);
                                out.insert(
                                    php_vm::Key::Str(PhpStr::new(n.bytes.clone())),
                                    v.deref_clone(),
                                );
                            }
                            None => {
                                self.warn(&format!("compact(): Undefined variable ${name}"));
                            }
                        }
                    }
                }
                Value::Array(Rc::new(out))
            }
            "get_declared_classes" => {
                let mut names: Vec<String> = self.classes.keys().cloned().collect();
                names.sort();
                Value::Array(PhpArray::packed(
                    names.into_iter().map(|n| Value::Str(PhpStr::new(n.into_bytes()))).collect(),
                ))
            }
            "zend_version" => Value::Str(PhpStr::new(b"8.5.13-dev".to_vec())),
            "set_time_limit" => Value::Bool(true),
            "fopen" => {
                // minimal fopen: 'r' modes on readable files work; anything
                // else fails with php's warning (drives error handlers)
                let path = argv
                    .first()
                    .map(|v| String::from_utf8_lossy(&to_string(v)).into_owned())
                    .unwrap_or_default();
                let mode = argv
                    .get(1)
                    .map(|v| String::from_utf8_lossy(&to_string(v)).into_owned())
                    .unwrap_or_else(|| "r".into());
                let readable = std::fs::File::open(&path).is_ok();
                if readable && (mode.starts_with('r') || mode.starts_with('w') || mode.starts_with('a')) {
                    Value::Str(PhpStr::new(format!("Resource id #{n}", n = self.next_obj_handle + 1).into_bytes()))
                } else {
                    self.raise_error_from(
                        "fopen",
                        2,
                        &format!("fopen({path}): Failed to open stream: No such file or directory"),
                    );
                    Value::Bool(false)
                }
            }
            "fclose" => Value::Bool(true),
            "ob_flush" => match self.ob_stack.last_mut() {
                Some((buf, _)) => {
                    let data = std::mem::take(buf);
                    let data = self.filter_ob_data(data, None);
                    self.write_ob_output(&data);
                    Value::Bool(true)
                }
                None => Value::Bool(false),
            },
            "date_default_timezone_set" => Value::Bool(true),
            "date_default_timezone_get" => Value::Str(PhpStr::new(b"UTC".to_vec())),
            "ob_implicit_flush" => Value::Bool(true),
            "set_exception_handler" => {
                if let Some(h) = argv.first() {
                    self.exception_handlers.push(h.clone());
                    Value::Null
                } else {
                    Value::Null
                }
            }
            "restore_exception_handler" => {
                self.exception_handlers.pop();
                Value::Null
            }
            "define" => {
                // define(name, value) — top-level constants table
                if let (Some(Value::Str(n)), Some(v)) = (argv.first(), argv.get(1)) {
                    self.constants
                        .insert(n.bytes.clone(), v.clone());
                    return Value::Bool(true);
                }
                Value::Bool(false)
            }
            "constant" => match argv.first() {
                Some(Value::Str(n)) => self
                    .constants
                    .get(&n.bytes)
                    .cloned()
                    .unwrap_or(Value::Null),
                _ => Value::Null,
            },
            "defined" => match argv.first() {
                Some(Value::Str(n)) => Value::Bool(self.constants.contains_key(&n.bytes)),
                _ => Value::Bool(false),
            },
            "time" => Value::Int(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)),
            "microtime" => {
                let as_float = argv.first().map(|v| !v.is_falsy()).unwrap_or(false);
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default();
                if as_float {
                    Value::Float(now.as_secs_f64())
                } else {
                    // "usec sec"
                    Value::Str(PhpStr::new(
                        format!("{} {}", now.subsec_micros(), now.as_secs()).into_bytes(),
                    ))
                }
            }
            "floor" => Value::Float(argv.first().map(|v| to_num(v).as_f64().floor()).unwrap_or(0.0)),
            "ceil" => Value::Float(argv.first().map(|v| to_num(v).as_f64().ceil()).unwrap_or(0.0)),
            "round" => {
                let v = argv.first().map(|v| to_num(v).as_f64()).unwrap_or(0.0);
                let prec = match argv.get(1) {
                    Some(Value::Int(p)) => *p,
                    _ => 0,
                } as i32;
                let m = 10f64.powi(prec);
                Value::Float((v * m).round() / m)
            }
            "intdiv" => match (argv.first(), argv.get(1)) {
                (Some(a), Some(b)) => {
                    let (x, y) = (to_num(a).as_i64(), to_num(b).as_i64());
                    if y == 0 {
                        let mut props = PhpArray::new();
                        props.insert(
                            php_vm::Key::Str(PhpStr::new(b"message".to_vec())),
                            Value::Str(PhpStr::new(b"Division by zero".to_vec())),
                        );
                        Value::Object(Rc::new(ObjRef {
                            class: Rc::from("DivisionByZeroError"),
                            handle: 0,
                            props: RefCell::new(props),
                        }))
                    } else {
                        Value::Int(x / y)
                    }
                }
                _ => Value::Int(0),
            },
            "sqrt" => Value::Float(argv.first().map(|v| to_num(v).as_f64().sqrt()).unwrap_or(0.0)),
            "pow" => match (argv.first(), argv.get(1)) {
                (Some(a), Some(b)) => {
                    arith(crate::OpKind::Pow, a, b)
                }
                _ => Value::Int(1),
            },
            "fmod" => match (argv.first(), argv.get(1)) {
                (Some(a), Some(b)) => {
                    let (x, y) = (to_num(a).as_f64(), to_num(b).as_f64());
                    Value::Float(x % y)
                }
                _ => Value::Float(0.0),
            },
            "date" => {
                if let Some(Value::Str(fmt)) = argv.first() {
                    let ts = match argv.get(1) {
                        Some(v) => to_num(v).as_i64(),
                        None => std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs() as i64)
                            .unwrap_or(0),
                    };
                    return Value::Str(PhpStr::new(php_date(&fmt.bytes, ts, false)));
                }
                Value::Str(PhpStr::new(Vec::new()))
            }
            "gmdate" => {
                if let Some(Value::Str(fmt)) = argv.first() {
                    let ts = match argv.get(1) {
                        Some(v) => to_num(v).as_i64(),
                        None => std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs() as i64)
                            .unwrap_or(0),
                    };
                    return Value::Str(PhpStr::new(php_date(&fmt.bytes, ts, true)));
                }
                Value::Str(PhpStr::new(Vec::new()))
            }
            "strtotime" => match argv.first() {
                // subset: "now", "@ts", "Y-m-d H:i:s" (server TZ = UTC here)
                Some(Value::Str(s)) => {
                    let t = String::from_utf8_lossy(&s.bytes).into_owned();
                    if t == "now" {
                        Value::Int(std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs() as i64)
                            .unwrap_or(0))
                    } else if let Some(rest) = t.strip_prefix('@') {
                        Value::Int(rest.parse::<i64>().unwrap_or(0))
                    } else {
                        match parse_datetime(&t) {
                            Some(ts) => Value::Int(ts),
                            None => Value::Bool(false),
                        }
                    }
                }
                _ => Value::Bool(false),
            },
            "mktime" => {
                // mktime(h, m, s, month, day, year) — all optional; "now" defaults
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                let (mut sec, mut min, mut hr, mut mon, mut day, mut yr) = php_localtime(now);
                if let Some(Value::Int(v)) = argv.first() { hr = *v; }
                if let Some(Value::Int(v)) = argv.get(1) { min = *v; }
                if let Some(Value::Int(v)) = argv.get(2) { sec = *v; }
                if let Some(Value::Int(v)) = argv.get(3) { mon = *v; }
                if let Some(Value::Int(v)) = argv.get(4) { day = *v; }
                if let Some(Value::Int(v)) = argv.get(5) { yr = *v; }
                Value::Int(php_mktime(hr, min, sec, mon, day, yr))
            }
            "time" => Value::Int(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)),
            "is_finite" => match argv.first() {
                Some(v) => Value::Bool(to_num(v).as_f64().is_finite()),
                None => Value::Bool(false),
            },
            "is_infinite" => match argv.first() {
                Some(v) => Value::Bool(to_num(v).as_f64().is_infinite()),
                None => Value::Bool(false),
            },
            "is_nan" => match argv.first() {
                Some(v) => Value::Bool(to_num(v).as_f64().is_nan()),
                None => Value::Bool(false),
            },
            "ctype_digit" | "ctype_alpha" | "ctype_alnum" | "ctype_upper" | "ctype_lower"
            | "ctype_punct" | "ctype_space" | "ctype_print" | "ctype_graph" | "ctype_xdigit"
            | "ctype_cntrl" => {
                // shortcut: ASCII-only ctype semantics, as in the C locale
                match argv.first() {
                    Some(v) => {
                        // ints -128..255 are treated as their codepoint; other
                        // ints raise a deprecation and use their decimal digits
                        let s: Vec<u8> = match v {
                            Value::Int(i) if (-128..=255).contains(i) => {
                                self.raise_error(
                                    8192,
                                    &format!(
                                        "ctype_{}(): Argument of type int will be interpreted as string in the future",
                                        &name[6..]
                                    ),
                                );
                                vec![*i as u8]
                            }
                            Value::Int(i) => i.to_string().into_bytes(),
                            _ => to_string(v),
                        };
                        let ok = !s.is_empty()
                            && s.iter().all(|&c| match name {
                                "ctype_digit" => c.is_ascii_digit(),
                                "ctype_alpha" => c.is_ascii_alphabetic(),
                                "ctype_alnum" => c.is_ascii_alphanumeric(),
                                "ctype_upper" => c.is_ascii_uppercase(),
                                "ctype_lower" => c.is_ascii_lowercase(),
                                "ctype_punct" => c.is_ascii_punctuation(),
                                "ctype_space" => {
                                    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C)
                                }
                                "ctype_print" => (0x20..0x7F).contains(&c),
                                "ctype_graph" => (0x21..0x7F).contains(&c),
                                "ctype_xdigit" => c.is_ascii_hexdigit(),
                                _ => c < 0x20 || c == 0x7F, // cntrl
                            });
                        Value::Bool(ok)
                    }
                    None => Value::Bool(false),
                }
            }
            "setlocale" => {
                let cat = match argv.first() {
                    Some(v) => to_num(v).as_i64(),
                    None => {
                        return runtime_error(
                            "ArgumentCountError",
                            "setlocale() expects at least 2 arguments, 1 given",
                        )
                    }
                };
                // query form: setlocale(cat, 0)
                let query = matches!(argv.get(1), Some(Value::Int(0)));
                // valid categories: LC_ALL(0), LC_COLLATE(1)..LC_MESSAGES(6)
                let mask_ok = (0..=6).contains(&cat);
                if query {
                    if !mask_ok {
                        return Value::Bool(false);
                    }
                    if cat == 0 {
                        // libc returns the single name when all categories match
                        if self.locales.iter().all(|l| l == &self.locales[0]) {
                            return Value::Str(PhpStr::new(self.locales[0].clone().into_bytes()));
                        }
                        let joined = self.locales.join("/");
                        return Value::Str(PhpStr::new(joined.into_bytes()));
                    }
                    return Value::Str(PhpStr::new(
                        self.locales[(cat - 1) as usize].clone().into_bytes(),
                    ));
                }
                // candidate list: string or array of strings
                let mut candidates: Vec<String> = Vec::new();
                match argv.get(1) {
                    Some(Value::Str(s)) => {
                        candidates.push(String::from_utf8_lossy(&s.bytes).into_owned())
                    }
                    Some(Value::Array(arr)) => {
                        for (_, v) in arr.iter() {
                            candidates.push(String::from_utf8_lossy(&to_string(v)).into_owned());
                        }
                    }
                    _ => {
                        return runtime_error(
                            "TypeError",
                            "setlocale(): Argument #2 ($locale) must be of type array|string|null",
                        )
                    }
                }
                if !mask_ok {
                    return Value::Bool(false);
                }
                // shortcut: no libc locale data; accept C/POSIX and
                // lang_REGION[.codeset] shapes by name only (case-sensitive)
                let known = |s: &str| {
                    s == "C" || s == "POSIX" || s.starts_with("C.")
                        || (s.len() >= 5
                            && s.as_bytes()[0].is_ascii_lowercase()
                            && s.as_bytes()[1].is_ascii_lowercase()
                            && s.as_bytes()[2] == b'_'
                            && s.as_bytes()[3].is_ascii_uppercase()
                            && s.as_bytes()[4].is_ascii_uppercase()
                            && s[5..]
                                .chars()
                                .all(|c| c.is_ascii_alphanumeric() || ".@-_".contains(c)))
                };
                let Some(name) = candidates.into_iter().find(|c| c.is_empty() || known(c)) else {
                    return Value::Bool(false);
                };
                // "" asks libc to derive the locale from the environment
                let name = if name.is_empty() {
                    match std::env::var("LC_ALL")
                        .or_else(|_| std::env::var("LC_CTYPE"))
                        .or_else(|_| std::env::var("LANG"))
                    {
                        Ok(v) if known(&v) => v,
                        _ => return Value::Bool(false),
                    }
                } else {
                    name
                };
                if cat == 0 {
                    for l in self.locales.iter_mut() {
                        *l = name.clone();
                    }
                } else {
                    self.locales[(cat - 1) as usize] = name.clone();
                }
                Value::Str(PhpStr::new(name.into_bytes()))
            }
            "error_reporting" => {
                let old = self.error_reporting_level;
                if let Some(v) = argv.first() {
                    self.error_reporting_level = to_num(v).as_i64();
                }
                Value::Int(old)
            }
            "set_error_handler" => {
                let old = self.error_handlers.last().cloned().unwrap_or(Value::Null);
                if let Some(cb) = argv.first() {
                    self.error_handlers.push(cb.clone());
                }
                old
            }
            "restore_error_handler" => {
                self.error_handlers.pop();
                Value::Bool(true)
            }
            "trigger_error" | "user_error" => {
                let msg = argv.first().map(|v| to_string(v)).unwrap_or_default();
                let level = argv.get(1).map(|v| to_num(v).as_i64()).unwrap_or(1024); // E_USER_NOTICE
                // honor the reporting level
                if self.error_reporting_level & level != 0 {
                    self.raise_error(level, &String::from_utf8_lossy(&msg));
                }
                Value::Bool(true)
            }
            "preg_match" => {
                if let (Some(Value::Str(pat)), Some(Value::Str(subj))) = (argv.first(), argv.get(1)) {
                    let re = pcre_to_regex(&pat.bytes);
                    if let Ok(re) = re {
                        if let Some(caps) = re.captures(&String::from_utf8_lossy(&subj.bytes)) {
                            // fill $matches (arg 2) via the pending-matches channel
                            let m = captures_to_array(&caps);
                            self.pending_matches = Some(m);
                            return Value::Int(1);
                        }
                        self.pending_matches = Some((*PhpArray::packed(Vec::new())).clone());
                        return Value::Int(0);
                    }
                    return Value::Bool(false);
                }
                Value::Bool(false)
            }
            "preg_match_all" => {
                if let (Some(Value::Str(pat)), Some(Value::Str(subj))) = (argv.first(), argv.get(1)) {
                    let re = pcre_to_regex(&pat.bytes);
                    if let Ok(re) = re {
                        let subj_s = String::from_utf8_lossy(&subj.bytes).into_owned();
                        let cap_count = re.captures_len();
                        let mut groups: Vec<Vec<Value>> = vec![Vec::new(); cap_count];
                        for caps in re.captures_iter(&subj_s) {
                            for gi in 0..cap_count {
                                groups[gi].push(match caps.get(gi) {
                                    Some(m) => Value::Str(PhpStr::new(m.as_str().as_bytes().to_vec())),
                                    None => Value::Str(PhpStr::new(Vec::new())),
                                });
                            }
                        }
                        let mut out = PhpArray::new();
                        let total = groups.first().map(|g| g.len()).unwrap_or(0);
                        if total > 0 {
                            for g in groups {
                                out.push(Value::Array(PhpArray::packed(g)));
                            }
                        }
                        self.pending_matches = Some(out);
                        return Value::Int(total as i64);
                    }
                    return Value::Bool(false);
                }
                Value::Bool(false)
            }
            "preg_replace_callback" => {
                if let (Some(Value::Str(pat)), Some(cb), Some(Value::Str(subj))) =
                    (argv.first(), argv.get(1), argv.get(2))
                {
                    let re = pcre_to_regex(&pat.bytes);
                    if let Ok(re) = re {
                        let cb = cb.clone();
                        let subj_s = String::from_utf8_lossy(&subj.bytes).into_owned();
                        let mut out = String::new();
                        let mut last = 0;
                        for caps in re.captures_iter(&subj_s) {
                            let m = caps.get(0).unwrap();
                            out.push_str(&subj_s[last..m.start()]);
                            last = m.end();
                            let marr = captures_to_array(&caps);
                            match self.call_callback(&cb, &[Value::Array(Rc::new(marr))]) {
                                Ok(r) => {
                                    out.push_str(&String::from_utf8_lossy(&to_string(&r)));
                                }
                                Err(e) => {
                                    // callback exception propagates
                                    self.builtin_error = Some(e);
                                    return Value::Null;
                                }
                            }
                        }
                        out.push_str(&subj_s[last..]);
                        return Value::Str(PhpStr::new(out.into_bytes()));
                    }
                    return Value::Null;
                }
                Value::Null
            }
            "preg_replace" => {
                // preg_replace(pat, rep, subj, limit = -1, &$count = null)
                let limit = argv.get(3).map(|v| to_num(v).as_i64()).unwrap_or(-1);
                let mut total: i64 = 0;
                // replace at most `limit` matches (limit < 0 = all)
                let replace_limited = |re: &regex::Regex, s: &str, rep: &str, limit: i64| -> (String, i64) {
                    if limit < 0 {
                        let n = re.find_iter(s).count() as i64;
                        (re.replace_all(s, rep).into_owned(), n)
                    } else {
                        let mut n = 0i64;
                        let mut out = String::new();
                        let mut last = 0;
                        for m in re.find_iter(s) {
                            if n >= limit {
                                break;
                            }
                            out.push_str(&s[last..m.start()]);
                            out.push_str(rep);
                            last = m.end();
                            n += 1;
                        }
                        out.push_str(&s[last..]);
                        (out, n)
                    }
                };
                let result = match (argv.first(), argv.get(1), argv.get(2)) {
                    // array subject: map over elements
                    (pat, rep, Some(Value::Array(subjects))) => {
                        let pats: Vec<Vec<u8>> = match pat {
                            Some(Value::Array(ps)) => ps
                                .iter()
                                .map(|(_, v)| to_string(v))
                                .collect(),
                            Some(p) => vec![to_string(p)],
                            None => vec![Vec::new()],
                        };
                        // scalar replacement applies to every pattern; array
                        // replacement is positional (missing entry = "")
                        let rep_scalar = match rep {
                            Some(v) if !matches!(v, Value::Array(_)) => {
                                Some(String::from_utf8_lossy(&to_string(v)).into_owned())
                            }
                            _ => None,
                        };
                        let reps: Vec<Vec<u8>> = match rep {
                            Some(Value::Array(rs)) => rs
                                .iter()
                                .map(|(_, v)| to_string(v))
                                .collect(),
                            _ => Vec::new(),
                        };
                        let mut out = PhpArray::new();
                        for (_, subj) in subjects.iter() {
                            if matches!(subj, Value::Array(_)) {
                                self.warn("Array to string conversion");
                            }
                            let mut result = String::from_utf8_lossy(&to_string(subj)).into_owned();
                            for (pi, pb) in pats.iter().enumerate() {
                                let rep_s = rep_scalar
                                    .clone()
                                    .unwrap_or_else(|| {
                                        reps.get(pi)
                                            .map(|r| String::from_utf8_lossy(r).into_owned())
                                            .unwrap_or_default()
                                    });
                                if let Ok(re) = pcre_to_regex(pb) {
                                    let (r2, n) = replace_limited(&re, &result, &rep_s, limit);
                                    result = r2;
                                    total += n;
                                }
                            }
                            out.push(Value::Str(PhpStr::new(result.into_bytes())));
                        }
                        Value::Array(Rc::new(out))
                    }
                    // string subject, possibly array of patterns
                    (Some(Value::Array(ps)), rep, Some(subj)) => {
                        let mut result = String::from_utf8_lossy(&to_string(subj)).into_owned();
                        // scalar replacement applies to every pattern; array
                        // replacement is positional (missing entry = "")
                        let rep_scalar = match rep {
                            Some(v) if !matches!(v, Value::Array(_)) => {
                                Some(String::from_utf8_lossy(&to_string(v)).into_owned())
                            }
                            _ => None,
                        };
                        let reps: Vec<Vec<u8>> = match rep {
                            Some(Value::Array(rs)) => rs
                                .iter()
                                .map(|(_, v)| to_string(v))
                                .collect(),
                            _ => Vec::new(),
                        };
                        for (pi, (_, pv)) in ps.iter().enumerate() {
                            let rep_s = rep_scalar
                                .clone()
                                .unwrap_or_else(|| {
                                    reps.get(pi)
                                        .map(|r| String::from_utf8_lossy(r).into_owned())
                                        .unwrap_or_default()
                                });
                            if let Ok(re) = pcre_to_regex(&to_string(pv)) {
                                let (r2, n) = replace_limited(&re, &result, &rep_s, limit);
                                result = r2;
                                total += n;
                            }
                        }
                        Value::Str(PhpStr::new(result.into_bytes()))
                    }
                    (Some(Value::Str(pat)), Some(rep), Some(Value::Str(subj))) => {
                        let re = pcre_to_regex(&pat.bytes);
                        if let Ok(re) = re {
                            let rep = String::from_utf8_lossy(&to_string(rep)).into_owned();
                            let s = String::from_utf8_lossy(&subj.bytes).into_owned();
                            let (out, n) = replace_limited(&re, &s, &rep, limit);
                            total += n;
                            Value::Str(PhpStr::new(out.into_bytes()))
                        } else {
                            Value::Null
                        }
                    }
                    _ => Value::Null,
                };
                if argv.len() >= 5 {
                    self.pending_count = Some(total);
                }
                result
            }
            "preg_split" => {
                if let (Some(Value::Str(pat)), Some(Value::Str(subj))) = (argv.first(), argv.get(1)) {
                    let re = pcre_to_regex(&pat.bytes);
                    if let Ok(re) = re {
                        let parts: Vec<Value> = re
                            .split(&String::from_utf8_lossy(&subj.bytes))
                            .map(|p| Value::Str(PhpStr::new(p.as_bytes().to_vec())))
                            .collect();
                        return Value::Array(PhpArray::packed(parts));
                    }
                    return Value::Bool(false);
                }
                Value::Bool(false)
            }
            "serialize" => match argv.first() {
                Some(v) => Value::Str(PhpStr::new(php_serialize(v))),
                None => Value::Bool(false),
            },
            "unserialize" => match argv.first() {
                Some(Value::Str(s)) => {
                    let mut p = SerParser { b: &s.bytes, i: 0 };
                    let v = p.value();
                    v.unwrap_or(Value::Bool(false))
                }
                _ => Value::Bool(false),
            },
            "mb_strlen" => match argv.first() {
                Some(Value::Str(s)) => Value::Int(
                    std::str::from_utf8(&s.bytes).map(|t| t.chars().count() as i64).unwrap_or(s.bytes.len() as i64),
                ),
                _ => Value::Int(0),
            },
            "mb_strtoupper" => match argv.first() {
                Some(Value::Str(s)) => Value::Str(PhpStr::new(
                    std::str::from_utf8(&s.bytes)
                        .map(|t| t.to_uppercase().into_bytes())
                        .unwrap_or_else(|_| s.bytes.clone()),
                )),
                _ => Value::Str(PhpStr::new(Vec::new())),
            },
            "mb_strtolower" => match argv.first() {
                Some(Value::Str(s)) => Value::Str(PhpStr::new(
                    std::str::from_utf8(&s.bytes)
                        .map(|t| t.to_lowercase().into_bytes())
                        .unwrap_or_else(|_| s.bytes.clone()),
                )),
                _ => Value::Str(PhpStr::new(Vec::new())),
            },
            "mb_substr" => match (argv.first(), argv.get(1)) {
                (Some(Value::Str(s)), Some(Value::Int(start))) => {
                    let chars: Vec<char> = std::str::from_utf8(&s.bytes)
                        .map(|t| t.chars().collect())
                        .unwrap_or_default();
                    let len = chars.len() as i64;
                    let start = if *start < 0 { (*start + len).max(0) } else { *start };
                    let end = match argv.get(2) {
                        Some(Value::Int(l)) => {
                            if *l < 0 { (len + *l).max(start) } else { (start + *l).min(len) }
                        }
                        _ => len,
                    };
                    let out: String = chars[start as usize..end as usize].iter().collect();
                    Value::Str(PhpStr::new(out.into_bytes()))
                }
                _ => Value::Str(PhpStr::new(Vec::new())),
            },
            "array_combine" => match (argv.first(), argv.get(1)) {
                (Some(Value::Array(keys)), Some(Value::Array(vals))) => {
                    let mut out = PhpArray::new();
                    for (i, (_, keyval)) in keys.iter().enumerate() {
                        if let Some((_, v)) = vals.iter().nth(i) {
                            // the keys array's ELEMENTS are the key names
                            out.insert(crate::value_key(keyval), v.clone());
                        }
                    }
                    Value::Array(Rc::new(out))
                }
                _ => Value::Bool(false),
            },
            "array_flip" => match argv.first() {
                Some(Value::Array(arr)) => {
                    let mut out = PhpArray::new();
                    for (k, v) in arr.iter() {
                        // key <-> value swap
                        let new_val = match k {
                            php_vm::Key::Int(i) => Value::Int(i),
                            php_vm::Key::Str(s) => Value::Str(s.clone()),
                        };
                        out.insert(crate::value_key(v), new_val);
                    }
                    Value::Array(Rc::new(out))
                }
                _ => Value::Bool(false),
            },
            "array_column" => {
                // array_column(rows, key [, index_key])
                if let Some(Value::Array(rows)) = argv.first() {
                    let col = argv.get(1).cloned().unwrap_or(Value::Null);
                    let idx = argv.get(2).cloned();
                    let mut out = PhpArray::new();
                    for (_, row) in rows.iter() {
                        if let Value::Array(r) = row {
                            let v = r
                                .get(&crate::value_key(&col))
                                .cloned()
                                .unwrap_or(Value::Null);
                            let key = match &idx {
                                Some(ik) => r.get(&crate::value_key(ik)).cloned(),
                                None => None,
                            };
                            match key {
                                Some(k) => out.insert(crate::value_key(&k), v),
                                None => out.push(v),
                            }
                        }
                    }
                    return Value::Array(Rc::new(out));
                }
                Value::Array(Rc::new(PhpArray::new()))
            }
            "array_unique" => match argv.first() {
                Some(Value::Array(arr)) => {
                    let mut seen: Vec<Value> = Vec::new();
                    let mut out = PhpArray::new();
                    for (k, v) in arr.iter() {
                        if !seen.iter().any(|s| strict_eq(s, v)) {
                            seen.push(v.clone());
                            out.insert(k.clone(), v.clone());
                        }
                    }
                    Value::Array(Rc::new(out))
                }
                _ => Value::Bool(false),
            },
            "array_diff" => {
                if let Some(Value::Array(a)) = argv.first() {
                    let others: Vec<Rc<PhpArray>> = argv
                        .iter()
                        .skip(1)
                        .filter_map(|v| match v {
                            Value::Array(x) => Some(x.clone()),
                            _ => None,
                        })
                        .collect();
                    let mut out = PhpArray::new();
                    for (k, v) in a.iter() {
                        let present = others.iter().any(|o| {
                            o.iter().any(|(_, w)| v.loose_eq(w))
                        });
                        if !present {
                            out.insert(k.clone(), v.clone());
                        }
                    }
                    return Value::Array(Rc::new(out));
                }
                Value::Bool(false)
            },
            "array_intersect" => {
                if let Some(Value::Array(a)) = argv.first() {
                    let others: Vec<Rc<PhpArray>> = argv
                        .iter()
                        .skip(1)
                        .filter_map(|v| match v {
                            Value::Array(x) => Some(x.clone()),
                            _ => None,
                        })
                        .collect();
                    let mut out = PhpArray::new();
                    for (k, v) in a.iter() {
                        let present = others.iter().all(|o| {
                            o.iter().any(|(_, w)| v.loose_eq(w))
                        });
                        if present {
                            out.insert(k.clone(), v.clone());
                        }
                    }
                    return Value::Array(Rc::new(out));
                }
                Value::Bool(false)
            },
            "array_chunk" => match (argv.first(), argv.get(1)) {
                (Some(Value::Array(arr)), Some(Value::Int(size))) => {
                    let keep_keys = argv.get(2).map(|v| !v.is_falsy()).unwrap_or(false);
                    let items: Vec<(php_vm::Key, Value)> =
                        arr.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                    let mut out = PhpArray::new();
                    let mut chunk = PhpArray::new();
                    for (k, v) in items {
                        if chunk.len() as i64 >= *size {
                            out.push(Value::Array(Rc::new(std::mem::replace(&mut chunk, PhpArray::new()))));
                        }
                        if keep_keys {
                            chunk.insert(k, v);
                        } else {
                            chunk.push(v);
                        }
                    }
                    if chunk.len() > 0 {
                        out.push(Value::Array(Rc::new(chunk)));
                    }
                    Value::Array(Rc::new(out))
                }
                _ => Value::Bool(false),
            },
            "ob_start" => {
                // optional output-filter callback (chunk size ignored)
                let cb = argv.first().cloned();
                self.ob_stack.push((Vec::new(), cb));
                Value::Bool(true)
            }
            "ob_get_clean" => match self.ob_stack.pop() {
                Some((buf, _)) => Value::Str(PhpStr::new(buf)),
                None => Value::Bool(false),
            },
            "ob_get_flush" => match self.ob_stack.pop() {
                Some((buf, cb)) => {
                    // returns the UNfiltered contents; flush applies the filter
                    let raw = buf.clone();
                    let data = self.filter_ob_data(buf, cb);
                    self.write_ob_output(&data);
                    Value::Str(PhpStr::new(raw))
                }
                None => Value::Bool(false),
            },
            "ob_end_flush" => {
                match self.ob_stack.pop() {
                    Some((buf, cb)) => {
                        let data = self.filter_ob_data(buf, cb);
                        self.write_ob_output(&data);
                    }
                    None => return Value::Bool(false),
                }
                Value::Bool(true)
            }
            "ob_get_contents" => match self.ob_stack.last() {
                Some((buf, _)) => Value::Str(PhpStr::new(buf.clone())),
                None => Value::Bool(false),
            },
            "ob_end_clean" => {
                self.ob_stack.pop();
                Value::Bool(true)
            }
            "ob_get_level" => Value::Int(self.ob_stack.len() as i64),
            "print" => match argv.first() {
                Some(v) => {
                    let s = self.stringify(v);
                    match self.ob_stack.last_mut() {
                        Some((buf, _)) => buf.extend(s.clone()),
                        None => self.output.extend(s.clone()),
                    }
                    Value::Int(s.len() as i64)
                }
                None => Value::Int(0),
            },
            "abs" => match argv.first() {
                Some(Value::Int(i)) => Value::Int(i.abs()),
                Some(Value::Float(f)) => Value::Float(f.abs()),
                _ => Value::Int(0),
            },
            "max" => {
                let vals: Vec<&Value> = if argv.len() == 1 {
                    match &argv[0] {
                        Value::Array(a) => a.iter().map(|(_, v)| v).collect(),
                        _ => vec![&argv[0]],
                    }
                } else {
                    argv.iter().collect()
                };
                vals.into_iter()
                    .reduce(|a, b| if compare(b, a, true) > 0 { b } else { a })
                    .cloned()
                    .unwrap_or(Value::Null)
            }
            "min" => {
                let vals: Vec<&Value> = if argv.len() == 1 {
                    match &argv[0] {
                        Value::Array(a) => a.iter().map(|(_, v)| v).collect(),
                        _ => vec![&argv[0]],
                    }
                } else {
                    argv.iter().collect()
                };
                vals.into_iter()
                    .reduce(|a, b| if compare(b, a, true) < 0 { b } else { a })
                    .cloned()
                    .unwrap_or(Value::Null)
            }
            _ => {
                // unknown function: Error per php
                self.error_value(&format!("Call to undefined function {name}()"))
            }
        }
    }

    /// var_dump output (ext/standard/var.c format).
    fn var_dump(&mut self, v: &Value, indent: usize) {
        let pad = "  ".repeat(indent);
        let pad2 = "  ".repeat(indent + 1);
        match v {
            Value::Null => self.output.extend_from_slice(b"NULL\n"),
            Value::Bool(b) => {
                self.output.extend_from_slice(if *b { b"bool(true)\n" } else { b"bool(false)\n" })
            }
            Value::Int(i) => self.output.extend_from_slice(format!("int({i})\n").as_bytes()),
            Value::Float(f) => self.output.extend_from_slice(format!("float({})\n", format_float_prec(*f, 17, true)).as_bytes()),
            Value::Str(s) => self.output.extend_from_slice(
                format!("string({}) \"{}\"\n", s.bytes.len(), String::from_utf8_lossy(&s.bytes)).as_bytes(),
            ),
            Value::Array(a) => {
                self.output.extend_from_slice(format!("array({}) {{\n", a.len()).as_bytes());
                for (k, v) in a.iter() {
                    let ks = match k {
                        php_vm::Key::Int(i) => format!("[{i}]=>\n"),
                        php_vm::Key::Str(s) => format!("[\"{}\"]=>\n", String::from_utf8_lossy(&s.bytes)),
                    };
                    self.output.extend_from_slice(pad2.as_bytes());
                    self.output.extend_from_slice(ks.as_bytes());
                    self.var_dump_elem(v, indent + 1);
                }
                self.output.extend_from_slice(format!("{pad}}}\n").as_bytes());
            }
            Value::Closure(_) => self.output.extend_from_slice(
                "Closure(0) {\n  [0]=>\n\n}\n".as_bytes(),
            ),
            Value::Generator(_) => {
                self.output.extend_from_slice(b"Generator(0) {}\n")
            },
            Value::EnumCase(ec) => {
                self.output
                    .extend_from_slice(format!("enum({}::{})\n", ec.enum_name, ec.name).as_bytes());
            },
            Value::Object(o) => {
                // internal classes (Reflection, Generator…) hide their props
                let internal = is_reflection_class(&o.class);
                // WeakMap dumps its entry rows, not the storage prop
                if o.class.to_string().as_str() == "WeakMap" {
                    let rows: Vec<Value> = o
                        .props
                        .borrow()
                        .get(&php_vm::Key::Str(PhpStr::new(b"storage".to_vec())))
                        .and_then(|v| match v {
                            Value::Array(a) => {
                                Some(a.iter().map(|(_, x)| x.clone()).collect())
                            }
                            _ => None,
                        })
                        .unwrap_or_default();
                    self.output.extend_from_slice(
                        format!("object(WeakMap)#{} ({}) {{\n", o.handle, rows.len()).as_bytes(),
                    );
                    for (i, row) in rows.iter().enumerate() {
                        self.output
                            .extend_from_slice(format!("  [{i}]=>\n").as_bytes());
                        self.var_dump_elem(row, 1);
                    }
                    self.output.extend_from_slice(b"}\n");
                    return;
                }
                let n = if internal { 0 } else { o.props.borrow().len() };
                self.output
                    .extend_from_slice(format!("object({})#{} ({}) {{\n", o.class, o.handle, n).as_bytes());
                let mut lines: Vec<Vec<u8>> = Vec::new();
                let class_name = o.class.to_string();
                for (k, v) in o.props.borrow().iter() {
                    if internal {
                        break;
                    }
                    let ks = match k {
                        php_vm::Key::Int(i) => format!("[{i}]=>\n"),
                        php_vm::Key::Str(s) => {
                            let n = String::from_utf8_lossy(&s.bytes);
                            // declared visibility decorations
                            let decl = self
                                .classes
                                .get(&class_name)
                                .and_then(|d| find_prop_meta(&class_name, d, &n, self));
                            match decl {
                                Some((_, 1, _, _)) => format!("[\"{n}\":protected]=>\n"),
                                Some((_, 2, _, defc)) => {
                                    format!("[\"{n}\":\"{defc}\":private]=>\n")
                                }
                                _ => format!("[\"{n}\"]=>\n"),
                            }
                        }
                    };
                    let mut entry = b"  ".to_vec();
                    entry.extend_from_slice(ks.as_bytes());
                    lines.push(entry);
                    // value at the same indent as the key line
                    let mut buf = Vec::new();
                    std::mem::swap(&mut buf, &mut self.output);
                    self.var_dump_elem(v, 1);
                    std::mem::swap(&mut buf, &mut self.output);
                    lines.last_mut().unwrap().extend(buf);
                }
                for l in lines {
                    self.output.extend_from_slice(&l);
                }
                self.output.extend_from_slice(b"}\n");
            }
            Value::Ref(_) => self.var_dump(&v.deref_clone(), indent),
        }
    }

    /// var_dump for an array element: scalars print at the element indent,
    /// nested arrays open at the element indent and close one level out
    /// (matching ext/standard's output).
    fn var_dump_elem(&mut self, v: &Value, indent: usize) {
        match v {
            Value::Array(a) => {
                let pad = "  ".repeat(indent);
                let pad2 = "  ".repeat(indent + 1);
                self.output.extend_from_slice(pad.as_bytes());
                self.output.extend_from_slice(format!("array({}) {{\n", a.len()).as_bytes());
                for (k, w) in a.iter() {
                    let ks = match k {
                        php_vm::Key::Int(i) => format!("[{i}]=>\n"),
                        php_vm::Key::Str(s) => format!("[\"{}\"]=>\n", String::from_utf8_lossy(&s.bytes)),
                    };
                    self.output.extend_from_slice(pad2.as_bytes());
                    self.output.extend_from_slice(ks.as_bytes());
                    self.var_dump_elem(w, indent + 1);
                }
                self.output.extend_from_slice(format!("{pad}}}\n").as_bytes());
            }
            Value::Ref(cell) => {
                // reference element: "&" directly before the value, after indent
                let inner = cell.borrow().clone();
                let pad = "  ".repeat(indent);
                self.output.extend_from_slice(pad.as_bytes());
                self.output.push(b'&');
                // scalars: re-render at the same indent without their pad
                match &inner {
                    Value::Array(a) => {
                        self.output.extend_from_slice(format!("array({}) {{\n", a.len()).as_bytes());
                        for (k, w) in a.iter() {
                            let ks = match k {
                                php_vm::Key::Int(i) => format!("[{i}]=>\n"),
                                php_vm::Key::Str(s) => format!("[\"{}\"]=>\n", String::from_utf8_lossy(&s.bytes)),
                            };
                            self.output.extend_from_slice("  ".repeat(indent + 1).as_bytes());
                            self.output.extend_from_slice(ks.as_bytes());
                            self.var_dump_elem(w, indent + 1);
                        }
                        self.output.extend_from_slice(format!("{pad}}}\n").as_bytes());
                    }
                    _ => {
                        let mut buf = Vec::new();
                        std::mem::swap(&mut buf, &mut self.output);
                        self.var_dump(&inner, 0);
                        std::mem::swap(&mut buf, &mut self.output);
                        // strip the value's own leading pad (we added it)
                        if buf.starts_with(pad.as_bytes()) {
                            buf.drain(0..pad.len());
                        }
                        self.output.extend_from_slice(&buf);
                    }
                }
            }
            _ => {
                // nested objects print their closing brace at the element
                // indent — dump into a scratch buffer and re-indent the "}"
                let mut buf = Vec::new();
                std::mem::swap(&mut buf, &mut self.output);
                self.var_dump(v, 0);
                std::mem::swap(&mut buf, &mut self.output);
                // indent every line of the nested dump (header and closer)
                let pad = "  ".repeat(indent);
                for (i, line) in buf.split(|&b| b == b'\n').enumerate() {
                    if i > 0 {
                        self.output.push(b'\n');
                    }
                    if !line.is_empty() {
                        self.output.extend_from_slice(pad.as_bytes());
                        self.output.extend_from_slice(line);
                    }
                }
            }
        }
    }

    /// print_r (ext/standard format; $return variant).
    fn print_r(&mut self, v: &Value, _top: bool) {
        match v {
            Value::Array(a) => {
                self.output.extend_from_slice(b"Array\n");
                self.print_r_array(a, 0);
            }
            Value::Object(o) => {
                let class = o.class.to_string();
                self.output
                    .extend_from_slice(format!("{class} Object\n").as_bytes());
                self.print_r_array(&o.props.borrow(), 0);
            }
            other => {
                let s = to_string(other);
                self.output.extend_from_slice(&s);
            }
        }
    }

    /// Prints an array's `(` header, elements and `)` closer.
    /// print_r's array block: top-level (indent 0) brackets at column 0,
    /// nested blocks indent by one level per depth; element lines one deeper
    /// than their brackets; nested blocks end with a blank line.
    fn print_r_array(&mut self, a: &PhpArray, indent: usize) {
        // indent = nesting depth: brackets at indent*4, elements at (indent+1)*4;
        // nested arrays print "Array" then recurse at indent+1 + a blank line
        let elem_pad = "    ".repeat(indent + 1);
        let close_pad = "    ".repeat(indent);
        self.output.extend_from_slice(close_pad.as_bytes());
        self.output.extend_from_slice(b"(\n");
        for (k, v) in a.iter() {
            let ks = match k {
                php_vm::Key::Int(i) => format!("[{i}] => "),
                php_vm::Key::Str(s) => format!("[{}] => ", String::from_utf8_lossy(&s.bytes)),
            };
            self.output.extend_from_slice(elem_pad.as_bytes());
            self.output.extend_from_slice(ks.as_bytes());
            match v {
                Value::Array(inner) => {
                    self.output.extend_from_slice(b"Array\n");
                    self.print_r_array(inner, indent + 2);
                    // blank line after each nested block
                    self.output.push(b'\n');
                }
                other => {
                    let s = to_string(other);
                    self.output.extend_from_slice(&s);
                    self.output.push(b'\n');
                }
            }
        }
        self.output.extend_from_slice(close_pad.as_bytes());
        self.output.extend_from_slice(b")\n");
    }

    /// include/require/eval: run another script's code in the current
    /// variable scope (shared CVs), returning 1 or the included value.
    fn do_include(&mut self, path: &Value, flag: u8, _tmps: &mut Vec<Value>) -> Value {
        let cwd = std::path::PathBuf::from(&self.cwd);
        match flag {
            4 => {
                // eval: compile and run the string in the current scope
                let code = to_string(path);
                let code = if code.starts_with(b"<?") {
                    code
                } else {
                    // eval without tags: treat as inline PHP (zend behavior)
                    let mut c = b"<?php ".to_vec();
                    c.extend(code);
                    c
                };
                let Some(prog) = php_parser::parse(&code).ok() else {
                    return Value::Bool(false);
                };
                let compiled = crate::compile_program_base(&prog, "", self.next_static_id);
                self.next_static_id = compiled.next_static_id;
                // eval'd declarations register globally (eval('function ...'))
                for (n, f) in &compiled.functions {
                    self.functions.entry(n.clone()).or_insert_with(|| f.clone());
                }
                for (n, cl) in &compiled.classes {
                    let mut cl = cl.clone();
                    cl.name = n.clone();
                    self.classes.entry(n.clone()).or_insert(cl);
                }
                for (id, (f, uses)) in &compiled.closures {
                    self.closures.entry(*id).or_insert_with(|| (f.clone(), uses.clone()));
                }
                // eval'd code shares the calling scope: remap slots by name
                let old_names = self.current_cv_names.clone();
                let mut slot_map: Vec<Option<usize>> = Vec::with_capacity(compiled.main.cv_names.len());
                for name in &compiled.main.cv_names {
                    let slot = match old_names.iter().position(|n| n == name) {
                        Some(i) => i,
                        None => {
                            self.cvs.push(Value::Null);
                            self.current_cv_names.push(name.clone());
                            self.cvs.len() - 1
                        }
                    };
                    slot_map.push(Some(slot));
                }
                let ops = remap_cvs(&compiled.main.ops, &slot_map);
                let mut etmps: Vec<Value> = Vec::new();
                let ret = self.run_frame(&ops, &mut etmps);
                self.current_cv_names = old_names.clone();
                self.current_cv_names
                    .extend(compiled.main.cv_names.iter().cloned().filter(|n| !old_names.contains(n)));
                match ret {
                    Ok(Value::Null) => Value::Bool(true),
                    Ok(v) => v,
                    Err(ex) => {
                        // a throw inside eval'd code propagates at the call
                        // site through the builtin_error channel
                        if self.builtin_error.is_none() {
                            self.builtin_error = Some(ex);
                        }
                        Value::Bool(false)
                    }
                }
            }
            _ => {
                // include/require [once]
                let rel = String::from_utf8_lossy(&to_string(path)).into_owned();
                let file = self
                    .include_dirs
                    .last()
                    .map(|d| std::path::PathBuf::from(d).join(&rel))
                    .filter(|p| p.exists())
                    .unwrap_or_else(|| cwd.join(&rel));
                let once = flag == 1 || flag == 3;
                let canon = file.canonicalize().unwrap_or_else(|_| file.clone());
                let key = format!("{canon:?}");
                if once && self.included.contains(&key) {
                    return Value::Bool(true);
                }
                let Ok(code) = std::fs::read(&file) else {
                    // PHP warning + false for include; fatal for require
                    return Value::Bool(false);
                };
                self.included.insert(key);
                let Some(prog) = php_parser::parse(&code).ok() else {
                    return Value::Bool(false);
                };
                let compiled = crate::compile_program_in(&prog, &file.to_string_lossy());
                // merge functions/classes into the global tables
                for (n, f) in &compiled.functions {
                    self.functions.entry(n.clone()).or_insert_with(|| f.clone());
                }
                for (n, c) in &compiled.classes {
                    let mut c = c.clone();
                    c.name = n.clone();
                    self.classes.entry(n.clone()).or_insert(c);
                }
                // run in the CURRENT variable scope: map the included code's
                // CV slots onto this frame's slots by name, adding new ones.
                let old_names = self.current_cv_names.clone();
                let mut slot_map: Vec<Option<usize>> = Vec::with_capacity(compiled.main.cv_names.len());
                for name in &compiled.main.cv_names {
                    let slot = match old_names.iter().position(|n| n == name) {
                        Some(i) => i,
                        None => {
                            self.cvs.push(Value::Null);
                            self.current_cv_names.push(name.clone());
                            self.cvs.len() - 1
                        }
                    };
                    slot_map.push(Some(slot));
                }
                // rewrite the compiled ops' CV operands through the map
                let ops = remap_cvs(&compiled.main.ops, &slot_map);
                // nested relative includes resolve against this file's dir
                if let Some(d) = file.parent() {
                    self.include_dirs.push(d.to_string_lossy().into_owned());
                }
                let mut etmps: Vec<Value> = Vec::new();
                let ret = self.run_frame(&ops, &mut etmps);
                self.include_dirs.pop();
                // drop only the appended slots (new variables persist per PHP:
                // actually include-scope vars persist in the parent too, so
                // keep them; just restore the names list state)
                self.current_cv_names = old_names.clone();
                self.current_cv_names.extend(
                    compiled.main.cv_names.iter().cloned().filter(|n| !old_names.contains(n)),
                );
                match ret {
                    Ok(Value::Null) => Value::Int(1),
                    Ok(v) => v,
                    Err(ex) => {
                        // a throw inside an included file propagates to the
                        // includer's try/catch
                        if self.builtin_error.is_none() {
                            self.builtin_error = Some(ex);
                        }
                        Value::Bool(false)
                    }
                }
            }
        }
    }

    /// Instantiate a class (declared props + defaults), run the constructor.
    fn construct(&mut self, class: &str, argv: &[Value]) -> Result<Value, Value> {
        // Reflection API: reflectees recorded in props
        if matches!(class, "ReflectionClass" | "ReflectionMethod" | "ReflectionFunction" | "ReflectionObject" | "ReflectionProperty") {
            let mut props = PhpArray::new();
            let target = argv.first().cloned().unwrap_or(Value::Null);
            match class {
                "ReflectionClass" => {
                    // an object arg reflects its class; a string must name a
                    // known class (unknown throws at construction)
                    let name = match &target {
                        Value::Object(o) => o.class.to_string(),
                        _ => String::from_utf8_lossy(&to_string(&target)).into_owned(),
                    };
                    if !self.classes.contains_key(&name) && !self.enums.contains_key(&name) {
                        return Err(self.reflection_exception(&format!("Class \"{name}\" does not exist")));
                    }
                    props.insert(php_vm::Key::Str(PhpStr::new(b"target".to_vec())), Value::Str(PhpStr::new(name.into_bytes())));
                    props.insert(php_vm::Key::Str(PhpStr::new(b"object".to_vec())), target);
                }
                "ReflectionObject" => {
                    let name = match &target {
                        Value::Object(o) => Value::Str(PhpStr::new(o.class.as_bytes().to_vec())),
                        _ => target.clone(),
                    };
                    props.insert(php_vm::Key::Str(PhpStr::new(b"target".to_vec())), name);
                    props.insert(php_vm::Key::Str(PhpStr::new(b"object".to_vec())), target);
                }
                "ReflectionMethod" | "ReflectionFunction" => {
                    // (class|closure, method) | (name)
                    if class == "ReflectionMethod" {
                        props.insert(
                            php_vm::Key::Str(PhpStr::new(b"class".to_vec())),
                            target.clone(),
                        );
                        props.insert(
                            php_vm::Key::Str(PhpStr::new(b"name".to_vec())),
                            argv.get(1).cloned().unwrap_or(Value::Null),
                        );
                    } else {
                        props.insert(php_vm::Key::Str(PhpStr::new(b"name".to_vec())), target.clone());
                    }
                }
                "ReflectionProperty" => {
                    props.insert(php_vm::Key::Str(PhpStr::new(b"class".to_vec())), target.clone());
                    props.insert(
                        php_vm::Key::Str(PhpStr::new(b"name".to_vec())),
                        argv.get(1).cloned().unwrap_or(Value::Null),
                    );
                }
                _ => {}
            }
            // reflection objects are engine-internal: they display the next
            // handle but never consume it (matches PHP's var_dump numbering)
            return Ok(Value::Object(Rc::new(ObjRef {
                class: Rc::from(class),
                handle: self.next_obj_handle + 1,
                props: RefCell::new(props),
            })));
        }
        // WeakMap starts with empty entries
        if class == "WeakMap" {
            let mut props = PhpArray::new();
            props.insert(
                php_vm::Key::Str(PhpStr::new(b"storage".to_vec())),
                Value::Array(Rc::new(PhpArray::new())),
            );
            self.next_obj_handle += 1;
            return Ok(Value::Object(Rc::new(ObjRef {
                class: Rc::from("WeakMap"),
                handle: self.next_obj_handle,
                props: RefCell::new(props),
            })));
        }
        // SPL array containers: store the source array as the "storage" prop
        if class == "ArrayObject" || class == "ArrayIterator" {
            let storage = match argv.first() {
                Some(v @ Value::Array(_)) => v.clone(),
                _ => Value::Array(Rc::new(PhpArray::new())),
            };
            let mut props = PhpArray::new();
            props.insert(
                php_vm::Key::Str(PhpStr::new(b"storage".to_vec())),
                storage,
            );
            return Ok(Value::Object(Rc::new(ObjRef {
                class: Rc::from(class),
                handle: self.next_obj_handle + 1,
                props: RefCell::new(props),
            })));
        }
        // built-in exception hierarchy
        if is_builtin_exception(class) || self.builtin_exception(class, "Exception") || self.builtin_exception(class, "Error") {
            let mut props = PhpArray::new();
            props.insert(
                php_vm::Key::Str(PhpStr::new(b"message".to_vec())),
                argv.first().cloned().unwrap_or(Value::Str(PhpStr::new(Vec::new()))),
            );
            props.insert(
                php_vm::Key::Str(PhpStr::new(b"code".to_vec())),
                argv.get(1).cloned().unwrap_or(Value::Int(0)),
            );
            props.insert(php_vm::Key::Str(PhpStr::new(b"file".to_vec())), Value::Str(PhpStr::new(self.entry_file.as_bytes().to_vec())));
            props.insert(php_vm::Key::Str(PhpStr::new(b"line".to_vec())), Value::Int(self.current_line as i64));
            // capture the trace at construction (php semantics: trace is
            // recorded when the exception object is created, not thrown)
            let mut trace = PhpArray::new();
            for (f, l, desc, raw) in self.call_stack.iter().rev() {
                let mut frame = PhpArray::new();
                frame.insert(php_vm::Key::Str(PhpStr::new(b"file".to_vec())), Value::Str(PhpStr::new(f.as_bytes().to_vec())));
                frame.insert(php_vm::Key::Str(PhpStr::new(b"line".to_vec())), Value::Int(*l as i64));
                let fname = desc.split_once('(').map(|(n, _)| n).unwrap_or(desc.as_str());
                frame.insert(php_vm::Key::Str(PhpStr::new(b"function".to_vec())), Value::Str(PhpStr::new(fname.as_bytes().to_vec())));
                // real argument values, not rendered strings
                let mut args = PhpArray::new();
                for v in raw {
                    args.push(v.clone());
                }
                frame.insert(php_vm::Key::Str(PhpStr::new(b"args".to_vec())), Value::Array(Rc::new(args)));
                trace.push(Value::Array(Rc::new(frame)));
            }
            props.insert(php_vm::Key::Str(PhpStr::new(b"trace".to_vec())), Value::Array(Rc::new(trace)));
            self.next_obj_handle += 1;
            let obj = Value::Object(Rc::new(ObjRef {
                class: Rc::from(class),
                handle: self.next_obj_handle,
                props: RefCell::new(props),
            }));
            // a user subclass with its own __construct runs it (promoted
            // params, parent::__construct chaining) instead of the shortcut
            if let Some(ctor) = self
                .classes
                .get(class)
                .and_then(|d| d.methods.get("__construct").cloned())
            {
                self.invoke_with_class_and_this(&ctor, argv, Some(class.to_string()), Some(obj.clone()))?;
            }
            return Ok(obj);
        }
        let Some(def) = self.classes.get(class).cloned() else {
            return Ok(Value::Null);
        };
        let mut props = PhpArray::new();
        // include inherited declared properties
        let chain = self.class_chain(&def);
        for d in &chain {
            for (name, default, _static, _pty, _vis, _svis) in &d.props {
                props.insert(
                    php_vm::Key::Str(PhpStr::new(name.as_bytes().to_vec())),
                    default.clone().unwrap_or(Value::Null),
                );
            }
        }
        self.next_obj_handle += 1;
        let obj_rc = Rc::new(ObjRef {
            class: Rc::from(class),
            handle: self.next_obj_handle,
            props: RefCell::new(props),
        });
        let obj = Value::Object(obj_rc.clone());
        // register for shutdown destructors (cycle GC is a known gap)
        self.live_objects.push(obj_rc);
        // constructor (exceptions propagate to `new`)
        if let Some(ctor) = chain.iter().rev().find_map(|d| d.methods.get("__construct").cloned()) {
            self.invoke_with_class_and_this(&ctor, argv, Some(class.to_string()), Some(obj.clone()))?;
        }
        Ok(obj)
    }

    /// Is `class` an unknown subclass of the builtin exception base `base`?
    fn builtin_exception(&self, class: &str, base: &str) -> bool {
        let mut cur = self.classes.get(class);
        while let Some(d) = cur {
            match &d.extends {
                Some(p) if p == base => return true,
                Some(p) => cur = self.classes.get(p),
                None => return false,
            }
        }
        false
    }

    /// The class + its ancestors, root first.
    fn class_chain(&self, def: &crate::ClassDef) -> Vec<crate::ClassDef> {
        let mut chain = vec![def.clone()];
        let mut cur = def.extends.as_ref().and_then(|p| self.classes.get(p).cloned());
        while let Some(d) = cur {
            cur = d.extends.as_ref().and_then(|p| self.classes.get(p).cloned());
            chain.insert(0, d);
        }
        chain
    }

    /// class_chain by class name (empty when the class is unknown).
    fn class_chain_of(&self, class: &str) -> Vec<crate::ClassDef> {
        match self.classes.get(class) {
            Some(d) => self.class_chain(d),
            None => Vec::new(),
        }
    }

    /// Find a method by name walking the inheritance chain.
    fn find_method(&self, class: &str, method: &str) -> Option<crate::Function> {
        self.find_method_in(class, method).map(|(_, m)| m)
    }

    /// find_method plus the DECLARING class name (deprecation notices and
    /// error messages must name where the method is declared, zend-style).
    fn find_method_in(&self, class: &str, method: &str) -> Option<(String, crate::Function)> {
        let mut cur = self.classes.get(class).cloned();
        while let Some(d) = cur {
            if let Some(m) = d.methods.get(method) {
                return Some((d.name.clone(), m.clone()));
            }
            cur = d.extends.as_ref().and_then(|p| self.classes.get(p).cloned());
        }
        None
    }

    fn lookup_class_const(&self, class: &str, name: &str) -> Value {
        let mut cur = self.classes.get(class).cloned();
        while let Some(d) = cur {
            if let Some(v) = d.consts.get(name) {
                return v.clone();
            }
            cur = d.extends.as_ref().and_then(|p| self.classes.get(p).cloned());
        }
        Value::Null
    }

    /// Invoke a closure: bind params and captured variables.
    fn invoke_closure(&mut self, cl: &Rc<php_vm::ClosureVal>, argv: &[Value]) -> Result<Value, Value> {
        // first-class callable: dispatch to the recorded target
        if let Some(target) = self.fcc_targets.get(&cl.id).cloned() {
            return self.invoke_callback(&target, argv);
        }
        let Some((func, _uses)) = self.closures.get(&cl.id).cloned() else {
            return Ok(Value::Null);
        };
        // #[\Deprecated] on a closure names it {closure:file:line}
        if func.attrs.iter().any(|(n, _)| n == "Deprecated") {
            let line = func.ops.ops.first().map(|o| o.line).unwrap_or(0);
            let name = format!("{{closure:{}:{}}}", self.entry_file, line);
            self.deprecation_notice(&func, None, &name);
        }
        let mut frame = vec![Value::Null; func.ops.cv_names.len()];
        for (i, p) in func.params.iter().enumerate() {
            if let Some(slot) = func.ops.cv_names.iter().position(|n| n == p) {
                if func.variadic_idx == Some(i) {
                    let rest: Vec<Value> = argv.iter().skip(i).cloned().collect();
                    frame[slot] = Value::Array(PhpArray::packed(rest));
                    continue;
                }
                let raw = argv
                    .get(i)
                    .cloned()
                    .or_else(|| func.defaults.get(i).cloned().flatten().map(|d| self.resolve_const_default(&d)))
                    .unwrap_or(Value::Null);
                frame[slot] = self
                    .coerce_arg(&raw, func.types.get(i).unwrap_or(&None))
                    .unwrap_or(raw);
            }
        }
        // captured variables (by value; by-ref capture lands later)
        for (name, v) in cl.bound.borrow().iter() {
            if let Some(slot) = func.ops.cv_names.iter().position(|n| n == name) {
                frame[slot] = v.clone();
            }
        }
        // Closure::bind receiver fills a "this" CV
        if func.ops.cv_names.iter().any(|n| n == "this") {
            if let Some(t) = self.closure_this.get(&cl.id) {
                if let Some(slot) = func.ops.cv_names.iter().position(|n| n == "this") {
                    frame[slot] = t.clone();
                }
            }
        }
        let saved = std::mem::replace(&mut self.cvs, frame);
        // defined: parameters and $this bind at entry; locals start undefined
let mut dfl = vec![false; func.ops.cv_names.len()];
for (i, p) in func.params.iter().enumerate() {
    if let Some(slot) = func.ops.cv_names.iter().position(|n| n == p) {
        dfl[slot] = true;
    }
}
if let Some(slot) = func.ops.cv_names.iter().position(|n| n == "this") {
    dfl[slot] = true;
}
for (slot, name) in func.ops.cv_names.iter().enumerate() {
    if ["_SERVER", "_GET", "_POST", "_COOKIE", "_FILES", "_REQUEST", "_ENV"].contains(&name.as_str()) {
        dfl[slot] = true;
    }
}
let saved_defined = std::mem::replace(&mut self.defined_cvs, dfl);
        self.frame_argvs.push(argv.to_vec());
        let saved_statics = std::mem::take(&mut self.static_cvs);
        let saved_globals = std::mem::take(&mut self.global_cvs);
        let saved_names = std::mem::replace(&mut self.current_cv_names, func.ops.cv_names.clone());
        // Closure::bind scope becomes the class context (visibility)
        let bound_scope = self.closure_scope.get(&cl.id).cloned();
        let saved_class = std::mem::replace(&mut self.current_class, bound_scope);
        let mut ftmps: Vec<Value> = Vec::new();
        let ret = self.run_frame(&func.ops.ops, &mut ftmps);
        self.cvs = saved;
        self.defined_cvs = saved_defined;
        self.frame_argvs.pop();
        self.static_cvs = saved_statics;
        self.global_cvs = saved_globals;
        self.current_cv_names = saved_names;
        self.current_class = saved_class;
        ret
    }

    /// Call a method on an object, binding $this.
    fn call_method(&mut self, obj: &Value, method: &str, argv: &[Value]) -> Result<Value, Value> {
        // parent::__construct on builtin exception bases: set message/code
        // (file/line/trace stay from construction)
        if method == "__construct" {
            if let Value::Object(o) = obj {
                let base = o.class.to_string();
                if is_builtin_exception(&base)
                    || self.builtin_exception(&base, "Exception")
                    || self.builtin_exception(&base, "Error")
                {
                    let mut props = o.props.borrow_mut();
                    if let Some(m) = argv.first() {
                        props.insert(
                            php_vm::Key::Str(PhpStr::new(b"message".to_vec())),
                            m.clone(),
                        );
                    }
                    if let Some(c) = argv.get(1) {
                        props.insert(php_vm::Key::Str(PhpStr::new(b"code".to_vec())), c.clone());
                    }
                    return Ok(Value::Null);
                }
            }
        }
        // Generator methods
        if let Value::Generator(g) = obj {
            let gid = g.borrow().id;
            return Ok(match method {
                "getReturn" => self
                    .gens
                    .get(&gid)
                    .and_then(|f| f.ret.clone())
                    .unwrap_or(Value::Null),
                "current" => {
                    // rewind-on-first-read: step once if no value yet
                    if !self.last_gen_current.borrow().contains_key(&gid) {
                        if let GenStep::Yielded(k, v) = self.gen_step(obj) {
                            self.last_gen_key.borrow_mut().insert(gid, k);
                            self.last_gen_current.borrow_mut().insert(gid, v);
                        }
                    }
                    self.last_gen_current.borrow().get(&gid).cloned().unwrap_or(Value::Null)
                }
                "valid" => {
                    let done = g.borrow().done;
                    Value::Bool(!done)
                }
                "key" => self.last_gen_key.borrow().get(&gid).cloned().unwrap_or(Value::Null),
                "rewind" => Value::Null,
                "next" => {
                    let step = self.gen_step(obj);
                    match step {
                        GenStep::Yielded(k, v) => {
                            self.last_gen_key.borrow_mut().insert(gid, k);
                            self.last_gen_current.borrow_mut().insert(gid, v);
                        }
                        _ => {
                            self.last_gen_current.borrow_mut().remove(&gid);
                        }
                    }
                    Value::Null
                }
                "send" => {
                    // send returns the next yielded value (subset: ignore the sent value)
                    match self.gen_step(obj) {
                        GenStep::Yielded(_, v) => v,
                        _ => Value::Null,
                    }
                }
                _ => Value::Null,
            });
        }
        let class = match obj {
            Value::Object(o) => o.class.to_string(),
            _ => return Ok(Value::Null),
        };
        // SPL container methods
        if class == "ArrayObject" || class == "ArrayIterator" {
            if let Some(v) = self.spl_array_method(obj, method, argv) {
                return Ok(v);
            }
        }
        // WeakMap: entries live in the "storage" prop as a list of
        // [key => object, value => v] rows (matching zend's var_dump shape)
        if class == "WeakMap" {
            if let Some(v) = self.weakmap_method(obj, method, argv) {
                return Ok(v);
            }
        }
        // Reflection API
        if is_reflection_class(&class) {
            if let Some(v) = self.reflection_method(obj, method, argv) {
                return Ok(v);
            }
        }
        // builtin exception methods (incl. user subclasses of them)
        if is_builtin_exception(&class)
            || self.builtin_exception(&class, "Exception")
            || self.builtin_exception(&class, "Error")
        {
            if let Some(v) = builtin_exception_method(obj, method) {
                return Ok(v);
            }
        }
        let Some((decl_class, func)) = self.find_method_in(&class, method) else {
            // __call fallback for undefined methods
            if let Some(call_magic) = self.find_method(&class, "__call") {
                return self.invoke_with_class_and_this(
                    &call_magic,
                    &[
                        Value::Str(PhpStr::new(method.as_bytes().to_vec())),
                        Value::Array(PhpArray::packed(argv.to_vec())),
                    ],
                    Some(class),
                    Some(obj.clone()),
                );
            }
            return Ok(self.error_value(&format!("Call to undefined method {class}::{method}()")));
        };
        // #[\Deprecated] notice names the DECLARING class
        if func.attrs.iter().any(|(n, _)| n == "Deprecated") {
            self.deprecation_notice(&func, Some(&decl_class), method);
        }
        // visibility: private = same class only; protected = same or subclass
        if func.visibility > 0 {
            let caller_class = self.current_class.clone();
            let allowed = match &caller_class {
                Some(c) => {
                    if func.visibility == 2 {
                        c == &class
                    } else {
                        self.class_is_a(c, &class)
                    }
                }
                None => false,
            };
            if !allowed {
                let m = format!(
                    "Call to {} method {}::{}() from {}",
                    if func.visibility == 2 { "private" } else { "protected" },
                    class,
                    method,
                    match &caller_class {
                        Some(c) => format!("scope {c}"),
                        None => "global scope".to_string(),
                    }
                );
                return Err(self.type_error(&m));
            }
        }
        self.invoke_with_class_and_this(
            &func,
            argv,
            Some(class),
            Some(obj.clone()),
        )
    }

    fn invoke_method(&mut self, obj: &Value, func: &crate::Function, argv: &[Value]) -> Value {
        let class_ctx = match obj {
            Value::Object(o) => Some(o.class.to_string()),
            _ => None,
        };
        self.invoke_with_class_and_this(func, argv, class_ctx, Some(obj.clone()))
            .unwrap_or(Value::Null)
    }

    /// Common frame setup; `class_ctx` sets the self::/parent:: context.
    fn invoke_with_class(
        &mut self,
        func: &crate::Function,
        argv: &[Value],
        class_ctx: Option<String>,
    ) -> Result<Value, Value> {
        self.invoke_with_class_and_this(func, argv, class_ctx, None)
    }

    fn reflection_exception(&self, msg: &str) -> Value {
        let mut props = PhpArray::new();
        props.insert(
            php_vm::Key::Str(PhpStr::new(b"message".to_vec())),
            Value::Str(PhpStr::new(msg.as_bytes().to_vec())),
        );
        Value::Object(Rc::new(ObjRef {
            class: Rc::from("ReflectionException"),
            handle: 0,
            props: RefCell::new(props),
        }))
    }

    /// Emit the `#[\NoDiscard]` warning for a discarded call result.
    fn nodiscard_warning(&mut self, kind: &str, name: &str) {
        let msg = format!(
            "The return value of {kind} {name}() should either be used or intentionally ignored by casting it as (void)"
        );
        self.raise_error(2, &msg);
    }

    /// Emit the `#[\Deprecated]` notice for a function or method.
    fn deprecation_notice(&mut self, func: &crate::Function, class: Option<&str>, name: &str) {
        let args = func
            .attrs
            .iter()
            .find(|(n, _)| n == "Deprecated")
            .map(|(_, a)| a.clone())
            .unwrap_or_default();
        // named args win: message:/since:; positional fallback: first = message
        let named = |key: &str| -> Option<String> {
            args.iter().find_map(|(n, v)| match (n, v) {
                (Some(n), Value::Str(s)) if n == key => {
                    Some(String::from_utf8_lossy(&s.bytes).into_owned())
                }
                _ => None,
            })
        };
        let message = named("message").or_else(|| {
            args.iter().find_map(|(n, v)| match (n, v) {
                (None, Value::Str(s)) => Some(String::from_utf8_lossy(&s.bytes).into_owned()),
                _ => None,
            })
        });
        let since = named("since");
        let kind = class.map(|_| "Method").unwrap_or("Function");
        let scope = class.map(|c| format!("{c}::{name}")).unwrap_or_else(|| name.to_string());
        let msg = match (since, message) {
            (Some(s), Some(m)) => format!("{kind} {scope}() is deprecated since {s}, {m}"),
            (Some(s), None) => format!("{kind} {scope}() is deprecated since {s}"),
            (None, Some(m)) => format!("{kind} {scope}() is deprecated, {m}"),
            (None, None) => format!("{kind} {scope}() is deprecated"),
        };
        self.raise_error(8192, &msg);
    }

    /// Try to deliver `ex` to an enclosing try in THIS frame at/above `at`.
    /// Returns the handler pc, or None to propagate.
    fn catch_in_frame(&self, ops: &[crate::Op], at: usize, ex: &Value) -> Option<usize> {
        self.catch_in_frame_from(ops, at, ex, 0)
    }

    /// Search for an enclosing try strictly below `floor`.
    fn catch_in_frame_from(
        &self,
        ops: &[crate::Op],
        at: usize,
        ex: &Value,
        floor: usize,
    ) -> Option<usize> {
        let mut t = at;
        while t > floor {
            t -= 1;
            if ops[t].kind == crate::OpKind::TryBegin {
                if let Some(h) = self.match_handler(ops, t, ex) {
                    return Some(h);
                }
                // no matching handler: run this try's finally (if any) first
                if let Some(crate::Operand::Const(Value::Int(f))) = &ops[t].op2 {
                    return Some(*f as usize);
                }
                break;
            }
        }
        None
    }

    /// Frame setup with an optional `$this` receiver.
    fn invoke_with_class_and_this(
        &mut self,
        func: &crate::Function,
        argv: &[Value],
        class_ctx: Option<String>,
        this: Option<Value>,
    ) -> Result<Value, Value> {
        self.invoke_frame(func, argv, class_ctx, this, true)
    }

    /// invoke_with_class_and_this with control over trace-frame recording
    /// (callback invocations from builtins record their own [internal
    /// function] frame instead).
    fn invoke_frame(
        &mut self,
        func: &crate::Function,
        argv: &[Value],
        class_ctx: Option<String>,
        this: Option<Value>,
        trace_frame: bool,
    ) -> Result<Value, Value> {
        let mut frame = vec![Value::Null; func.ops.cv_names.len()];
        // bind $this into its reserved slot
        if let (Some(slot), Some(obj)) = (func.ops.cv_names.iter().position(|n| n == "this"), this) {
            frame[slot] = obj;
        }
        // superglobals auto-bind in every scope: share the main-frame cells
        const SUPERGLOBALS: [&str; 7] =
            ["_SERVER", "_GET", "_POST", "_COOKIE", "_FILES", "_REQUEST", "_ENV"];
        for (slot, name) in func.ops.cv_names.iter().enumerate() {
            if SUPERGLOBALS.contains(&name.as_str()) {
                if let Some(gslot) = self.global_names.iter().position(|n| n == name) {
                    frame[slot] = self.globals[gslot].clone();
                }
            }
        }
        for (i, p) in func.params.iter().enumerate() {
            if let Some(slot) = func.ops.cv_names.iter().position(|n| n == p) {
                // by-ref parameter: the caller passed a Ref cell (the call
                // site lifts the operand) — bind it without coercion
                if func.by_ref.get(i).copied().unwrap_or(false) {
                    match argv.get(i) {
                        Some(Value::Ref(_)) => frame[slot] = argv[i].clone(),
                        _ => {
                            let m = format!(
                                "{fname}(): Argument #{n} (${p}) could not be passed by reference",
                                fname = func.name,
                                n = i + 1
                            );
                            return Err(self.error_value(&m));
                        }
                    }
                    continue;
                }
                // variadic parameter: collect the remaining arguments
                if func.variadic_idx == Some(i) {
                    let rest: Vec<Value> = argv.iter().skip(i).cloned().collect();
                    frame[slot] = Value::Array(PhpArray::packed(rest));
                    continue;
                }
                let raw = argv
                    .get(i)
                    .cloned()
                    .or_else(|| func.defaults.get(i).cloned().flatten().map(|d| self.resolve_const_default(&d)))
                    .unwrap_or(Value::Null);
                match self.coerce_arg_strict(&raw, func.types.get(i).unwrap_or(&None), func.strict_types) {
                    Ok(v) => frame[slot] = v,
                    Err(msg) => {
                        let m = format!(
                            "Argument #{n} (${p}) of {fname}() {msg}",
                            n = i + 1,
                            fname = self.caller_fn_name
                        );
                        return Err(self.type_error(&m));
                    }
                }
            }
        }
        let saved = std::mem::replace(&mut self.cvs, frame);
        // defined: parameters and $this bind at entry; locals start undefined
let mut dfl = vec![false; func.ops.cv_names.len()];
for (i, p) in func.params.iter().enumerate() {
    if let Some(slot) = func.ops.cv_names.iter().position(|n| n == p) {
        dfl[slot] = true;
    }
}
if let Some(slot) = func.ops.cv_names.iter().position(|n| n == "this") {
    dfl[slot] = true;
}
for (slot, name) in func.ops.cv_names.iter().enumerate() {
    if ["_SERVER", "_GET", "_POST", "_COOKIE", "_FILES", "_REQUEST", "_ENV"].contains(&name.as_str()) {
        dfl[slot] = true;
    }
}
let saved_defined = std::mem::replace(&mut self.defined_cvs, dfl);
        self.frame_argvs.push(argv.to_vec());
        let saved_statics = std::mem::take(&mut self.static_cvs);
        let saved_globals = std::mem::take(&mut self.global_cvs);
        let saved_names = std::mem::replace(&mut self.current_cv_names, func.ops.cv_names.clone());
        let saved_class = std::mem::replace(&mut self.current_class, class_ctx);
        let saved_ret_by_ref = std::mem::replace(&mut self.cur_ret_by_ref, func.ret_by_ref);
        // functions carry their source file: relative includes inside them
        // resolve against that file's directory (php include semantics)
        let pushed_dir = std::path::Path::new(&func.file)
            .parent()
            .map(|d| d.to_string_lossy().into_owned())
            .filter(|d| !d.is_empty());
        if let Some(d) = pushed_dir.clone() {
            self.include_dirs.push(d);
        }
        let fname = self.caller_fn_name.clone();
        let _ = std::mem::replace(&mut self.caller_fn_name, fname.clone());
        // stack trace: record the caller's line at this call
        if trace_frame {
            let call_desc = format!(
                "{fname}({})",
                argv.iter().map(|v| trace_arg(v)).collect::<Vec<_>>().join(", ")
            );
            let caller_line = self.current_line;
            self.call_stack.push((self.entry_file.clone(), caller_line, call_desc, argv.to_vec()));
        }
        let mut ftmps: Vec<Value> = Vec::new();
        let ret = self.run_frame(&func.ops.ops, &mut ftmps);
        // on throw the frames stay (the trace must survive unwinding);
        // CatchBind / frame exit restore the base depth
        if ret.is_ok() && trace_frame {
            self.call_stack.pop();
        }
        self.cvs = saved;
        self.defined_cvs = saved_defined;
        self.frame_argvs.pop();
        self.static_cvs = saved_statics;
        self.global_cvs = saved_globals;
        self.current_cv_names = saved_names;
        self.current_class = saved_class;
        self.cur_ret_by_ref = saved_ret_by_ref;
        if pushed_dir.is_some() {
            self.include_dirs.pop();
        }
        // declared return type: coerce (weak) or fail with TypeError
        let rt = func.return_type.clone();
        let v_owned;
        if let (Ok(v), Some(t)) = (&ret, &rt) {
            v_owned = v.clone();
            if let Ok(cv) = self.coerce_arg(&v_owned, &Some(t.clone())) {
                return Ok(cv);
            }
            let fname = self.caller_fn_name.clone();
            let m = format!(
                "Return value of {fname}() must be of type {}, {} returned",
                type_name(&t),
                get_type_name(v)
            );
            return Err(self.type_error(&m));
        }
        ret
    }

    /// Find the first catch handler of the try at `try_idx` matching `ex`'s
    /// class; returns the CatchBind op index to jump to.
    ///
    /// Compiled shape per try:
    ///   [TryBegin] body.. [TryEnd] [Jmp skip] ([CatchBind t1,t2] body [Jmp])* finally? end
    fn match_handler(&self, ops: &[crate::Op], try_idx: usize, ex: &Value) -> Option<usize> {
        let ex_class = match ex {
            Value::Object(o) => o.class.to_string(),
            _ => return None,
        };
        // find OUR TryEnd: the first TryEnd at depth 0 relative to try_idx
        let mut i = try_idx + 1;
        let mut depth = 0usize;
        while i < ops.len() {
            match ops[i].kind {
                crate::OpKind::TryBegin => depth += 1,
                crate::OpKind::TryEnd => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                }
                _ => {}
            }
            i += 1;
        }
        if i >= ops.len() {
            return None;
        }
        // past our TryEnd: skip the jump, then the handler chain begins
        i += 2;
        while i < ops.len() {
            if ops[i].kind != crate::OpKind::CatchBind {
                break;
            }
            let types: Vec<String> = ops[i]
                .args
                .iter()
                .map(|o| match o {
                    crate::Operand::Const(Value::Str(s)) => {
                        String::from_utf8_lossy(&s.bytes).into_owned()
                    }
                    _ => String::new(),
                })
                .collect();
            let matches = types.is_empty() || types.iter().any(|t| self.exception_is_a(&ex_class, t));
            if matches {
                return Some(i);
            }
            // skip this handler's body up to its terminating Jmp
            let mut j = i + 1;
            while j < ops.len() && ops[j].kind != crate::OpKind::Jmp {
                j += 1;
            }
            i = j + 1;
        }
        None
    }

    /// Is the exception class `ex` an instanceof catch type `t`?
    fn exception_is_a(&self, ex: &str, t: &str) -> bool {
        if ex == t {
            return true;
        }
        // walk user class chain first
        if self.class_is_a(ex, t) {
            return true;
        }
        // walk the builtin exception hierarchy
        let mut cur = ex;
        while let Some(p) = builtin_exception_parent(cur) {
            if p == t {
                return true;
            }
            cur = p;
        }
        t == "Throwable"
    }

    /// Resolve self/static/parent words against the frame's class context.
    fn resolve_class_word(&self, word: &str) -> String {
        match word {
            "self" | "static" => self.current_class.clone().unwrap_or_else(|| word.to_string()),
            "parent" => {
                let c = self.current_class.clone().unwrap_or_else(|| word.to_string());
                self.classes.get(&c).and_then(|d| d.extends.clone()).unwrap_or(c)
            }
            other => other.to_string(),
        }
    }

    /// Is `class` a (transitive) subclass-or-self of `ancestor`?
    fn class_is_a(&self, class: &str, ancestor: &str) -> bool {
        if class == ancestor {
            return true;
        }
        // enums implement UnitEnum / BackedEnum
        if let Some(def) = self.enums.get(class) {
            let backed = def.consts.values().any(|v| !matches!(v, Value::Null));
            if ancestor == "UnitEnum" {
                return true;
            }
            if ancestor == "BackedEnum" {
                return backed;
            }
        }
        let mut cur = self.classes.get(class);
        while let Some(d) = cur {
            if d.interfaces.iter().any(|i| i == ancestor) {
                return true;
            }
            match &d.extends {
                Some(p) if p == ancestor => return true,
                Some(p) => cur = self.classes.get(p),
                None => return false,
            }
        }
        false
    }

    /// Call a PHP callback (closure or "name" string) from a builtin.
    /// Normalize the callable forms PHP accepts into an enum the interpreter
    /// can invoke: "fn", Closure, [obj|class, method], "Cls::m", object with
    /// __invoke.
    fn resolve_callable(&self, v: Option<&Value>) -> Option<Callable> {
        match v {
            Some(Value::Closure(_)) | Some(Value::Object(_)) => Some(Callable::Direct(v.cloned()?)),
            Some(Value::Str(s)) => {
                let t = String::from_utf8_lossy(&s.bytes).into_owned();
                if let Some((cls, m)) = t.split_once("::") {
                    Some(Callable::Method(cls.to_string(), m.to_string(), None))
                } else if self.functions.contains_key(&t) {
                    Some(Callable::Direct(v.cloned()?))
                } else {
                    None
                }
            }
            Some(Value::Array(a)) => {
                let items: Vec<&Value> = a.iter().map(|(_, x)| x).collect();
                match (items.first(), items.get(1)) {
                    (Some(Value::Str(c)), Some(Value::Str(m))) => {
                        let cname = String::from_utf8_lossy(&c.bytes).into_owned();
                        let mname = String::from_utf8_lossy(&m.bytes).into_owned();
                        Some(Callable::Method(cname, mname, None))
                    }
                    (Some(o @ Value::Object(_)), Some(Value::Str(m))) => {
                        let mname = String::from_utf8_lossy(&m.bytes).into_owned();
                        Some(Callable::Method(String::new(), mname, Some((*o).clone())))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Reorder call arguments so named labels bind to the parameter list.
    /// Unbound slots fall back to the declared defaults.
    fn reorder_named(
        &self,
        argv: &[Value],
        names: &[Option<String>],
        params: &[String],
        defaults: &[Option<Value>],
    ) -> Vec<Value> {
        if names.iter().all(|n| n.is_none()) || params.is_empty() {
            return argv.to_vec();
        }
        let mut out: Vec<Option<Value>> = vec![None; params.len()];
        let mut extra: Vec<Value> = Vec::new();
        // positional args fill slots by their positional index (skipping
        // slots already claimed by a named arg), php-style
        let mut used: Vec<bool> = vec![false; params.len()];
        for (i, v) in argv.iter().enumerate() {
            if let Some(name) = names.get(i).and_then(|n| n.as_ref()) {
                if let Some(slot) = params.iter().position(|p| p == name) {
                    out[slot] = Some(v.clone());
                    used[slot] = true;
                } else {
                    extra.push(v.clone());
                }
            }
        }
        let mut pos = 0usize;
        for (i, v) in argv.iter().enumerate() {
            if names.get(i).and_then(|n| n.as_ref()).is_none() {
                while pos < used.len() && used[pos] {
                    pos += 1;
                }
                if pos < out.len() {
                    out[pos] = Some(v.clone());
                    used[pos] = true;
                    pos += 1;
                } else {
                    extra.push(v.clone());
                }
            }
        }
        out.into_iter()
            .enumerate()
            .map(|(i, s)| {
                s.or_else(|| defaults.get(i).cloned().flatten())
                    .unwrap_or(Value::Null)
            })
            .chain(extra)
            .collect()
    }

    /// Expand `...$arr` spread arguments at a call site. Named labels
    /// repeat per expanded element (spread args are positional in php —
    /// a named label after a spread just follows the expanded positions).
    fn expand_spread(
        &self,
        argv: &[Value],
        spread: &[bool],
        names: &[Option<String>],
    ) -> (Vec<Value>, Vec<Option<String>>) {
        if spread.iter().all(|s| !s) {
            return (argv.to_vec(), names.to_vec());
        }
        let mut out = Vec::new();
        let mut out_names = Vec::new();
        for (i, v) in argv.iter().enumerate() {
            let label = names.get(i).cloned().flatten();
            if spread.get(i).copied().unwrap_or(false) {
                match v {
                    Value::Array(a) => {
                        for (_, x) in a.iter() {
                            out.push(x.clone());
                            out_names.push(None);
                        }
                    }
                    _ => {
                        out.push(v.clone());
                        out_names.push(label);
                    }
                }
            } else {
                out.push(v.clone());
                out_names.push(label);
            }
        }
        (out, out_names)
    }

    fn invoke_callback(&mut self, cb: &Callable, argv: &[Value]) -> Result<Value, Value> {
        match cb {
            Callable::Direct(v) => match v {
                Value::Closure(cl) => self.invoke_closure(cl, argv),
                Value::Object(_) => self.call_method(v, "__invoke", argv),
                Value::Str(name) => {
                    let name = String::from_utf8_lossy(&name.bytes).into_owned();
                    match self.functions.get(&name).cloned() {
                        Some(f) => self.invoke_with_class(&f, argv, None),
                        None => Ok(self.call(&name, argv)),
                    }
                }
                _ => Ok(Value::Null),
            },
            Callable::Method(class, method, this) => match this {
                Some(o) => self.call_method(o, method, argv),
                None => {
                    let target = self.resolve_class_word(class);
                    match self.find_method(&target, method) {
                        Some(f) => self.invoke_with_class(&f, argv, Some(target)),
                        None => Ok(Value::Null),
                    }
                }
            },
        }
    }

    fn call_callback(&mut self, cb: &Value, argv: &[Value]) -> Result<Value, Value> {
        // builtin invoking a user callback: record an [internal function]
        // trace frame (php traces show the callback under [internal function])
        let fname = match cb {
            Value::Str(name) => String::from_utf8_lossy(&name.bytes).into_owned(),
            Value::Closure(_) => "{closure}".to_string(),
            _ => String::new(),
        };
        let r = self.call_callback_inner(cb, argv);
        if r.is_ok() {
            return r;
        }
        // on throw, keep the frame only long enough to rebuild the trace:
        // the exception was constructed BEFORE this frame was pushed, so
        // prepend it into the captured trace
        if let Value::Object(o) = r.as_ref().err().unwrap() {
            let mut props = o.props.borrow_mut();
            if let Some(Value::Array(t)) = props.get_mut(&php_vm::Key::Str(PhpStr::new(b"trace".to_vec()))) {
                let mut frame = PhpArray::new();
                frame.insert(php_vm::Key::Str(PhpStr::new(b"file".to_vec())), Value::Str(PhpStr::new(b"[internal function]".to_vec())));
                frame.insert(php_vm::Key::Str(PhpStr::new(b"line".to_vec())), Value::Int(0));
                frame.insert(php_vm::Key::Str(PhpStr::new(b"function".to_vec())), Value::Str(PhpStr::new(fname.as_bytes().to_vec())));
                frame.insert(php_vm::Key::Str(PhpStr::new(b"args".to_vec())), Value::Array(PhpArray::packed(argv.to_vec())));
                let mut items: Vec<Value> = t.iter().map(|(_, v)| v.clone()).collect();
                items.insert(0, Value::Array(Rc::new(frame)));
                *t = PhpArray::packed(items);
            }
        }
        r
    }

    fn call_callback_inner(&mut self, cb: &Value, argv: &[Value]) -> Result<Value, Value> {
        if let Value::Closure(cl) = cb {
            return self.invoke_closure(cl, argv);
        }
        // every other callable form goes through resolve_callable
        // ("fn", "Cls::m", [obj, "m"], [Class, "m"], __invoke objects)
        match self.resolve_callable(Some(cb)) {
            Some(Callable::Direct(v)) => match &v {
                Value::Object(_) => self.call_method(&v, "__invoke", argv),
                Value::Closure(cl) => self.invoke_closure(cl, argv),
                Value::Str(name) => {
                    let name = String::from_utf8_lossy(&name.bytes).into_owned();
                    match self.functions.get(&name).cloned() {
                        Some(f) => self.invoke_frame(&f, argv, None, None, false),
                        None => Ok(Value::Null),
                    }
                }
                _ => Ok(Value::Null),
            },
            Some(Callable::Method(class, method, this)) => match this {
                Some(o) => self.call_method(&o, &method, argv),
                None => {
                    let target = self.resolve_class_word(&class);
                    match self.find_method(&target, &method) {
                        Some(f) => self.invoke_frame(&f, argv, Some(target), None, false),
                        None => Ok(Value::Null),
                    }
                }
            },
            None => Ok(Value::Null),
        }
    }

    /// Run a call-shaped op using the recursive machinery (self.cvs set up).
    fn run_call_op(&mut self, op: &crate::Op, tmps: &mut Vec<Value>) -> Value {
        match op.kind {
            crate::OpKind::DoFcalls => {
                let callee_val = self.load(op.op1.as_ref().unwrap(), tmps);
                if let Value::Closure(cl) = &callee_val {
                    let f = self.closures.get(&cl.id).map(|(f, _)| f.clone());
                    let (argv, settle) = match &f {
                        Some(f) => self.lift_ref_args(f, op, tmps),
                        None => (
                            op.args.iter().map(|o| self.load(o, tmps)).collect(),
                            Vec::new(),
                        ),
                    };
                    let mut argv = argv;
                    let v = self.invoke_closure(cl, &argv).unwrap_or(Value::Null);
                    if let Some(f) = &f {
                        self.settle_ref_args(f, op, &settle, tmps, &mut argv);
                    }
                    return v;
                }
                let name = String::from_utf8_lossy(&to_string(&callee_val)).into_owned();
                match self.functions.get(&name).cloned() {
                    Some(func) if func.is_generator => {
                        let argv: Vec<Value> = op.args.iter().map(|o| self.load(o, tmps)).collect();
                        self.start_generator(&func, &argv)
                    }
                    Some(func) => {
                        let (mut argv, settle) = self.lift_ref_args(&func, op, tmps);
                        let v = self.invoke_with_class(&func, &argv, None).unwrap_or(Value::Null);
                        self.settle_ref_args(&func, op, &settle, tmps, &mut argv);
                        v
                    }
                    None => {
                        let argv: Vec<Value> = op.args.iter().map(|o| self.load(o, tmps)).collect();
                        self.call(&name, &argv)
                    }
                }
            }
            crate::OpKind::MethodCall => {
                let obj = self.load(op.op1.as_ref().unwrap(), tmps);
                let mname = String::from_utf8_lossy(&to_string(&self.load(op.op2.as_ref().unwrap(), tmps))).into_owned();
                let cls = match &obj {
                    Value::Object(o) => o.class.to_string(),
                    _ => String::new(),
                };
                let f = if cls.is_empty() { None } else { self.find_method(&cls, &mname) };
                let (argv, settle) = match &f {
                    Some(f) => self.lift_ref_args(f, op, tmps),
                    None => (
                        op.args.iter().map(|o| self.load(o, tmps)).collect(),
                        Vec::new(),
                    ),
                };
                let mut argv = argv;
                let v = self.call_method(&obj, &mname, &argv).unwrap_or(Value::Null);
                if let Some(f) = &f {
                    self.settle_ref_args(f, op, &settle, tmps, &mut argv);
                }
                v
            }
            crate::OpKind::StaticCallOp => {
                let word = String::from_utf8_lossy(&to_string(&self.load(op.op1.as_ref().unwrap(), tmps))).into_owned();
                let mname = String::from_utf8_lossy(&to_string(&self.load(op.op2.as_ref().unwrap(), tmps))).into_owned();
                let target = self.resolve_class_word(&word);
                match self.find_method(&target, &mname) {
                    Some(f) => {
                        let (mut argv, settle) = self.lift_ref_args(&f, op, tmps);
                        let v = self.invoke_with_class(&f, &argv, Some(target)).unwrap_or(Value::Null);
                        self.settle_ref_args(&f, op, &settle, tmps, &mut argv);
                        v
                    }
                    None => Value::Null,
                }
            }
            crate::OpKind::New => {
                let cname = String::from_utf8_lossy(&to_string(&self.load(op.op1.as_ref().unwrap(), tmps))).into_owned();
                let ctor = self.find_method(&cname, "__construct");
                let (argv, settle) = match &ctor {
                    Some(f) => self.lift_ref_args(f, op, tmps),
                    None => (
                        op.args.iter().map(|o| self.load(o, tmps)).collect(),
                        Vec::new(),
                    ),
                };
                let mut argv = argv;
                let v = self.construct(&cname, &argv).unwrap_or(Value::Null);
                if let Some(f) = &ctor {
                    self.settle_ref_args(f, op, &settle, tmps, &mut argv);
                }
                v
            }
            crate::OpKind::Inc => {
                let path = self.load(op.op1.as_ref().unwrap(), tmps);
                let flag = match op.op2.as_ref() {
                    Some(crate::Operand::Const(Value::Int(i))) => *i,
                    _ => 0,
                };
                self.do_include(&path, flag as u8, tmps)
            }
            _ => Value::Null,
        }
    }

    /// Start a generator: build the frame (params bound), register it.
    fn start_generator(&mut self, func: &crate::Function, argv: &[Value]) -> Value {
        let mut frame = vec![Value::Null; func.ops.cv_names.len()];
        for (i, p) in func.params.iter().enumerate() {
            if let Some(slot) = func.ops.cv_names.iter().position(|n| n == p) {
                if func.variadic_idx == Some(i) {
                    let rest: Vec<Value> = argv.iter().skip(i).cloned().collect();
                    frame[slot] = Value::Array(PhpArray::packed(rest));
                    continue;
                }
                let raw = argv
                    .get(i)
                    .cloned()
                    .or_else(|| func.defaults.get(i).cloned().flatten().map(|d| self.resolve_const_default(&d)))
                    .unwrap_or(Value::Null);
                frame[slot] = self
                    .coerce_arg(&raw, func.types.get(i).unwrap_or(&None))
                    .unwrap_or(raw);
            }
        }
        let id = self.next_gen_id;
        self.next_gen_id += 1;
        self.gens.insert(
            id,
            GenFrame {
                ops: func.ops.ops.clone(),
                pc: 0,
                cvs: frame,
                tmps: Vec::new(),
                cv_names: func.ops.cv_names.clone(),
                class_ctx: None,
                ret: None,
                from: None,
                from_pos: 0,
            },
        );
        Value::Generator(Rc::new(RefCell::new(php_vm::GeneratorState { done: false, id: 0, key_counter: 0 })))
            .with_gen_id(id)
    }

    /// Advance a generator by one step.
    fn gen_step(&mut self, generator: &Value) -> GenStep {
        let id = generator.gen_id();
        let Some(frame) = self.gens.get_mut(&id) else {
            return GenStep::Returned(Value::Null);
        };
        // resuming inside `yield from`
        let from_src = frame.from.clone();
        let resume_pc = frame.pc;
        if let Some(srcv) = from_src {
            return self.gen_yield_from(id, &srcv, resume_pc.saturating_sub(1));
        }
        // run the frame's ops until YieldOp / Return / throw
        let mut pc = frame.pc;
        let ops = frame.ops.clone();
        let mut cvs = std::mem::take(&mut frame.cvs);
        let mut tmps = std::mem::take(&mut frame.tmps);
        loop {
            let Some(op) = ops.get(pc) else {
                break;
            };
            match op.kind {
                crate::OpKind::YieldOp => {
                    // key=Bool(true) marks `yield from $src`
                    let k0 = self.gload(op.op2.as_ref().unwrap(), &cvs, &tmps);
                    if matches!(k0, Value::Bool(true)) {
                        let srcv = self.gload(op.op1.as_ref().unwrap(), &cvs, &tmps);
                        let frame = self.gens.get_mut(&id).unwrap();
                        frame.cvs = cvs;
                        frame.tmps = tmps;
                        frame.from = Some(srcv.clone());
                        return self.gen_yield_from(id, &srcv, pc);
                    }
                    let v = self.gload(op.op1.as_ref().unwrap(), &cvs, &tmps);
                    let mut k = k0;
                    // keyless yield: sequential integer keys
                    if let Value::Generator(g) = generator {
                        if matches!(k, Value::Null) {
                            let c = g.borrow().key_counter;
                            g.borrow_mut().key_counter += 1;
                            k = Value::Int(c);
                        }
                    }
                    let frame = self.gens.get_mut(&id).unwrap();
                    frame.pc = pc + 1;
                    frame.cvs = cvs;
                    frame.tmps = tmps;
                    return GenStep::Yielded(k, v);
                }
                crate::OpKind::Return => {
                    let v = self.gload(op.op1.as_ref().unwrap(), &cvs, &tmps);
                    let frame = self.gens.get_mut(&id).unwrap();
                    frame.pc = ops.len();
                    frame.cvs = cvs;
                    frame.tmps = tmps;
                    frame.ret = Some(v.clone());
                    if let Value::Generator(g) = generator {
                        g.borrow_mut().done = true;
                    }
                    return GenStep::Returned(v);
                }
                crate::OpKind::Echo => {
                    let v = self.gload(op.op1.as_ref().unwrap(), &cvs, &tmps);
                    self.echo(&v);
                    pc += 1;
                }
                crate::OpKind::Jmp => pc = op.jump.unwrap(),
                crate::OpKind::JmpZEx => {
                    let v = self.gload(op.op1.as_ref().unwrap(), &cvs, &tmps);
                    if v.is_falsy() {
                        pc = op.jump.unwrap();
                    } else {
                        pc += 1;
                    }
                }
                crate::OpKind::JmpNz | crate::OpKind::JmpNzEx => {
                    let v = self.gload(op.op1.as_ref().unwrap(), &cvs, &tmps);
                    if !v.is_falsy() {
                        pc = op.jump.unwrap();
                    } else {
                        pc += 1;
                    }
                }
                crate::OpKind::Assign => {
                    let v = self.gload(op.op2.as_ref().unwrap(), &cvs, &tmps);
                    self.gstore(&op.op1, v.clone(), &mut cvs, &mut tmps);
                    self.gstore(&op.result, v, &mut cvs, &mut tmps);
                    pc += 1;
                }
                crate::OpKind::AddArrayElement => {
                    // result holds the array under construction
                    let mut arr = self.gload(op.result.as_ref().unwrap(), &cvs, &tmps);
                    let val = self.gload(op.op1.as_ref().unwrap(), &cvs, &tmps);
                    let key = op.op2.as_ref().map(|o| self.gload(o, &cvs, &tmps));
                    if let Value::Array(a) = &mut arr {
                        let a = Rc::make_mut(a);
                        match key {
                            Some(k) => a.insert(crate::value_key(&k), val),
                            None => a.push(val),
                        }
                    }
                    self.gstore(&op.result, arr, &mut cvs, &mut tmps);
                    pc += 1;
                }
                crate::OpKind::AssignDimDeep => {
                    let val = self.gload(op.op2.as_ref().unwrap(), &cvs, &tmps);
                    let root = self.gload(op.op1.as_ref().unwrap(), &cvs, &tmps);
                    if let Value::Object(_) = &root {
                        let k0 = op
                            .args
                            .first()
                            .map(|o| self.gload(o, &cvs, &tmps))
                            .unwrap_or(Value::Null);
                        let _ = self.call_method(&root, "offsetSet", &[k0, val]);
                        pc += 1;
                        continue;
                    }
                    let mut resolved: Vec<Value> = Vec::with_capacity(op.args.len());
                    let mut cur = root.clone();
                    for o in &op.args {
                        let k = self.gload(o, &cvs, &tmps);
                        let k = if matches!(k, Value::Null) {
                            match &cur {
                                Value::Array(a) => Value::Int(a.next_index()),
                                _ => Value::Int(0),
                            }
                        } else {
                            k
                        };
                        match &cur {
                            Value::Array(a) => {
                                let key = crate::value_key(&k);
                                cur = a.get(&key).cloned().unwrap_or(Value::Null);
                            }
                            _ => cur = Value::Null,
                        }
                        resolved.push(k);
                    }
                    let new_root = self.deep_dim_write(root, &resolved, val);
                    self.gstore(&op.op1, new_root, &mut cvs, &mut tmps);
                    pc += 1;
                }
                crate::OpKind::StoreVar => {
                    let name = String::from_utf8_lossy(&to_string(&self.gload(op.op1.as_ref().unwrap(), &cvs, &tmps))).into_owned();
                    let v = self.gload(op.op2.as_ref().unwrap(), &cvs, &tmps);
                    match self.current_cv_names.iter().position(|n| *n == name) {
                        Some(i) => self.gstore(&Some(crate::Operand::Cvs(i as u32)), v, &mut cvs, &mut tmps),
                        None => {
                            self.current_cv_names.push(name.clone());
                            cvs.push(v);
                        }
                    }
                    pc += 1;
                }
                crate::OpKind::AssignDim => {
                    let key = self.gload(op.op2.as_ref().unwrap(), &cvs, &tmps);
                    let val = self.gload(op.result.as_ref().unwrap(), &cvs, &tmps);
                    let mut arr = self.gload(op.op1.as_ref().unwrap(), &cvs, &tmps);
                    if let Value::Array(a) = &mut arr {
                        let a = Rc::make_mut(a);
                        match key {
                            Value::Null => a.push(val),
                            k => a.insert(crate::value_key(&k), val),
                        }
                    }
                    self.gstore(&op.op1, arr, &mut cvs, &mut tmps);
                    pc += 1;
                }
                crate::OpKind::AssignProp => {
                    let obj = self.gload(op.op1.as_ref().unwrap(), &cvs, &tmps);
                    let name = self.gload(op.op2.as_ref().unwrap(), &cvs, &tmps);
                    let val = self.gload(op.result.as_ref().unwrap(), &cvs, &tmps);
                    if let Value::Object(o) = &obj {
                        o.props.borrow_mut().insert(crate::value_key(&name), val);
                    }
                    pc += 1;
                }
                crate::OpKind::StaticInit => {
                    let id = match op.op2.as_ref() {
                        Some(crate::Operand::Const(Value::Int(i))) => *i as u64,
                        _ => 0,
                    };
                    if !self.statics.contains_key(&id) {
                        let init = op
                            .args
                            .first()
                            .map(|o| self.gload(o, &cvs, &tmps))
                            .unwrap_or(Value::Null);
                        self.statics.insert(id, init);
                    }
                    let v = self.statics.get(&id).cloned().unwrap_or(Value::Null);
                    self.gstore(&op.op1, v, &mut cvs, &mut tmps);
                    pc += 1;
                }
                crate::OpKind::DoFcalls | crate::OpKind::MethodCall | crate::OpKind::StaticCallOp | crate::OpKind::New | crate::OpKind::Inc => {
                    // calls inside a generator body run through the recursive
                    // machinery with this frame's cvs swapped in
                    let saved_cvs = std::mem::replace(&mut self.cvs, cvs);
                    let saved_statics = std::mem::take(&mut self.static_cvs);
                    let saved_globals = std::mem::take(&mut self.global_cvs);
                    let saved_names = std::mem::replace(
                        &mut self.current_cv_names,
                        self.gens.get(&id).map(|f| f.cv_names.clone()).unwrap_or_default(),
                    );
                    let saved_class = self.current_class.clone();
                    let v = self.run_call_op(op, &mut tmps);
                    self.current_class = saved_class;
                    self.current_cv_names = saved_names;
                    self.global_cvs = saved_globals;
                    self.static_cvs = saved_statics;
                    cvs = std::mem::replace(&mut self.cvs, saved_cvs);
                    if let Some(res) = &op.result {
                        self.gstore(&Some(res.clone()), v, &mut cvs, &mut tmps);
                    }
                    pc += 1;
                }
                kind => {
                    let a = op.op1.as_ref().map(|o| self.gload(o, &cvs, &tmps));
                    let b = op.op2.as_ref().map(|o| self.gload(o, &cvs, &tmps));
                    let v = self.execute(kind, a, b);
                    if let Some(res) = &op.result {
                        self.gstore(&Some(res.clone()), v, &mut cvs, &mut tmps);
                    }
                    pc += 1;
                }
            }
        }
        let frame = self.gens.get_mut(&id).unwrap();
        frame.cvs = cvs;
        frame.tmps = tmps;
        frame.pc = ops.len();
        if let Value::Generator(g) = generator {
            g.borrow_mut().done = true;
        }
        GenStep::Returned(Value::Null)
    }

    /// Yield-from driver: pulls one element from the source per step.
    /// When the source is exhausted, continues the generator body past the
    /// yield-from op.
    fn gen_yield_from(&mut self, id: u64, srcv: &Value, yield_pc: usize) -> GenStep {
        loop {
            match srcv {
                Value::Generator(_) => match self.gen_step(srcv) {
                    GenStep::Yielded(k, v) => return GenStep::Yielded(k, v),
                    GenStep::Returned(_) | GenStep::Threw(_) => break,
                },
                Value::Array(arr) => {
                    // position tracked via the frame's from cursor: store in gens
                    let pos = self
                        .gens
                        .get(&id)
                        .and_then(|f| f.from_pos())
                        .unwrap_or(0);
                    let items: Vec<_> = arr.iter().collect();
                    if (pos as usize) < items.len() {
                        let (k, v) = items[pos as usize].clone();
                        if let Some(f) = self.gens.get_mut(&id) {
                            f.set_from_pos(pos + 1);
                        }
                        return GenStep::Yielded(
                            match k {
                                php_vm::Key::Int(i) => Value::Int(i),
                                php_vm::Key::Str(s) => Value::Str(s),
                            },
                            v.clone(),
                        );
                    }
                    break;
                }
                _ => break,
            }
        }
        // source exhausted: resume the body after the yield-from
        let frame = self.gens.get_mut(&id).unwrap();
        frame.from = None;
        frame.pc = yield_pc + 1;
        // continue executing this frame (recursive tail step)
        let generator = self.gen_value_of(id);
        self.gen_step(&generator)
    }

    fn gen_value_of(&self, id: u64) -> Value {
        // reconstruct a Generator handle for id
        Value::Generator(Rc::new(RefCell::new(php_vm::GeneratorState {
            done: false,
            id,
            key_counter: 0,
        })))
    }

    fn gload(&mut self, o: &crate::Operand, cvs: &[Value], tmps: &[Value]) -> Value {
        match o {
            crate::Operand::Const(v) => v.clone(),
            crate::Operand::Cvs(i) => cvs[*i as usize].deref_clone(),
            crate::Operand::Tmp(i) => tmps.get(*i as usize).cloned().unwrap_or(Value::Null).deref_clone(),
            crate::Operand::Lit(_) => Value::Null,
        }
    }

    fn gstore(
        &mut self,
        o: &Option<crate::Operand>,
        v: Value,
        cvs: &mut [Value],
        tmps: &mut Vec<Value>,
    ) {
        match o {
            Some(crate::Operand::Cvs(i)) => {
                let slot = &mut cvs[*i as usize];
                if let Value::Ref(cell) = slot {
                    *cell.borrow_mut() = v;
                } else {
                    *slot = v;
                }
            }
            Some(crate::Operand::Tmp(i)) => {
                if tmps.len() <= *i as usize {
                    tmps.resize(*i as usize + 1, Value::Null);
                }
                tmps[*i as usize] = v;
            }
            _ => {}
        }
    }

    /// Coerce an argument to its declared parameter type.
    /// `strict`: no numeric-string conversion — exact types only.
    fn coerce_arg_strict(&self, v: &Value, t: &Option<crate::ParamType>, strict: bool) -> Result<Value, String> {
        if strict {
            use crate::ParamType::*;
            return match t {
                None => Ok(v.clone()),
                Some(Int) => match v {
                    Value::Int(_) => Ok(v.clone()),
                    _ => Err("must be of type int".into()),
                },
                Some(Float) => match v {
                    Value::Int(i) => Ok(Value::Float(*i as f64)),
                    Value::Float(_) => Ok(v.clone()),
                    _ => Err("must be of type float".into()),
                },
                Some(String) => match v {
                    Value::Str(_) => Ok(v.clone()),
                    _ => Err("must be of type string".into()),
                },
                Some(Bool) => match v {
                    Value::Bool(_) => Ok(v.clone()),
                    _ => Err("must be of type bool".into()),
                },
                Some(Named(_)) => Ok(v.clone()),
            };
        }
        self.coerce_arg(v, t)
    }

    /// Coerce an argument to its declared parameter type (weak mode).
    fn coerce_arg(&self, v: &Value, t: &Option<crate::ParamType>) -> Result<Value, String> {
        use crate::ParamType::*;
        match t {
            None => Ok(v.clone()),
            Some(Int) => match v {
                Value::Int(_) => Ok(v.clone()),
                Value::Float(f) => Ok(Value::Int(*f as i64)),
                Value::Str(s) => match php_vm::num_str(&s.bytes) {
                    Some(php_vm::Num::Int(i)) => Ok(Value::Int(i)),
                    Some(php_vm::Num::Float(f)) => Ok(Value::Int(f as i64)),
                    _ => Err("must be of type int".into()),
                },
                Value::Bool(b) => Ok(Value::Int(*b as i64)),
                _ => Err("must be of type int".into()),
            },
            Some(Float) => match v {
                Value::Int(i) => Ok(Value::Float(*i as f64)),
                Value::Float(_) => Ok(v.clone()),
                Value::Str(s) => match php_vm::num_str(&s.bytes) {
                    Some(n) => Ok(Value::Float(match n {
                        php_vm::Num::Int(i) => i as f64,
                        php_vm::Num::Float(f) => f,
                    })),
                    _ => Err("must be of type float".into()),
                },
                Value::Bool(b) => Ok(Value::Float(*b as i64 as f64)),
                _ => Err("must be of type float".into()),
            },
            Some(String) => match v {
                Value::Str(_) => Ok(v.clone()),
                Value::Null => Ok(Value::Str(PhpStr::new(Vec::new()))),
                Value::Int(_) | Value::Float(_) | Value::Bool(_) => {
                    Ok(Value::Str(PhpStr::new(to_string(v))))
                }
                _ => Err("must be of type string".into()),
            },
            Some(Bool) => Ok(Value::Bool(!v.is_falsy())),
            Some(Named(_)) => Ok(v.clone()),
        }
    }

    fn fname_of(&self, func: &crate::Function) -> Vec<u8> {
        // functions don't carry their name; use the first param or empty —
        // the error message detail is refined when names land on Function
        let _ = func;
        Vec::new()
    }

    fn error_value(&self, msg: &str) -> Value {
        let mut props = PhpArray::new();
        props.insert(
            php_vm::Key::Str(PhpStr::new(b"message".to_vec())),
            Value::Str(PhpStr::new(msg.as_bytes().to_vec())),
        );
        Value::Object(Rc::new(ObjRef {
            class: Rc::from("Error"),
            handle: 0,
            props: RefCell::new(props),
        }))
    }

    fn type_error(&self, msg: &str) -> Value {
        // TypeError object
        let mut props = PhpArray::new();
        props.insert(
            php_vm::Key::Str(PhpStr::new(b"message".to_vec())),
            Value::Str(PhpStr::new(msg.as_bytes().to_vec())),
        );
        Value::Object(Rc::new(ObjRef {
            class: Rc::from("TypeError"),
            handle: 0,
            props: RefCell::new(props),
        }))
    }

    fn value_error(&self, msg: &str) -> Value {
        let mut props = PhpArray::new();
        props.insert(
            php_vm::Key::Str(PhpStr::new(b"message".to_vec())),
            Value::Str(PhpStr::new(msg.as_bytes().to_vec())),
        );
        Value::Object(Rc::new(ObjRef {
            class: Rc::from("ValueError"),
            handle: 0,
            props: RefCell::new(props),
        }))
    }

    /// Raise a user notice/warning (trigger_error) or internal warning.
    /// raise_error naming the builtin that caused it (fopen etc.) — the
    /// handler's thrown exceptions get that frame in their trace.
    fn raise_error_from(&mut self, origin: &str, level: i64, msg: &str) {
        self.call_stack.push((
            "[internal function]".to_string(),
            self.current_line,
            format!("{origin}()"),
            Vec::new(),
        ));
        self.raise_error(level, msg);
        self.call_stack.pop();
    }

    fn raise_error(&mut self, level: i64, msg: &str) {
        // a user error handler still fires under `@` (PHP 8 sets
        // error_reporting to 0 and calls the handler); handled errors skip
        // the default output. With no handler, `@` suppresses everything.
        if let Some(h) = self.error_handlers.last().cloned() {
            let argv = vec![
                Value::Int(level),
                Value::Str(PhpStr::new(msg.as_bytes().to_vec())),
                Value::Str(PhpStr::new(self.entry_file.as_bytes().to_vec())),
                Value::Int(self.current_line as i64),
            ];
            match self.call_callback(&h, &argv) {
                // handler threw — the error becomes that exception (thrown
                // at the builtin's call site via the builtin_error channel)
                Err(ex) => {
                    if self.builtin_error.is_none() {
                        self.builtin_error = Some(ex);
                    }
                    return;
                }
                // zend: only an explicit `false` return falls through to the
                // default handler; any other value (incl. null/void) suppresses
                Ok(Value::Bool(false)) => {}
                Ok(_) => return,
            }
        }
        if self.silence_depth > 0 {
            return;
        }
        // error_reporting(): masked levels produce no default output
        if self.error_reporting_level & level == 0 {
            return;
        }
        let kind = match level {
            2 => "Warning",
            8 => "Notice",
            512 => "Warning",
            1024 => "Notice",
            8192 => "Deprecated",
            _ => "Warning",
        };
        let out = format!(
            "\n{kind}: {msg} in {file} on line {line}\n",
            file = self.entry_file,
            line = self.current_line
        );
        match self.ob_stack.last_mut() {
            Some((buf, _)) => buf.extend_from_slice(out.as_bytes()),
            None => self.output.extend_from_slice(out.as_bytes()),
        }
    }

    /// Emit a PHP-format warning into the output stream.
    fn warn(&mut self, msg: &str) {
        // `@` suppresses diagnostics entirely
        if self.silence_depth > 0 {
            return;
        }
        // PHP interleaves warnings with output; match the reference format
        let msg = format!("\nWarning: {msg} in {file} on line {line}\n", file = self.entry_file, line = self.current_line);
        match self.ob_stack.last_mut() {
            Some((buf, _)) => buf.extend_from_slice(msg.as_bytes()),
            None => self.output.extend_from_slice(msg.as_bytes()),
        }
    }

    /// Convert a value to its string form, invoking __toString on objects.
    fn stringify(&mut self, v: &Value) -> Vec<u8> {
        if let Value::Object(o) = v {
            let class = o.class.to_string();
            if self.find_method(&class, "__toString").is_some() {
                if let Ok(s) = self.call_method(v, "__toString", &[]) {
                    return to_string(&s);
                }
            }
            // internal classes with a __toString surface
            if is_reflection_class(&class) {
                if let Ok(s) = self.call_method(v, "__toString", &[]) {
                    return to_string(&s);
                }
            }
            if class == "Generator" {
                return b"Generator".to_vec();
            }
            return b"Object".to_vec();
        }
        to_string(v)
    }

    /// Closure::bind(closure, newThis, scope) — rebind $this.
    fn closure_bind(&mut self, argv: &[Value]) -> Value {
        if let Some(Value::Closure(cl)) = argv.first() {
            let bound_this = argv.get(1).cloned().unwrap_or(Value::Null);
            let id = cl.id;
            let new_cl = Rc::new(php_vm::ClosureVal {
                id,
                bound: RefCell::new(cl.bound.borrow().clone()),
            });
            self.closure_this.insert(id, bound_this);
            if let Some(Value::Str(scope)) = argv.get(2) {
                self.closure_scope
                    .insert(id, String::from_utf8_lossy(&scope.bytes).into_owned());
            }
            return Value::Closure(new_cl);
        }
        Value::Null
    }

    /// ArrayObject/ArrayIterator method surface (storage in "storage").
    /// Build a Reflection* object value carrying props. Internal objects share
    /// the next handle without consuming it (matches PHP's var_dump numbering).
    fn reflection_obj(&mut self, class: &str, props: Vec<(&[u8], Value)>) -> Value {
        // internalized type objects (ReflectionNamedType) share the next
        // handle without consuming it (zend internals aren't stored objects)
        let internalized = class == "ReflectionNamedType";
        if !internalized {
            self.next_obj_handle += 1;
        }
        let mut p = PhpArray::new();
        for (k, v) in props {
            p.insert(php_vm::Key::Str(PhpStr::new(k.to_vec())), v);
        }
        let handle = if internalized { self.next_obj_handle + 1 } else { self.next_obj_handle };
        Value::Object(Rc::new(ObjRef {
            class: Rc::from(class),
            handle,
            props: RefCell::new(p),
        }))
    }

    /// Vec of ReflectionAttribute objects from compiled (name, args) attrs.
    fn reflection_attributes(
        &mut self,
        attrs: &[(String, Vec<(Option<String>, Value)>)],
    ) -> Value {
        let mut out = PhpArray::new();
        for (name, args) in attrs {
            // args → array (named keys become string keys, positional = ints)
            let mut arg_arr = PhpArray::new();
            for (label, v) in args {
                match label {
                    Some(n) => {
                        arg_arr.insert(php_vm::Key::Str(PhpStr::new(n.as_bytes().to_vec())), v.clone());
                    }
                    None => arg_arr.push(v.clone()),
                }
            }
            out.push(self.reflection_obj(
                "ReflectionAttribute",
                vec![
                    (b"name", Value::Str(PhpStr::new(name.as_bytes().to_vec()))),
                    (b"args", Value::Array(Rc::new(arg_arr))),
                ],
            ));
        }
        Value::Array(Rc::new(out))
    }

    fn prop_of<'a>(&self, obj: &'a Value, key: &[u8]) -> Option<Value> {
        if let Value::Object(o) = obj {
            o.props
                .borrow()
                .get(&php_vm::Key::Str(PhpStr::new(key.to_vec())))
                .cloned()
        } else {
            None
        }
    }

    /// Reflection API method surface.
    fn reflection_method(&mut self, obj: &Value, method: &str, argv: &[Value]) -> Option<Value> {
        let class = match obj {
            Value::Object(o) => o.class.to_string(),
            _ => return None,
        };
        let str_of = |v: &Value| -> String { String::from_utf8_lossy(&to_string(v)).into_owned() };
        match class.as_str() {
            "ReflectionClass" | "ReflectionObject" => {
                let target = self.prop_of(obj, b"target")?;
                let tname = str_of(&target);
                let def = self.classes.get(&tname).cloned();
                match method {
                    "getName" => Some(Value::Str(PhpStr::new(tname.into_bytes()))),
                    "hasMethod" => {
                        let m = str_of(argv.first()?);
                        Some(Value::Bool(self.find_method(&tname, &m).is_some()))
                    }
                    "hasProperty" => {
                        let p = str_of(argv.first()?);
                        Some(Value::Bool(
                            self.class_chain_of(&tname)
                                .iter()
                                .any(|d| d.props.iter().any(|(n, ..)| n == &p)),
                        ))
                    }
                    "hasConstant" => {
                        let c = str_of(argv.first()?);
                        let via_chain = self
                            .class_chain_of(&tname)
                            .iter()
                            .any(|d| d.consts.contains_key(&c));
                        Some(Value::Bool(via_chain))
                    }
                    "getMethod" => {
                        let m = str_of(argv.first()?);
                        if self.find_method(&tname, &m).is_some() {
                            Some(self.reflection_obj(
                                "ReflectionMethod",
                                vec![(b"class", target.clone()), (b"name", Value::Str(PhpStr::new(m.into_bytes())))],
                            ))
                        } else {
                            Some(Value::Null)
                        }
                    }
                    "getProperty" => {
                        let p = str_of(argv.first()?);
                        let exists = self
                            .class_chain_of(&tname)
                            .iter()
                            .any(|d| d.props.iter().any(|(n, ..)| n == &p));
                        if !exists {
                            self.builtin_error = Some(
                                self.reflection_exception(&format!("Property {tname}::${p} does not exist")),
                            );
                            return Some(Value::Null);
                        }
                        Some(self.reflection_obj(
                            "ReflectionProperty",
                            vec![(b"class", target.clone()), (b"name", Value::Str(PhpStr::new(p.into_bytes())))],
                        ))
                    }
                    "getConstants" => {
                        // child constants win; parent order fills the rest
                        let mut out = PhpArray::new();
                        for d in self.class_chain_of(&tname).iter().rev() {
                            for (k, v) in &d.consts {
                                let key = php_vm::Key::Str(PhpStr::new(k.as_bytes().to_vec()));
                                if out.get(&key).is_none() {
                                    out.insert(key, v.clone());
                                }
                            }
                        }
                        Some(Value::Array(Rc::new(out)))
                    }
                    "getProperties" | "getMethods" => {
                        let mut out = PhpArray::new();
                        // the reflected class's own members come first
                        let mut chain = self.class_chain_of(&tname);
                        chain.reverse();
                        if method == "getProperties" {
                            for d in &chain {
                                for (n, ..) in &d.props {
                                    out.push(self.reflection_obj(
                                        "ReflectionProperty",
                                        vec![(b"class", target.clone()), (b"name", Value::Str(PhpStr::new(n.as_bytes().to_vec())))],
                                    ));
                                }
                            }
                        } else {
                            for d in &chain {
                                for (n, _) in &d.methods {
                                    out.push(self.reflection_obj(
                                        "ReflectionMethod",
                                        vec![(b"class", target.clone()), (b"name", Value::Str(PhpStr::new(n.as_bytes().to_vec())))],
                                    ));
                                }
                            }
                        }
                        Some(Value::Array(Rc::new(out)))
                    }
                    "newInstance" => {
                        // (re)construct; ctor exceptions propagate
                        match self.construct(&tname, argv) {
                            Ok(v) => Some(v),
                            Err(e) => {
                                self.builtin_error = Some(e);
                                Some(Value::Null)
                            }
                        }
                    }
                    "isInstantiable" => Some(Value::Bool(def
                        .map(|d| {
                            d.methods.get("__construct").map(|c| c.visibility != 2).unwrap_or(true)
                        })
                        .unwrap_or(false))),
                    "getParentClass" => match def.as_ref().and_then(|d| d.extends.clone()) {
                        Some(p) => Some(self.reflection_obj("ReflectionClass", vec![(b"target", Value::Str(PhpStr::new(p.into_bytes())))])),
                        None => Some(Value::Bool(false)),
                    },
                    "getAttributes" => {
                        // class-level attributes → ReflectionAttribute objects
                        let attrs = self
                            .classes
                            .get(&tname)
                            .map(|d| d.attrs.clone())
                            .unwrap_or_default();
                        Some(self.reflection_attributes(&attrs))
                    }
                    "__toString" => Some(Value::Str(PhpStr::new(tname.into_bytes()))),
                    _ => None,
                }
            }
            "ReflectionMethod" | "ReflectionFunction" => {
                let cname_v = self.prop_of(obj, b"class");
                let mname = str_of(&self.prop_of(obj, b"name")?);
                let func = if class == "ReflectionMethod" {
                    let cname = str_of(&cname_v.clone()?);
                    self.find_method(&cname, &mname)
                } else {
                    match self.functions.get(&mname).cloned() {
                        Some(f) => Some(f),
                        None => {
                            // builtin signatures (total params, required):
                            // verified against php 8.5 reflection
                            let (nparams, required) = match mname.as_str() {
                                "strlen" | "strrev" | "ucfirst" | "lcfirst"
                                | "strtolower" | "strtoupper" | "array_keys" | "array_values"
                                | "abs" | "intval" | "strval" | "floatval" => (1, 1),
                                "strpos" | "substr" => (3, 2),
                                "max" | "min" | "implode" => (2, 1),
                                "count" => (2, 1),
                                "str_repeat" => (2, 2),
                                "number_format" => (4, 1),
                                "str_replace" => (4, 3),
                                "sprintf" => (2, 1),
                                "round" => (3, 1),
                                _ => (0, 0),
                            };
                            let mut defaults = vec![None; nparams];
                            for d in defaults.iter_mut().skip(required) {
                                *d = Some(Value::Null);
                            }
                            Some(crate::Function {
                                name: mname.clone(),
                                file: self.entry_file.clone(),
                                ret_by_ref: false,
                                ops: crate::OpArray::new(),
                                params: vec!["arg".to_string(); nparams],
                                types: vec![None; nparams],
                                defaults,
                                by_ref: vec![false; nparams],
                                is_generator: false,
                                strict_types: false,
                                return_type: None,
                                visibility: 0,
                                is_static: false,
                                variadic_idx: None,
                                attrs: Vec::new(),
                            })
                        }
                    }
                }?;
                match method {
                    "getName" => Some(Value::Str(PhpStr::new(mname.into_bytes()))),
                    "isPublic" => Some(Value::Bool(func.visibility == 0)),
                    "isPrivate" => Some(Value::Bool(func.visibility == 2)),
                    "isProtected" => Some(Value::Bool(func.visibility == 1)),
                    "isStatic" => Some(Value::Bool(func.is_static)),
                    "getNumberOfParameters" => Some(Value::Int(func.params.len() as i64)),
                    "getNumberOfRequiredParameters" => Some(Value::Int(
                        func.defaults
                            .iter()
                            .take_while(|d| d.is_none())
                            .count() as i64,
                    )),
                    "getParameters" => {
                        let mut out = PhpArray::new();
                        for (i, p) in func.params.iter().enumerate() {
                            let ty = func
                                .types
                                .get(i)
                                .and_then(|t| t.as_ref())
                                .map(|t| type_name(t).to_string());
                            out.push(self.reflection_obj(
                                "ReflectionParameter",
                                vec![
                                    (b"class", cname_v.clone().unwrap_or(Value::Null)),
                                    (b"function", Value::Str(PhpStr::new(mname.as_bytes().to_vec()))),
                                    (b"name", Value::Str(PhpStr::new(p.as_bytes().to_vec()))),
                                    (
                                        b"type",
                                        ty.map(|t| Value::Str(PhpStr::new(t.into_bytes())))
                                            .unwrap_or(Value::Null),
                                    ),
                                    (
                                        b"default",
                                        func.defaults.get(i).cloned().flatten().unwrap_or(Value::Null),
                                    ),
                                ],
                            ));
                        }
                        Some(Value::Array(Rc::new(out)))
                    }
                    "getReturnType" => match &func.return_type {
                        Some(t) => Some(self.reflection_obj(
                            "ReflectionNamedType",
                            vec![(b"name", Value::Str(PhpStr::new(type_name(t).as_bytes().to_vec())))],
                        )),
                        None => Some(Value::Null),
                    },
                    "invoke" => {
                        // method: invoke(obj, ...args); static: obj may be null.
                        // Exceptions propagate via the builtin_error channel.
                        if class == "ReflectionMethod" {
                            let this = argv.first().cloned()?;
                            let rest: Vec<Value> = argv.iter().skip(1).cloned().collect();
                            let result = if matches!(this, Value::Null) {
                                let cname = str_of(&self.prop_of(obj, b"class")?);
                                match self.find_method(&cname, &mname) {
                                    Some(f) => match self.invoke_with_class(&f, &rest, Some(cname)) {
                                        Ok(v) => v,
                                        Err(e) => {
                                            self.builtin_error = Some(e);
                                            Value::Null
                                        }
                                    },
                                    None => Value::Null,
                                }
                            } else {
                                match self.call_method(&this, &mname, &rest) {
                                    Ok(v) => v,
                                    Err(e) => {
                                        self.builtin_error = Some(e);
                                        Value::Null
                                    }
                                }
                            };
                            Some(result)
                        } else {
                            match self.functions.get(&mname).cloned() {
                                Some(f) => {
                                    match self.invoke_with_class_and_this(&f, argv, None, None) {
                                        Ok(v) => Some(v),
                                        Err(e) => {
                                            self.builtin_error = Some(e);
                                            Some(Value::Null)
                                        }
                                    }
                                }
                                None => Some(self.call(&mname, argv)),
                            }
                        }
                    }
                    "getAttributes" => Some(self.reflection_attributes(&func.attrs)),
                    "__toString" => Some(Value::Str(PhpStr::new(mname.into_bytes()))),
                    _ => None,
                }
            }
            "ReflectionParameter" => {
                let name = str_of(&self.prop_of(obj, b"name")?);
                let ty = self.prop_of(obj, b"type")?;
                let default = self.prop_of(obj, b"default")?;
                match method {
                    "getName" => Some(Value::Str(PhpStr::new(name.into_bytes()))),
                    "getType" => {
                        if matches!(ty, Value::Null) {
                            Some(Value::Null)
                        } else {
                            let tn = str_of(&ty);
                            Some(self.reflection_obj(
                                "ReflectionNamedType",
                                vec![(b"name", Value::Str(PhpStr::new(tn.into_bytes())))],
                            ))
                        }
                    }
                    "isDefaultValueAvailable" => Some(Value::Bool(!matches!(default, Value::Null))),
                    "getDefaultValue" => Some(default),
                    "hasType" => Some(Value::Bool(!matches!(ty, Value::Null))),
                    "__toString" => Some(Value::Str(PhpStr::new(name.into_bytes()))),
                    _ => None,
                }
            }
            "ReflectionNamedType" => {
                let name = str_of(&self.prop_of(obj, b"name")?);
                match method {
                    "__toString" => Some(Value::Str(PhpStr::new(name.into_bytes()))),
                    "getName" => Some(Value::Str(PhpStr::new(name.into_bytes()))),
                    "allowsNull" => Some(Value::Bool(false)),
                    "isBuiltin" => Some(Value::Bool(matches!(
                        name.as_str(),
                        "int" | "float" | "string" | "bool" | "array" | "callable" | "iterable" | "mixed" | "void" | "null" | "false" | "true"
                    ))),
                    _ => None,
                }
            }
            "ReflectionAttribute" => {
                let name = str_of(&self.prop_of(obj, b"name")?);
                let args = self.prop_of(obj, b"args")?;
                match method {
                    "getName" => Some(Value::Str(PhpStr::new(name.into_bytes()))),
                    "getArguments" => Some(args),
                    "__toString" => Some(Value::Str(PhpStr::new(name.into_bytes()))),
                    _ => None,
                }
            }
            "ReflectionProperty" => {
                let cname = str_of(&self.prop_of(obj, b"class")?);
                let pname = str_of(&self.prop_of(obj, b"name")?);
                match method {
                    "getName" => Some(Value::Str(PhpStr::new(pname.clone().into_bytes()))),
                    "isPublic" | "isPrivate" | "isProtected" => {
                        let vis = self
                            .class_chain_of(&cname)
                            .iter()
                            .find_map(|d| d.props.iter().find(|(n, ..)| n == &pname).map(|(_, _, _, _, v, _)| *v))
                            .unwrap_or(0);
                        Some(Value::Bool(
                            (method == "isPublic" && vis == 0)
                                || (method == "isPrivate" && vis == 2)
                                || (method == "isProtected" && vis == 1),
                        ))
                    }
                    "getValue" => {
                        // declared/dynamic props read from storage; __get is
                        // only the fallback for missing ones (like FetchPropR)
                        let o = argv.first().cloned()?;
                        let key = php_vm::Key::Str(PhpStr::new(pname.clone().into_bytes()));
                        if let Value::Object(reflected) = &o {
                            if let Some(v) = reflected.props.borrow().get(&key).cloned() {
                                return Some(v);
                            }
                        }
                        match self.call_method(&o, "__get", &[Value::Str(PhpStr::new(pname.into_bytes()))]) {
                            Ok(v) => Some(v),
                            Err(_) => None,
                        }
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// WeakMap methods: offset* API plus Iterator (current/key/next/valid)
    /// and Countable. Entries are [key, value] rows in the "storage" prop.
    /// shortcut: strong object refs — entries do NOT vanish when the key
    /// object is destroyed (no weak references in the Rc value model).
    fn weakmap_method(&mut self, obj: &Value, method: &str, argv: &[Value]) -> Option<Value> {
        let storage = |o: &Value| -> Option<Rc<PhpArray>> {
            if let Value::Object(o) = o {
                if let Some(Value::Array(a)) =
                    o.props.borrow().get(&php_vm::Key::Str(PhpStr::new(b"storage".to_vec())))
                {
                    return Some(a.clone());
                }
            }
            None
        };
        let set_storage = |o: &Value, a: Rc<PhpArray>| {
            if let Value::Object(o) = o {
                o.props
                    .borrow_mut()
                    .insert(php_vm::Key::Str(PhpStr::new(b"storage".to_vec())), Value::Array(a));
            }
        };
        // find the row index whose key object is identical (Rc ptr eq)
        let find_row = |a: &PhpArray, k: &Value| -> Option<usize> {
            if let Value::Object(ko) = k {
                for (i, (_, row)) in a.iter().enumerate() {
                    if let Value::Array(r) = row {
                        if let Some(Value::Object(ro)) = r
                            .get(&php_vm::Key::Str(PhpStr::new(b"key".to_vec())))
                        {
                            if Rc::ptr_eq(ko, ro) {
                                return Some(i);
                            }
                        }
                    }
                }
            }
            None
        };
        let row_for = |k: &Value, v: &Value| -> Value {
            let mut row = PhpArray::new();
            row.insert(php_vm::Key::Str(PhpStr::new(b"key".to_vec())), k.clone());
            row.insert(php_vm::Key::Str(PhpStr::new(b"value".to_vec())), v.clone());
            Value::Array(Rc::new(row))
        };
        let key_obj = argv.first();
        match method {
            "count" => storage(obj).map(|a| Value::Int(a.len() as i64)),
            "offsetExists" => storage(obj)
                .zip(key_obj)
                .map(|(a, k)| Value::Bool(find_row(&a, k).is_some())),
            "offsetGet" => {
                let (a, k) = (storage(obj)?, key_obj?);
                match find_row(&a, k) {
                    Some(i) => {
                        let row = a.iter().nth(i).map(|(_, v)| v.clone());
                        if let Some(Value::Array(r)) = row {
                            return Some(
                                r.get(&php_vm::Key::Str(PhpStr::new(b"value".to_vec())))
                                    .cloned()
                                    .unwrap_or(Value::Null),
                            );
                        }
                        Some(Value::Null)
                    }
                    // shortcut: missing key returns null instead of the
                    // reference's Error — isset() needs a null here and the
                    // FetchDimR path has no isset context
                    None => Some(Value::Null),
                }
            }
            "offsetSet" => {
                let (a, k) = (storage(obj)?, key_obj?);
                let val = argv.get(1).cloned().unwrap_or(Value::Null);
                if matches!(k, Value::Null) {
                    return Some(runtime_error("Error", "Cannot append to WeakMap"));
                }
                if !matches!(k, Value::Object(_)) {
                    return Some(runtime_error("TypeError", "WeakMap key must be an object"));
                }
                let mut a2 = (*a).clone();
                match find_row(&a, k) {
                    Some(i) => {
                        // replace the row at its existing key
                        let rk = a.iter().nth(i).map(|(k, _)| k.clone());
                        if let Some(rk) = rk {
                            a2.insert(rk, row_for(k, &val));
                        }
                    }
                    None => a2.push(row_for(k, &val)),
                }
                set_storage(obj, Rc::new(a2));
                Some(Value::Null)
            }
            "offsetUnset" => {
                let (a, k) = (storage(obj)?, key_obj?);
                let mut a2 = (*a).clone();
                if let Some(i) = find_row(&a, k) {
                    let rk = a.iter().nth(i).map(|(k, _)| k.clone());
                    if let Some(rk) = rk {
                        a2.unset(&rk);
                    }
                    set_storage(obj, Rc::new(a2));
                }
                Some(Value::Null)
            }
            // Iterator: position tracked per object (same scheme as SPL)
            "valid" => {
                let it = obj_iter_ensure(obj);
                storage(obj).map(|a| Value::Bool((*it.position.borrow() as usize) < a.len()))
            }
            "current" => {
                let it = obj_iter_ensure(obj);
                let a = storage(obj)?;
                let pos = *it.position.borrow() as usize;
                let row = a.iter().map(|(_, v)| v.clone()).nth(pos);
                match row {
                    Some(Value::Array(r)) => Some(
                        r.get(&php_vm::Key::Str(PhpStr::new(b"value".to_vec())))
                            .cloned()
                            .unwrap_or(Value::Null),
                    ),
                    _ => Some(Value::Null),
                }
            }
            "key" => {
                let it = obj_iter_ensure(obj);
                let a = storage(obj)?;
                let pos = *it.position.borrow() as usize;
                let row = a.iter().map(|(_, v)| v.clone()).nth(pos);
                match row {
                    Some(Value::Array(r)) => Some(
                        r.get(&php_vm::Key::Str(PhpStr::new(b"key".to_vec())))
                            .cloned()
                            .unwrap_or(Value::Null),
                    ),
                    _ => Some(Value::Null),
                }
            }
            "next" => {
                let it = obj_iter_ensure(obj);
                *it.position.borrow_mut() += 1;
                Some(Value::Null)
            }
            "rewind" => {
                let it = obj_iter_ensure(obj);
                *it.position.borrow_mut() = 0;
                Some(Value::Null)
            }
            _ => None,
        }
    }

    fn spl_array_method(&mut self, obj: &Value, method: &str, argv: &[Value]) -> Option<Value> {
        let storage = |o: &Value| -> Option<Rc<PhpArray>> {
            if let Value::Object(o) = o {
                if let Some(Value::Array(a)) =
                    o.props.borrow().get(&php_vm::Key::Str(PhpStr::new(b"storage".to_vec())))
                {
                    return Some(a.clone());
                }
            }
            None
        };
        let set_storage = |o: &Value, a: Rc<PhpArray>| {
            if let Value::Object(o) = o {
                o.props
                    .borrow_mut()
                    .insert(php_vm::Key::Str(PhpStr::new(b"storage".to_vec())), Value::Array(a));
            }
        };
        let key = argv.first().map(|v| crate::value_key(v));
        match method {
            "count" | "sizeof" => storage(obj).map(|a| Value::Int(a.len() as i64)),
            "offsetExists" | "__isset" => storage(obj)
                .zip(key)
                .map(|(a, k)| Value::Bool(a.get(&k).is_some())),
            "offsetGet" | "__get" => storage(obj)
                .zip(key)
                .map(|(a, k)| a.get(&k).cloned().unwrap_or(Value::Null)),
            "offsetSet" | "__set" => {
                if let (Some(a), Some(k)) = (storage(obj), key) {
                    let mut a2 = (*a).clone();
                    a2.insert(k, argv.get(1).cloned().unwrap_or(Value::Null));
                    set_storage(obj, Rc::new(a2));
                    Some(Value::Null)
                } else {
                    Some(Value::Null)
                }
            }
            "offsetUnset" | "__unset" => {
                if let (Some(a), Some(k)) = (storage(obj), key) {
                    let mut a2 = (*a).clone();
                    a2.unset(&k);
                    set_storage(obj, Rc::new(a2));
                    Some(Value::Null)
                } else {
                    Some(Value::Null)
                }
            }
            "getArrayCopy" => storage(obj).map(|a| Value::Array(a)),
            "append" => storage(obj).map(|a| {
                let mut a2 = (*a).clone();
                a2.push(argv.first().cloned().unwrap_or(Value::Null));
                set_storage(obj, Rc::new(a2));
                Value::Null
            }),
            "asort" | "ksort" | "uasort" | "sort" => storage(obj).map(|a| {
                let mut a2 = (*a).clone();
                match method {
                    "asort" | "uasort" | "sort" => {
                        // stable sort by value
                        let mut items: Vec<(php_vm::Key, Value)> =
                            a2.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                        if method == "uasort" {
                            if let Some(cb) = argv.first().cloned() {
                                items.sort_by(|x, y| {
                                    let r = self
                                        .call_callback(&cb, &[x.1.clone(), y.1.clone()])
                                        .unwrap_or(Value::Int(0));
                                    to_num(&r).as_i64().cmp(&0)
                                });
                            }
                        } else {
                            items.sort_by(|x, y| compare(&x.1, &y.1, true).cmp(&0));
                        }
                        a2 = PhpArray::new();
                        for (k, v) in items {
                            a2.insert(k, v);
                        }
                    }
                    "ksort" => {
                        let mut items: Vec<(php_vm::Key, Value)> =
                            a2.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                        items.sort_by(|x, y| match (&x.0, &y.0) {
                            (php_vm::Key::Int(a), php_vm::Key::Int(b)) => a.cmp(b),
                            (php_vm::Key::Str(a), php_vm::Key::Str(b)) => a.bytes.cmp(&b.bytes),
                            (php_vm::Key::Int(_), _) => std::cmp::Ordering::Less,
                            _ => std::cmp::Ordering::Greater,
                        });
                        a2 = PhpArray::new();
                        for (k, v) in items {
                            a2.insert(k, v);
                        }
                    }
                    _ => {}
                }
                set_storage(obj, Rc::new(a2.clone()));
                Value::Bool(true)
            }),
            // iterator protocol (rewind/valid/current/key/next below)
            "valid" => {
                let it = obj_iter_ensure(obj);
                storage(obj).map(|a| Value::Bool((*it.position.borrow() as usize) < a.len()))
            }
            "current" => {
                let it = obj_iter_ensure(obj);
                // out-of-range is a defined result (null), not "unsupported"
                Some(storage(obj).and_then(|a| {
                    let pos = *it.position.borrow() as usize;
                    let items: Vec<Value> = a.iter().map(|(_, v)| v.clone()).collect();
                    items.into_iter().nth(pos)
                }).unwrap_or(Value::Null))
            }
            "key" => {
                let it = obj_iter_ensure(obj);
                storage(obj).and_then(|a| {
                    let pos = *it.position.borrow() as usize;
                    let items: Vec<Value> = a
                        .iter()
                        .map(|(k, _)| match k {
                            php_vm::Key::Int(i) => Value::Int(i),
                            php_vm::Key::Str(s) => Value::Str(s.clone()),
                        })
                        .collect();
                    items.into_iter().nth(pos)
                })
            }
            "rewind" => {
                let it = obj_iter_ensure(obj);
                *it.position.borrow_mut() = 0;
                Some(Value::Null)
            }
            "next" => {
                let it = obj_iter_ensure(obj);
                *it.position.borrow_mut() += 1;
                Some(Value::Null)
            }
            _ => None,
        }
    }

    fn echo(&mut self, v: &Value) {
        let s = self.stringify(v);
        match self.ob_stack.last_mut() {
            Some((buf, _)) => buf.extend(s),
            None => self.output.extend(s),
        }
    }
}

// ---------------------------------------------------------------------------
// runtime helpers (zend_operators.c semantics)
// ---------------------------------------------------------------------------

pub enum NumVal {
    Int(i64),
    Float(f64),
}

impl NumVal {
    pub fn as_f64(&self) -> f64 {
        match self {
            NumVal::Int(i) => *i as f64,
            NumVal::Float(f) => *f,
        }
    }

    pub fn as_i64(&self) -> i64 {
        match self {
            NumVal::Int(i) => *i,
            NumVal::Float(f) => *f as i64,
        }
    }
}

/// Count format conversions (excluding %%).
fn count_conversions(fmt: &[u8]) -> usize {
    let mut n = 0;
    let mut i = 0;
    while i < fmt.len() {
        if fmt[i] == b'%' {
            if i + 1 < fmt.len() && fmt[i + 1] == b'%' {
                i += 2;
                continue;
            }
            // skip to the conversion char
            let mut j = i + 1;
            while j < fmt.len() && !fmt[j].is_ascii_alphanumeric() && fmt[j] != b'%' {
                j += 1;
            }
            if j < fmt.len() {
                n += 1;
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    n
}

/// sprintf/printf with %s %d %f %.Nf %x %o %b %% %'c patterns (subset).
fn php_sprintf(fmt: &[u8], args: &[Value]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut ai = 0usize;
    let mut i = 0usize;
    while i < fmt.len() {
        if fmt[i] != b'%' {
            out.push(fmt[i]);
            i += 1;
            continue;
        }
        if i + 1 < fmt.len() && fmt[i + 1] == b'%' {
            out.push(b'%');
            i += 2;
            continue;
        }
        // parse: % [0-' ']width? (.prec)? conv
        let mut j = i + 1;
        let mut pad_char = b' ';
        let mut left_align = false;
        if j < fmt.len() && fmt[j] == b'-' {
            left_align = true;
            j += 1;
        }
        // %'c — custom pad character
        if j < fmt.len() && fmt[j] == b'\'' {
            if j + 1 < fmt.len() {
                pad_char = fmt[j + 1];
                j += 2;
            }
        }
        if j < fmt.len() && fmt[j] == b'0' {
            pad_char = b'0';
            j += 1;
        }
        let mut width = 0usize;
        while j < fmt.len() && fmt[j].is_ascii_digit() {
            width = width * 10 + (fmt[j] - b'0') as usize;
            j += 1;
        }
        let mut prec: Option<usize> = None;
        if j < fmt.len() && fmt[j] == b'.' {
            j += 1;
            let mut p = 0usize;
            while j < fmt.len() && fmt[j].is_ascii_digit() {
                p = p * 10 + (fmt[j] - b'0') as usize;
                j += 1;
            }
            prec = Some(p);
        }
        if j >= fmt.len() {
            break;
        }
        let conv = fmt[j];
        j += 1;
        let arg = args.get(ai).cloned().unwrap_or(Value::Null);
        ai += 1;
        let mut piece: Vec<u8> = match conv {
            b'd' => to_num(&arg).as_i64().to_string().into_bytes(),
            b'u' => (to_num(&arg).as_i64().max(0) as u64).to_string().into_bytes(),
            b'f' => {
                let p = prec.unwrap_or(6);
                format!("{:.*}", p, to_num(&arg).as_f64()).into_bytes()
            }
            b's' => {
                let mut s = to_string(&arg);
                if let Some(p) = prec {
                    s.truncate(p);
                }
                s
            }
            b'x' => format!("{:x}", to_num(&arg).as_i64() as u64).into_bytes(),
            b'X' => format!("{:X}", to_num(&arg).as_i64() as u64).into_bytes(),
            b'o' => format!("{:o}", to_num(&arg).as_i64() as u64).into_bytes(),
            b'b' => format!("{:b}", to_num(&arg).as_i64() as u64).into_bytes(),
            b'e' => format!("{:e}", to_num(&arg).as_f64()).into_bytes(),
            _ => vec![conv],
        };
        // width padding
        if piece.len() < width {
            let pad = width - piece.len();
            if left_align {
                piece.extend(std::iter::repeat(pad_char).take(pad));
            } else {
                let mut padded = vec![pad_char; pad];
                padded.extend_from_slice(&piece);
                piece = padded;
            }
        }
        out.extend_from_slice(&piece);
        i = j;
    }
    out
}

/// If the value is an internal error-signal object, return it for throwing.
/// Count matches of a compiled pattern in `s` (replacement count for
/// preg_replace's `&$count`).
fn count_matches(re: &regex::Regex, s: &str) -> i64 {
    re.find_iter(s).count() as i64
}

/// Build a typed exception value for builtins to signal runtime errors.
fn runtime_error(class: &str, msg: &str) -> Value {
    let mut props = PhpArray::new();
    props.insert(
        php_vm::Key::Str(PhpStr::new(b"message".to_vec())),
        Value::Str(PhpStr::new(msg.as_bytes().to_vec())),
    );
    Value::Object(Rc::new(ObjRef {
        class: Rc::from(class),
        handle: 0,
        props: RefCell::new(props),
    }))
}

/// The Reflection classes are engine-internal: userland classes sharing the
/// name prefix must not be treated as them.
fn is_reflection_class(class: &str) -> bool {
    matches!(
        class,
        "ReflectionClass"
            | "ReflectionObject"
            | "ReflectionMethod"
            | "ReflectionFunction"
            | "ReflectionParameter"
            | "ReflectionNamedType"
            | "ReflectionProperty"
            | "ReflectionAttribute"
            | "ReflectionException"
    )
}

/// Compact argument rendering for stack traces (php trace_arg style).
fn trace_arg(v: &Value) -> String {
    match v {
        Value::Int(i) => i.to_string(),
        Value::Float(f) => format!("{f}"),
        Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        Value::Null => "null".to_string(),
        Value::Str(s) => format!("'{}'", String::from_utf8_lossy(&s.bytes)),
        Value::Array(_) => "Array".to_string(),
        Value::Object(o) => format!("Object({})", o.class),
        _ => "null".to_string(),
    }
}

fn is_runtime_error_value(v: &Value) -> Option<Value> {    match v {
        Value::Object(o)
            if matches!(
                o.class.to_string().as_str(),
                "ArgumentCountError" | "ValueError" | "TypeError" | "Error"
                    | "DivisionByZeroError" | "AssertionError"
            ) =>
        {
            Some(v.clone())
        }
        _ => None,
    }
}

fn str_replace_bytes(from: &[u8], to: &[u8], s: &[u8], limit: i64) -> Vec<u8> {
    if from.is_empty() {
        return s.to_vec();
    }
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    let mut n = 0i64;
    while i < s.len() {
        if (limit < 0 || n < limit) && i + from.len() <= s.len() && &s[i..i + from.len()] == from {
            out.extend_from_slice(to);
            i += from.len();
            n += 1;
        } else {
            out.push(s[i]);
            i += 1;
        }
    }
    out
}

/// json_encode (subset: scalars, arrays, objects as {}).
fn json_encode(v: &Value) -> Vec<u8> {
    match v {
        Value::Null => b"null".to_vec(),
        Value::Bool(true) => b"true".to_vec(),
        Value::Bool(false) => b"false".to_vec(),
        Value::Int(i) => i.to_string().into_bytes(),
        Value::Float(f) => {
            // serialize_precision=-1: shortest round-trip representation
            if *f == f.trunc() && f.abs() < 1e15 {
                format!("{}", f).into_bytes()
            } else {
                format!("{}", f).into_bytes()
            }
        }
        Value::Str(s) => {
            let mut out = vec![b'"'];
            for &b in &s.bytes {
                match b {
                    b'"' => out.extend_from_slice(b"\\\""),
                    b'\\' => out.extend_from_slice(b"\\\\"),
                    b'\n' => out.extend_from_slice(b"\\n"),
                    b'\r' => out.extend_from_slice(b"\\r"),
                    b'\t' => out.extend_from_slice(b"\\t"),
                    0x20..=0x7e => out.push(b),
                    _ => out.extend_from_slice(&format!("\\u{:04x}", b).into_bytes()),
                }
            }
            out.push(b'"');
            out
        }
        Value::Array(arr) => {
            // sequential int keys -> [] else {}
            let seq = arr
                .iter()
                .enumerate()
                .all(|(i, (k, _))| matches!(k, php_vm::Key::Int(n) if n == i as i64));
            let mut out = Vec::new();
            if seq {
                out.push(b'[');
                for (i, (_, v)) in arr.iter().enumerate() {
                    if i > 0 {
                        out.push(b',');
                    }
                    out.extend_from_slice(&json_encode(v));
                }
                out.push(b']');
            } else {
                out.push(b'{');
                for (i, (k, v)) in arr.iter().enumerate() {
                    if i > 0 {
                        out.push(b',');
                    }
                    match k {
                        php_vm::Key::Int(n) => {
                            out.extend_from_slice(&json_encode(&Value::Str(PhpStr::new(
                                n.to_string().into_bytes(),
                            ))))
                        }
                        php_vm::Key::Str(s) => {
                            out.extend_from_slice(&json_encode(&Value::Str(s.clone())))
                        }
                    }
                    out.push(b':');
                    out.extend_from_slice(&json_encode(v));
                }
                out.push(b'}');
            }
            out
        }
        Value::Object(o) => {
            let mut out = b"{".to_vec();
            for (i, (k, v)) in o.props.borrow().iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                match k {
                    php_vm::Key::Int(n) => out.extend_from_slice(&json_encode(&Value::Str(
                        PhpStr::new(n.to_string().into_bytes()),
                    ))),
                    php_vm::Key::Str(s) => {
                        out.extend_from_slice(&json_encode(&Value::Str(s.clone())))
                    }
                }
                out.push(b':');
                out.extend_from_slice(&json_encode(v));
            }
            out.push(b'}');
            out
        }
        Value::Closure(_) | Value::Generator(_) | Value::Ref(_) | Value::EnumCase(_) => b"null".to_vec(),
    }
}

/// Minimal JSON parser for json_decode.
struct JsonParser<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> JsonParser<'a> {
    fn ws(&mut self) {
        while matches!(self.b.get(self.i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    fn value(&mut self, assoc: bool) -> Option<Value> {
        match self.b.get(self.i)? {
            b'n' => self.lit(b"null", Value::Null),
            b't' => self.lit(b"true", Value::Bool(true)),
            b'f' => self.lit(b"false", Value::Bool(false)),
            b'"' => self.string().map(|s| Value::Str(PhpStr::new(s))),
            b'[' => self.array(assoc),
            b'{' => self.object(assoc),
            _ => self.number(),
        }
    }

    fn lit(&mut self, word: &[u8], v: Value) -> Option<Value> {
        if self.b[self.i..].starts_with(word) {
            self.i += word.len();
            Some(v)
        } else {
            None
        }
    }

    fn string(&mut self) -> Option<Vec<u8>> {
        if self.b.get(self.i) != Some(&b'"') {
            return None;
        }
        self.i += 1;
        let mut out = Vec::new();
        while let Some(&c) = self.b.get(self.i) {
            self.i += 1;
            match c {
                b'"' => return Some(out),
                b'\\' => {
                    let e = *self.b.get(self.i)?;
                    self.i += 1;
                    match e {
                        b'"' => out.push(b'"'),
                        b'\\' => out.push(b'\\'),
                        b'/' => out.push(b'/'),
                        b'b' => out.push(0x08),
                        b'f' => out.push(0x0c),
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'u' => {
                            let hex = self.b.get(self.i..self.i + 4)?;
                            self.i += 4;
                            let cp = u32::from_str_radix(&String::from_utf8_lossy(hex), 16).ok()?;
                            // handle surrogate pairs
                            let cp = if (0xd800..0xdc00).contains(&cp) {
                                if self.b.get(self.i) == Some(&b'\\')
                                    && self.b.get(self.i + 1) == Some(&b'u')
                                {
                                    let hex2 = self.b.get(self.i + 2..self.i + 6)?;
                                    self.i += 6;
                                    let lo =
                                        u32::from_str_radix(&String::from_utf8_lossy(hex2), 16)
                                            .ok()?;
                                    0x10000 + ((cp - 0xd800) << 10) + (lo - 0xdc00)
                                } else {
                                    0xfffd
                                }
                            } else {
                                cp
                            };
                            let mut buf = [0u8; 4];
                            if let Some(ch) = char::from_u32(cp) {
                                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                            }
                        }
                        _ => return None,
                    }
                }
                c => out.push(c),
            }
        }
        None
    }

    fn number(&mut self) -> Option<Value> {
        let start = self.i;
        if matches!(self.b.get(self.i), Some(b'-')) {
            self.i += 1;
        }
        let mut is_float = false;
        while let Some(&c) = self.b.get(self.i) {
            match c {
                b'0'..=b'9' => self.i += 1,
                b'.' | b'e' | b'E' | b'+' | b'-' => {
                    is_float = true;
                    self.i += 1;
                }
                _ => break,
            }
        }
        if self.i == start {
            return None;
        }
        let text = &self.b[start..self.i];
        if is_float || text.contains(&b'e') || text.contains(&b'E') {
            Some(Value::Float(
                std::str::from_utf8(text).ok()?.parse::<f64>().ok()?,
            ))
        } else {
            match std::str::from_utf8(text).ok()?.parse::<i64>() {
                Ok(v) => Some(Value::Int(v)),
                Err(_) => Some(Value::Float(
                    std::str::from_utf8(text).ok()?.parse::<f64>().ok()?,
                )),
            }
        }
    }

    fn array(&mut self, assoc: bool) -> Option<Value> {
        self.i += 1; // [
        let mut out = PhpArray::new();
        self.ws();
        if self.b.get(self.i) == Some(&b']') {
            self.i += 1;
            return Some(Value::Array(Rc::new(out)));
        }
        loop {
            self.ws();
            let v = self.value(assoc)?;
            out.push(v);
            self.ws();
            match self.b.get(self.i)? {
                b',' => self.i += 1,
                b']' => {
                    self.i += 1;
                    return Some(Value::Array(Rc::new(out)));
                }
                _ => return None,
            }
        }
    }

    fn object(&mut self, assoc: bool) -> Option<Value> {
        self.i += 1; // {
        self.ws();
        let mut props = PhpArray::new();
        if self.b.get(self.i) == Some(&b'}') {
            self.i += 1;
            return Some(if assoc {
                Value::Array(Rc::new(props))
            } else {
                Value::Object(Rc::new(ObjRef {
                    class: Rc::from("stdClass"),
                    handle: 0,
                    props: RefCell::new(props),
                }))
            });
        }
        loop {
            self.ws();
            let k = self.string()?;
            self.ws();
            if self.b.get(self.i) != Some(&b':') {
                return None;
            }
            self.i += 1;
            self.ws();
            let v = self.value(assoc)?;
            if assoc {
                props.insert(php_vm::Key::Str(PhpStr::new(k)), v);
            } else {
                props.insert(php_vm::Key::Str(PhpStr::new(k)), v);
            }
            self.ws();
            match self.b.get(self.i)? {
                b',' => self.i += 1,
                b'}' => {
                    self.i += 1;
                    return Some(if assoc {
                        Value::Array(Rc::new(props))
                    } else {
                        Value::Object(Rc::new(ObjRef {
                            class: Rc::from("stdClass"),
                            handle: 0,
                            props: RefCell::new(props),
                        }))
                    });
                }
                _ => return None,
            }
        }
    }
}

/// Find a declared property's (type, get-vis, set-vis, defining class) by
/// walking the class chain. Visibility is checked against the DEFINING
/// class's scope, per zend's property_info->ce.
fn find_prop_meta(
    class: &str,
    def: &crate::ClassDef,
    prop: &str,
    interp: &Interp,
) -> Option<(Option<crate::ParamType>, u8, u8, String)> {
    for (name, _, _, ty, vis, set_vis) in &def.props {
        if name == prop {
            return Some((ty.clone(), *vis, *set_vis, class.to_string()));
        }
    }
    match &def.extends {
        Some(p) => interp.classes.get(p).and_then(|d| find_prop_meta(p, d, prop, interp)),
        None => None,
    }
}

fn dummy_def() -> crate::ClassDef {
    crate::ClassDef {
        name: String::new(),
        extends: None,
        interfaces: Vec::new(),
        methods: Default::default(),
        props: Vec::new(),
        consts: Default::default(),
        attrs: Vec::new(),
    }
}

fn type_name(t: &crate::ParamType) -> &'static str {
    use crate::ParamType::*;
    match t {
        Int => "int",
        Float => "float",
        String => "string",
        Bool => "bool",
        Named(_) => "class",
    }
}

fn get_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Int(_) => "int",
        Value::Float(_) => "float",
        Value::Str(_) => "string",
        Value::Array(_) => "array",
        _ => "object",
    }
}

fn type_matches(v: &Value, t: &crate::ParamType) -> bool {
    use crate::ParamType::*;
    match t {
        Int => matches!(v, Value::Int(_)),
        Float => matches!(v, Value::Float(_) | Value::Int(_)),
        String => matches!(v, Value::Str(_)),
        Bool => matches!(v, Value::Bool(_)),
        Named(_) => true,
    }
}

/// days since 1970-01-01 from a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// civil date from days since epoch.
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// (sec, min, hour, month, day, year, weekday[0=Sun], yday[0-based]) for a
/// timestamp, in UTC (our server timezone).
fn php_localtime(ts: i64) -> (i64, i64, i64, i64, i64, i64) {
    let days = ts.div_euclid(86400);
    let secs = ts.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    (secs % 60, (secs / 60) % 60, secs / 3600, m, d, y)
}

fn php_weekday(ts: i64) -> i64 {
    // 1970-01-01 was a Thursday (4)
    (ts.div_euclid(86400) + 4).rem_euclid(7)
}

fn php_mktime(h: i64, m: i64, s: i64, mon: i64, d: i64, y: i64) -> i64 {
    let y = if y < 70 { y + 2000 } else if y < 100 { y + 1900 } else { y };
    days_from_civil(y, mon, d) * 86400 + h * 3600 + m * 60 + s
}

/// date()/gmdate() format (subset of the common specifiers).
fn php_date(fmt: &[u8], ts: i64, _utc: bool) -> Vec<u8> {
    let (s, mi, h, mon, d, y) = php_localtime(ts);
    let wd = php_weekday(ts);
    let yday = days_from_civil(y, mon, d) - days_from_civil(y, 1, 1);
    const MONTHS: [&[u8]; 12] = [
        b"January", b"February", b"March", b"April", b"May", b"June",
        b"July", b"August", b"September", b"October", b"November", b"December",
    ];
    const DAYS: [&[u8]; 7] = [
        b"Sunday", b"Monday", b"Tuesday", b"Wednesday", b"Thursday", b"Friday", b"Saturday",
    ];
    let mut out = Vec::new();
    let mut i = 0;
    while i < fmt.len() {
        let spec = fmt[i];
        i += 1;
        if spec == b'\\' {
            // escaped literal character
            if i < fmt.len() {
                out.push(fmt[i]);
                i += 1;
            }
            continue;
        }
        let piece: Vec<u8> = match spec {
            // non-alphanumeric characters are literals
            c if !c.is_ascii_alphabetic() => vec![c],
            b'S' => {
                // English ordinal suffix
                let suffix = match (d % 100, d % 10) {
                    (11..=13, _) => "th",
                    (_, 1) => "st",
                    (_, 2) => "nd",
                    (_, 3) => "rd",
                    _ => "th",
                };
                suffix.as_bytes().to_vec()
            }
            b'Y' => format!("{y:04}").into_bytes(),
            b'y' => format!("{:02}", y % 100).into_bytes(),
            b'm' => format!("{mon:02}").into_bytes(),
            b'n' => mon.to_string().into_bytes(),
            b'd' => format!("{d:02}").into_bytes(),
            b'j' => d.to_string().into_bytes(),
            b'H' => format!("{h:02}").into_bytes(),
            b'G' => h.to_string().into_bytes(),
            b'h' => format!("{:02}", if h % 12 == 0 { 12 } else { h % 12 }).into_bytes(),
            b'g' => (if h % 12 == 0 { 12 } else { h % 12 }).to_string().into_bytes(),
            b'i' => format!("{mi:02}").into_bytes(),
            b's' => format!("{s:02}").into_bytes(),
            b'A' => if h < 12 { b"AM".to_vec() } else { b"PM".to_vec() },
            b'a' => if h < 12 { b"am".to_vec() } else { b"pm".to_vec() },
            b'D' => DAYS[wd as usize][..3].to_vec(),
            b'l' => DAYS[wd as usize].to_vec(),
            b'N' => (if wd == 0 { 7 } else { wd }).to_string().into_bytes(),
            b'w' => wd.to_string().into_bytes(),
            b'M' => MONTHS[(mon - 1) as usize][..3].to_vec(),
            b'F' => MONTHS[(mon - 1) as usize].to_vec(),
            b't' => {
                let (ny, nm) = if mon == 12 { (y + 1, 1) } else { (y, mon + 1) };
                (days_from_civil(ny, nm, 1) - days_from_civil(y, mon, 1)).to_string().into_bytes()
            }
            b'z' => yday.to_string().into_bytes(),
            b'L' => {
                let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
                if leap { b"1".to_vec() } else { b"0".to_vec() }
            }
            b'U' => ts.to_string().into_bytes(),
            b'c' => format!(
                "{y:04}-{mon:02}-{d:02}T{h:02}:{mi:02}:{s:02}+00:00"
            )
            .into_bytes(),
            b'r' => format!(
                "{}, {d:02} {} {y:04} {h:02}:{mi:02}:{s:02} +0000",
                String::from_utf8_lossy(&DAYS[wd as usize][..3]),
                String::from_utf8_lossy(&MONTHS[(mon - 1) as usize][..3]),
            )
            .into_bytes(),
            b'e' | b'T' => b"UTC".to_vec(),
            b'P' | b'O' => b"+00:00".to_vec(),
            b'%' => b"%".to_vec(),
            other => vec![b'%', other],
        };
        out.extend_from_slice(&piece);
    }
    out
}

/// Parse "Y-m-d[ H:i[:s]]" (and "Y-m-d\TH:i:s") to a timestamp.
fn parse_datetime(t: &str) -> Option<i64> {
    let t = t.trim();
    let (date, time) = match t.split_once([' ', 'T']) {
        Some((d, rest)) => {
            // check the date part looks like a date (not "2024-13-99 blah")
            (d, Some(rest))
        }
        None => (t, None),
    };
    let parts: Vec<&str> = date.split('-').collect();
    if parts.len() != 3 {
        return None;
    }
    let y: i64 = parts[0].parse().ok()?;
    let m: i64 = parts[1].parse().ok()?;
    let d: i64 = parts[2].parse().ok()?;
    let (mut h, mut mi, mut s) = (0i64, 0i64, 0i64);
    if let Some(time) = time {
        let tp: Vec<&str> = time.split(':').collect();
        h = tp.first()?.parse().ok()?;
        if let Some(x) = tp.get(1) {
            mi = x.parse().ok()?;
        }
        if let Some(x) = tp.get(2) {
            let x = x.split('.').next()?;
            s = x.parse().ok()?;
        }
    }
    Some(php_mktime(h, mi, s, m, d, y))
}

/// Translate a PCRE pattern ("/pat/flags") to a regex crate Regex.
fn pcre_to_regex(pat: &[u8]) -> Result<regex::Regex, regex::Error> {
    let s = String::from_utf8_lossy(pat).into_owned();
    if s.len() < 2 {
        return regex::Regex::new(&regex::escape(&s));
    }
    let delim = s.as_bytes()[0];
    // find the closing delimiter (skip escaped ones)
    let bytes = s.as_bytes();
    let mut close = None;
    let mut i = 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == delim {
            close = Some(i);
            break;
        }
        i += 1;
    }
    let (body, flags) = match close {
        Some(c) => (&s[1..c], &s[c + 1..]),
        None => (s.as_str(), ""),
    };
    // translate possessive/atomic constructs the regex crate lacks
    let mut body = body.to_string();
    // (?P<name>...) works as-is; \d \w \s same; inline (?i) same
    let mut pattern = String::new();
    if flags.contains('i') {
        pattern.push_str("(?i)");
    }
    if flags.contains('m') {
        pattern.push_str("(?m)");
    }
    if flags.contains('s') {
        pattern.push_str("(?s)");
    }
    if flags.contains('x') {
        pattern.push_str("(?x)");
    }
    if flags.contains('u') {
        pattern.push_str("(?u)");
    }
    // strip possessive quantifiers (++ -> +, *+ -> *, ?+ -> ?) — approximation
    body = body.replace("++", "+").replace("*+", "*").replace("?+", "?");
    pattern.push_str(&body);
    regex::Regex::new(&pattern)
}

/// Build the $matches array from a regex Captures.
fn captures_to_array(caps: &regex::Captures<'_>) -> PhpArray {
    let mut m = PhpArray::new();
    for i in 0..caps.len() {
        match caps.get(i) {
            Some(g) => m.push(Value::Str(PhpStr::new(g.as_str().as_bytes().to_vec()))),
            None => m.push(Value::Str(PhpStr::new(Vec::new()))),
        }
    }
    m
}

/// PHP serialize() format.
fn php_serialize(v: &Value) -> Vec<u8> {
    match v {
        Value::Null => b"N;".to_vec(),
        Value::Bool(b) => if *b { b"b:1;".to_vec() } else { b"b:0;".to_vec() },
        Value::Int(i) => format!("i:{i};").into_bytes(),
        Value::Float(f) => {
            // PHP writes floats as d:<precision 17>;
            format!("d:{};", format!("{f}")).into_bytes()
        }
        Value::Str(s) => format!("s:{}:\"{}\";", s.bytes.len(), String::from_utf8_lossy(&s.bytes)).into_bytes(),
        Value::Array(a) => {
            let mut out = format!("a:{}:{{", a.len()).into_bytes();
            for (k, val) in a.iter() {
                match k {
                    php_vm::Key::Int(i) => out.extend_from_slice(&format!("i:{i};").into_bytes()),
                    php_vm::Key::Str(s) => out.extend_from_slice(
                        &format!("s:{}:\"{}\";", s.bytes.len(), String::from_utf8_lossy(&s.bytes))
                            .into_bytes(),
                    ),
                }
                out.extend_from_slice(&php_serialize(val));
            }
            out.push(b'}');
            out
        }
        Value::Object(o) => {
            let n = o.props.borrow().len();
            let mut out = format!("O:{}:\"{}\":{}:{{", o.class.len(), o.class, n).into_bytes();
            for (k, val) in o.props.borrow().iter() {
                match k {
                    php_vm::Key::Int(i) => out.extend_from_slice(&format!("i:{i};").into_bytes()),
                    php_vm::Key::Str(s) => out.extend_from_slice(
                        &format!("s:{}:\"{}\";", s.bytes.len(), String::from_utf8_lossy(&s.bytes))
                            .into_bytes(),
                    ),
                }
                out.extend_from_slice(&php_serialize(val));
            }
            out.push(b'}');
            out
        }
        _ => b"N;".to_vec(),
    }
}

/// unserialize() parser.
struct SerParser<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> SerParser<'a> {
    fn value(&mut self) -> Option<Value> {
        let t = *self.b.get(self.i)?;
        self.i += 1; // consume the type char
        match t {
            b'N' => {
                self.expect(b";")?;
                Some(Value::Null)
            }
            b'b' => {
                self.expect(b":")?;
                let v = self.b.get(self.i)?;
                self.i += 1;
                self.expect(b";")?;
                Some(Value::Bool(v == &b'1'))
            }
            b'i' => {
                self.expect(b":")?;
                let n = self.int_until(b';')?;
                self.expect(b";")?;
                Some(Value::Int(n))
            }
            b'd' => {
                self.expect(b":")?;
                let n = self.num_until(b';')?;
                self.expect(b";")?;
                Some(Value::Float(n))
            }
            b's' => {
                let s = self.str_value()?;
                self.expect(b";")?;
                Some(Value::Str(PhpStr::new(s)))
            }
            b'a' => {
                self.expect(b":")?;
                let n = self.int_until(b':')? as usize;
                self.expect(b":{")?;
                let mut arr = PhpArray::new();
                for _ in 0..n {
                    let k = self.value()?;
                    let v = self.value()?;
                    arr.insert(crate::value_key(&k), v);
                }
                self.expect(b"}")?;
                Some(Value::Array(Rc::new(arr)))
            }
            b'O' => {
                // O:LEN:"Name":count:{ key; value; ... }
                self.expect(b":")?;
                let cn = self.int_until(b':')? as usize;
                self.expect(b":\"")?;
                let cname = self.b.get(self.i..self.i + cn)?.to_vec();
                self.i += cn;
                self.expect(b"\";")?;
                let n = self.int_until(b':')? as usize;
                self.expect(b":{")?;
                let mut props = PhpArray::new();
                for _ in 0..n {
                    let k = self.value()?;
                    let v = self.value()?;
                    props.insert(crate::value_key(&k), v);
                }
                self.expect(b"}")?;
                Some(Value::Object(Rc::new(ObjRef {
                    class: Rc::from(String::from_utf8_lossy(&cname).into_owned()),
                    handle: 0,
                    props: RefCell::new(props),
                })))
            }
            _ => None,
        }
    }

    fn expect(&mut self, lit: &[u8]) -> Option<()> {
        if self.b[self.i..].starts_with(lit) {
            self.i += lit.len();
            Some(())
        } else {
            None
        }
    }

    fn int_until(&mut self, stop: u8) -> Option<i64> {
        let start = self.i;
        while self.i < self.b.len() && self.b[self.i] != stop {
            self.i += 1;
        }
        std::str::from_utf8(&self.b[start..self.i]).ok()?.parse().ok()
    }

    fn num_until(&mut self, stop: u8) -> Option<f64> {
        let start = self.i;
        while self.i < self.b.len() && self.b[self.i] != stop {
            self.i += 1;
        }
        std::str::from_utf8(&self.b[start..self.i]).ok()?.parse().ok()
    }

    fn str_value(&mut self) -> Option<Vec<u8>> {
        // s:LEN:"...";
        self.expect(b":")?;
        let n = self.int_until(b':')? as usize;
        self.expect(b":\"")?;
        let s = self.b.get(self.i..self.i + n)?.to_vec();
        self.i += n;
        self.expect(b"\"")?;
        Some(s)
    }
}

fn to_num(v: &Value) -> NumVal {
    match v {
        Value::Closure(_) | Value::Generator(_) | Value::EnumCase(_) => NumVal::Int(1),
        Value::Int(i) => NumVal::Int(*i),
        Value::Float(f) => NumVal::Float(*f),
        Value::Bool(b) => NumVal::Int(*b as i64),
        Value::Null => NumVal::Int(0),
        Value::Str(s) => match leading_num(&s.bytes) {
            Some(n) => n,
            None => NumVal::Int(0),
        },
        Value::Array(a) => {
            if a.is_empty() {
                NumVal::Int(0)
            } else {
                NumVal::Int(1)
            }
        }
        Value::Object(_) => NumVal::Int(1),
        Value::Ref(_) => NumVal::Int(0),
    }
}

/// Leading numeric part of a string (PHP 8: non-numeric -> 0 with TypeError
/// in strict comparisons; arithmetic uses 0 + warning).
fn leading_num(b: &[u8]) -> Option<NumVal> {
    let t = std::str::from_utf8(b).ok()?.trim_start();
    let mut end = 0;
    let bytes = t.as_bytes();
    if end < bytes.len() && (bytes[end] == b'-' || bytes[end] == b'+') {
        end += 1;
    }
    let mut seen_digit = false;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
        seen_digit = true;
    }
    if end < bytes.len() && bytes[end] == b'.' {
        end += 1;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
            seen_digit = true;
        }
    }
    if seen_digit && end < bytes.len() && (bytes[end] == b'e' || bytes[end] == b'E') {
        let save = end;
        end += 1;
        if end < bytes.len() && (bytes[end] == b'-' || bytes[end] == b'+') {
            end += 1;
        }
        let mut seen_exp = false;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
            seen_exp = true;
        }
        if !seen_exp {
            end = save;
        }
    }
    if !seen_digit {
        return None;
    }
    let text = &t[..end];
    if !text.contains('.') && !text.contains('e') && !text.contains('E') {
        if let Ok(i) = text.parse::<i64>() {
            return Some(NumVal::Int(i));
        }
    }
    Some(NumVal::Float(text.parse::<f64>().unwrap_or(0.0)))
}

/// zend `is_numeric_string_ex`: classify a string as fully-numeric,
/// leading-numeric, or non-numeric.
enum NumStrKind {
    /// fully numeric (whitespace-trimmed)
    Full,
    /// leading numeric with trailing data ("5x") — warns, converts to prefix
    Leading,
    /// non-numeric ("", "abc") — arithmetic TypeError
    None,
}

fn num_str_kind(b: &[u8]) -> NumStrKind {
    let t = b
        .iter()
        .position(|c| !c.is_ascii_whitespace())
        .map(|s| &b[s..])
        .unwrap_or(b);
    let t = match t.iter().rposition(|c| !c.is_ascii_whitespace()) {
        Some(e) => &t[..=e],
        None => return NumStrKind::None,
    };
    if php_vm::num_str(t).is_some() {
        NumStrKind::Full
    } else if leading_num(t).is_some() {
        NumStrKind::Leading
    } else {
        NumStrKind::None
    }
}

/// TypeError "Unsupported operand types: string + int" — zend semantics:
/// each operand converts via zendi_try_convert_scalar_to_number (null/bool
/// → int, numeric/leading-numeric string → number, other strings/arrays/
/// objects fail). Any failure is fatal.
fn arith_operand_error(kind: crate::OpKind, a: &Value, b: &Value) -> Option<Value> {
    use crate::OpKind::*;
    if !matches!(kind, Add | Sub | Mul | Div | Mod | Pow | Sl | Sr | BitAnd | BitOr | BitXor) {
        return None;
    }
    // array + array = union (handled by caller before arith)
    if matches!((a, b), (Value::Array(_), Value::Array(_))) && kind == Add {
        return None;
    }
    let convertible = |v: &Value| match v {
        Value::Int(_) | Value::Float(_) | Value::Bool(_) | Value::Null => true,
        Value::Str(s) => !matches!(num_str_kind(&s.bytes), NumStrKind::None),
        Value::Object(_) => false, // no cast_object support yet
        _ => false,
    };
    if !convertible(a) || !convertible(b) {
        return Some(unsupported_operands(kind, a, b));
    }
    None
}

/// "Unsupported operand types: string + int" TypeError object.
fn unsupported_operands(kind: crate::OpKind, a: &Value, b: &Value) -> Value {
    let op = match kind {
        crate::OpKind::Add => "+",
        crate::OpKind::Sub => "-",
        crate::OpKind::Mul => "*",
        crate::OpKind::Div => "/",
        crate::OpKind::Mod => "%",
        crate::OpKind::Pow => "**",
        crate::OpKind::Sl => "<<",
        crate::OpKind::Sr => ">>",
        crate::OpKind::BitAnd => "&",
        crate::OpKind::BitOr => "|",
        crate::OpKind::BitXor => "^",
        _ => "?",
    };
    let tn = |v: &Value| match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Int(_) => "int",
        Value::Float(_) => "float",
        Value::Str(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "stdClass",
        Value::Closure(_) | Value::Generator(_) | Value::EnumCase(_) => "object",
        Value::Ref(_) => "mixed",
    };
    let msg = format!("Unsupported operand types: {} {} {}", tn(a), op, tn(b));
    let mut props = PhpArray::new();
    props.insert(
        php_vm::Key::Str(PhpStr::new(b"message".to_vec())),
        Value::Str(PhpStr::new(msg.into_bytes())),
    );
    Value::Object(Rc::new(ObjRef {
        class: Rc::from("TypeError"),
        handle: 0,
        props: RefCell::new(props),
    }))
}

fn arith(kind: crate::OpKind, a: &Value, b: &Value) -> Value {
    use crate::OpKind::*;
    if let Some(e) = arith_operand_error(kind, a, b) {
        return e;
    }
    // array + array = union (op1 order preserved, op2 fills missing keys)
    if let (Value::Array(x), Value::Array(y)) = (a, b) {
        let mut u = (**x).clone();
        for (k, v) in y.iter() {
            if u.get(&k).is_none() {
                u.insert(k.clone(), v.clone());
            }
        }
        return Value::Array(Rc::new(u));
    }
    // int op int stays int unless overflow or division
    match kind {
        Add => match (a, b) {
            (Value::Int(x), Value::Int(y)) => match x.checked_add(*y) {
                Some(v) => Value::Int(v),
                None => Value::Float(*x as f64 + *y as f64),
            },
            _ => Value::Float(to_num(a).as_f64() + to_num(b).as_f64()),
        },
        Sub => match (a, b) {
            (Value::Int(x), Value::Int(y)) => match x.checked_sub(*y) {
                Some(v) => Value::Int(v),
                None => Value::Float(*x as f64 - *y as f64),
            },
            _ => Value::Float(to_num(a).as_f64() - to_num(b).as_f64()),
        },
        Mul => match (a, b) {
            (Value::Int(x), Value::Int(y)) => match x.checked_mul(*y) {
                Some(v) => Value::Int(v),
                None => Value::Float(*x as f64 * *y as f64),
            },
            _ => Value::Float(to_num(a).as_f64() * to_num(b).as_f64()),
        },
        Div => {
            let d = to_num(b).as_f64();
            if d == 0.0 {
                Value::Bool(false) // DivisionByZeroError comes with exceptions milestone
            } else {
                Value::Float(to_num(a).as_f64() / d)
            }
        }
        Mod => {
            let (x, y) = (to_num(a).as_i64(), to_num(b).as_i64());
            if y == 0 {
                Value::Bool(false)
            } else {
                Value::Int(x.wrapping_rem(y))
            }
        }
        Pow => match (a, b) {
            (Value::Int(x), Value::Int(y)) if *y >= 0 && *y <= u32::MAX as i64 => {
                // zend: int ** int stays int unless it overflows (then float)
                match x.checked_pow(*y as u32) {
                    Some(v) => Value::Int(v),
                    None => Value::Float((*x as f64).powi(*y as i32)),
                }
            }
            _ => Value::Float(to_num(a).as_f64().powf(to_num(b).as_f64())),
        },
        Sl => match (a, b) {
            (Value::Int(x), Value::Int(y)) if (0..64).contains(y) => Value::Int(x << y),
            _ => Value::Int(0),
        },
        Sr => match (a, b) {
            (Value::Int(x), Value::Int(y)) if (0..64).contains(y) => Value::Int(x >> y),
            _ => Value::Int(0),
        },
        BitAnd => match (a, b) {
            (Value::Int(x), Value::Int(y)) => Value::Int(x & y),
            _ => Value::Int(0),
        },
        BitOr => match (a, b) {
            (Value::Int(x), Value::Int(y)) => Value::Int(x | y),
            _ => Value::Int(0),
        },
        BitXor => match (a, b) {
            (Value::Int(x), Value::Int(y)) => Value::Int(x ^ y),
            _ => Value::Int(0),
        },
        _ => Value::Null,
    }
}

/// `zend_compare`: -1/0/1.
/// SORT_NUMERIC comparison: coerce both to numbers.
fn compare_num(a: &Value, b: &Value) -> i32 {
    let (x, y) = (to_num(a).as_f64(), to_num(b).as_f64());
    if x < y {
        -1
    } else if x > y {
        1
    } else {
        0
    }
}

fn compare(a: &Value, b: &Value, or_equal_swap: bool) -> i32 {
    let _ = or_equal_swap;
    let (a, b) = (a.deref_clone(), b.deref_clone());
    if let (Value::Array(x), Value::Array(y)) = (&a, &b) {
        // zend_compare_arrays: element-wise, keys ignored
        let xi: Vec<&Value> = x.iter().map(|(_, v)| v).collect();
        let yi: Vec<&Value> = y.iter().map(|(_, v)| v).collect();
        for (xv, yv) in xi.iter().zip(yi.iter()) {
            let c = compare(xv, yv, true);
            if c != 0 {
                return c;
            }
        }
        return (xi.len() as i32).cmp(&(yi.len() as i32)) as i32;
    }
    match (&a, &b) {
        (Value::Int(x), Value::Int(y)) => (*x).cmp(y) as i32,
        (Value::Str(x), Value::Str(y)) => match (php_vm::num_str(&x.bytes), php_vm::num_str(&y.bytes)) {
            (Some(nx), Some(ny)) => num_cmp(&nx, &ny),
            _ => cmp_bytes(&x.bytes, &y.bytes),
        },
        // PHP 8: number vs string compares numerically only when the string
        // is FULLY numeric; leading-numeric/non-numeric strings compare as
        // bytes with the number cast to string ("9.9." > 0 true, ".9." > 0
        // false)
        (Value::Str(x), Value::Int(y)) => match php_vm::num_str(&x.bytes) {
            Some(Num::Int(i)) => i.cmp(y) as i32,
            Some(Num::Float(f)) => f.partial_cmp(&(*y as f64)).map_or(1, |o| o as i32),
            None => cmp_bytes(&x.bytes, y.to_string().as_bytes()),
        },
        (Value::Int(x), Value::Str(y)) => -compare(&Value::Str(y.clone()), &Value::Int(*x), false),
        (Value::Str(x), Value::Float(y)) => match php_vm::num_str(&x.bytes) {
            Some(Num::Int(i)) => (i as f64).partial_cmp(y).map_or(1, |o| o as i32),
            Some(Num::Float(f)) => f.partial_cmp(y).map_or(1, |o| o as i32),
            None => cmp_bytes(&x.bytes, &to_string(&Value::Float(*y))),
        },
        (Value::Float(x), Value::Str(y)) => -compare(&Value::Str(y.clone()), &Value::Float(*x), false),
        _ => {
            let (x, y) = (to_num(&a), to_num(&b));
            num_cmp_f(&x, &y)
        }
    }
}

fn num_cmp(a: &Num, b: &Num) -> i32 {
    match (a, b) {
        (Num::Int(x), Num::Int(y)) => (*x).cmp(y) as i32,
        _ => {
            let (x, y) = (num_f(a), num_f(b));
            if x < y {
                -1
            } else if x > y {
                1
            } else {
                0
            }
        }
    }
}

fn num_f(n: &Num) -> f64 {
    match n {
        Num::Int(i) => *i as f64,
        Num::Float(f) => *f,
    }
}

fn num_cmp_i(n: &NumVal, y: i64) -> i32 {
    let x = n.as_f64();
    if x < y as f64 {
        -1
    } else if x > y as f64 {
        1
    } else {
        0
    }
}

fn num_cmp_i2(x: i64, n: &NumVal) -> i32 {
    -num_cmp_i(n, x)
}

fn num_cmp_f(x: &NumVal, y: &NumVal) -> i32 {
    let (x, y) = (x.as_f64(), y.as_f64());
    if x < y {
        -1
    } else if x > y {
        1
    } else {
        0
    }
}

fn cmp_bytes(a: &[u8], b: &[u8]) -> i32 {
    match a.cmp(b) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

fn strict_eq(a: &Value, b: &Value) -> bool {
    let (a, b) = (a.deref_clone(), b.deref_clone());
    match (&a, &b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::Float(x), Value::Float(y)) => x == y,
        (Value::Str(x), Value::Str(y)) => x.bytes == y.bytes,
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len()
                && x.iter().zip(y.iter()).all(|((ka, va), (kb, vb))| ka == kb && strict_eq(va, vb))
        }
        _ => false,
    }
}

/// `zend_std_cast_to_string`.
pub fn to_string(v: &Value) -> Vec<u8> {
    if let Value::Object(o) = v {
        // __toString handled by the caller (needs interp); guard here is not
        // possible in a free fn — the interp converts before calling.
    }
    match v {
        Value::Null => Vec::new(),
        Value::Bool(true) => b"1".to_vec(),
        Value::Bool(false) => Vec::new(),
        Value::Int(i) => i.to_string().into_bytes(),
        Value::Float(f) => {
            let s = format_float(*f);
            s.into_bytes()
        }
        Value::Str(s) => s.bytes.clone(),
        Value::Array(_) => b"Array".to_vec(),
        Value::Object(_) => b"Object".to_vec(),
        Value::Closure(_) => b"Closure".to_vec(),
        Value::Generator(_) => b"Generator".to_vec(),
        Value::EnumCase(ec) => format!("enum {}::{}", ec.enum_name, ec.name).into_bytes(),
        Value::Ref(_) => to_string(&v.deref_clone()),
    }
}

/// PHP float-to-string for echo/interpolation: `precision=14` in `%G` style.
/// zend_gcvt: format `f` with `ndigit` significant digits (PHP layout rules).
/// `shortest` = mode 0 (serialize_precision=-1): round-trip digits, E-style
/// only when decpt > 17 or decpt < -3. Otherwise mode 2 with ndigit digits
/// (precision=14), E-style when decpt > ndigit or decpt < -3.
pub fn format_float_prec(f: f64, ndigit: i32, shortest: bool) -> String {
    if f == 0.0 {
        return if f.is_sign_negative() { "-0".to_string() } else { "0".to_string() };
    }
    if f.is_infinite() {
        return if f > 0.0 { "INF".into() } else { "-INF".into() };
    }
    if f.is_nan() {
        return "NAN".into();
    }
    // shortest digits via {:e}; fixed-precision digits via {:.prec}e
    let sci = if shortest {
        format!("{f:e}")
    } else {
        format!("{:.*e}", (ndigit - 1).max(0) as usize, f)
    };
    let (mant, exp) = sci.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let neg = mant.starts_with('-');
    let digits: String = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    // dtoa strips trailing zeros
    let digits = digits.trim_end_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    let decpt = exp + 1;
    let limit = if shortest { 17 } else { ndigit };
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    if decpt > limit || decpt < -3 {
        // E-style: d[.ddd]E±d+
        out.push_str(&digits[..1]);
        out.push('.');
        if digits.len() == 1 {
            out.push('0');
        } else {
            out.push_str(&digits[1..]);
        }
        out.push('E');
        let e = decpt - 1;
        out.push(if e < 0 { '-' } else { '+' });
        out.push_str(&e.abs().to_string());
    } else if decpt <= 0 {
        out.push_str("0.");
        for _ in 0..(-decpt) {
            out.push('0');
        }
        out.push_str(digits);
    } else {
        let int_len = decpt as usize;
        if digits.len() >= int_len {
            out.push_str(&digits[..int_len]);
            if digits.len() > int_len {
                out.push('.');
                out.push_str(&digits[int_len..]);
            }
        } else {
            out.push_str(digits);
            for _ in 0..(int_len - digits.len()) {
                out.push('0');
            }
        }
    }
    out
}

pub fn format_float(f: f64) -> String {
    format_float_prec(f, 14, false)
}
