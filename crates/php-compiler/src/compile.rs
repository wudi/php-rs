//! AST -> OpArray compiler for the core-language subset: scalars, operators,
//! arrays, control flow, functions, echo. Modelled on zend_compile.c but
//! simplified to a single linear instruction list per function.

use php_ast::*;

use php_parser::lit::unescape_double;
use php_vm::{PhpArray, PhpStr, Value};

use crate::{OpArray, OpKind, Operand};

/// A compiled enum: case names and backing values.
#[derive(Clone, Debug)]
pub struct EnumDef {
    /// case name -> backing value (Null for pure enums).
    pub consts: std::collections::HashMap<String, Value>,
    /// Case names in declaration order.
    pub cases: Vec<String>,
}

pub struct Compiled {
    pub main: OpArray,
    /// strict_types=1 declared by this file.
    pub strict_types: bool,
    pub functions: std::collections::HashMap<String, crate::Function>,
    pub classes: std::collections::HashMap<String, crate::ClassDef>,
    pub enums: std::collections::HashMap<String, EnumDef>,
    /// Closures by id: (function, captured variable names).
    pub closures: std::collections::HashMap<u64, (crate::Function, Vec<String>)>,
    /// One past the highest allocated static id (eval compiles after it).
    pub next_static_id: u64,
}

/// A compiled class: method functions plus declared property defaults.
#[derive(Clone, Debug)]
pub struct ClassDef {
    pub name: String,
    pub extends: Option<String>,
    /// Implemented interface names (transitively via parents at runtime).
    pub interfaces: Vec<String>,
    pub methods: std::collections::HashMap<String, crate::Function>,
    /// Typed property declarations: name, default, is_static, type, get-vis,
    /// set-vis (asymmetric visibility).
    pub props: Vec<(String, Option<Value>, bool, Option<crate::ParamType>, u8, u8)>,
    /// Class constants.
    pub consts: std::collections::HashMap<String, Value>,
    /// Declared attributes (name, args).
    pub attrs: Vec<(String, Vec<(Option<String>, Value)>)>,
}

impl Compiler {
    fn fstrict(&self) -> bool {
        self.strict_types
    }
}

/// Is this array literal a destructuring target (not a value)?
fn is_destructure_target(items: &[Option<ArrayItem>]) -> bool {
    items.iter().all(|it| match it {
        None => true,
        Some(it) => {
            matches!(it.unpack, false)
                && match &it.value.kind {
                    ExprKind::Var(_) => true,
                    ExprKind::Array(_, inner) => is_destructure_target(inner),
                    _ => false,
                }
        }
    })
}

/// Like is_destructure_target but the element targets may be any writable
/// expression (dim/prop), not just variables.
fn is_destructure_target_lvalue(items: &[Option<ArrayItem>]) -> bool {
    items.iter().all(|it| match it {
        None => true,
        Some(it) => {
            matches!(it.unpack, false)
                && match &it.value.kind {
                    ExprKind::Var(_) => true,
                    ExprKind::Array(_, inner) => is_destructure_target_lvalue(inner),
                    ExprKind::Dim(..) | ExprKind::Prop(..) => true,
                    _ => false,
                }
        }
    })
}

/// Map a declared parameter type to a coercion target.
fn param_type(t: &Option<php_ast::Type>) -> Option<crate::ParamType> {
    use crate::ParamType::*;
    match t {
        Some(php_ast::Type::Named(n)) => match &n.text[..] {
            b"int" => Some(Int),
            b"float" => Some(Float),
            b"string" => Some(String),
            b"bool" => Some(Bool),
            other => Some(Named(::std::string::String::from_utf8_lossy(other).into_owned())),
        },
        _ => None,
    }
}

/// Compile a constant expression to a Value (attribute args, defaults).
fn const_expr_value(e: &Expr) -> Option<Value> {
    match &e.kind {
        ExprKind::Int(i) => Some(Value::Int(*i)),
        ExprKind::Float(x) => Some(Value::Float(*x)),
        ExprKind::Str(s) => Some(Value::Str(PhpStr::new(s.clone()))),
        ExprKind::Const(n) => match &n.text[..] {
            b"true" => Some(Value::Bool(true)),
            b"false" => Some(Value::Bool(false)),
            b"null" => Some(Value::Null),
            // other named constants are valid constant expressions; their
            // value resolves at reflection time (placeholder here)
            _ => Some(Value::Str(PhpStr::new(n.text.clone()))),
        },
        // class-constant references are valid constant expressions
        ExprKind::ClassConst(c, m) => {
            let _ = c;
            match m {
                MemberName::Ident(b) => Some(Value::Str(PhpStr::new(b.clone()))),
                _ => None,
            }
        }
        ExprKind::Unary(php_ast::UnaryOp::Minus, x) => match const_expr_value(x) {
            Some(Value::Int(i)) => Some(Value::Int(-i)),
            Some(Value::Float(f)) => Some(Value::Float(-f)),
            _ => None,
        },
        // constant folding for the common operators
        ExprKind::Binary(op, a, b) => {
            let (Some(x), Some(y)) = (const_expr_value(a), const_expr_value(b)) else {
                return None;
            };
            match op {
                BinOp::Add => match (x, y) {
                    (Value::Int(i), Value::Int(j)) => Some(Value::Int(i + j)),
                    _ => None,
                },
                BinOp::Sub => match (x, y) {
                    (Value::Int(i), Value::Int(j)) => Some(Value::Int(i - j)),
                    _ => None,
                },
                BinOp::Mul => match (x, y) {
                    (Value::Int(i), Value::Int(j)) => Some(Value::Int(i * j)),
                    _ => None,
                },
                BinOp::Concat => Some(Value::Str(PhpStr::new(
                    [to_const_bytes(&x), to_const_bytes(&y)].concat(),
                ))),
                _ => None,
            }
        }
        ExprKind::Array(_, items) => {
            // constant array literal
            let mut out = PhpArray::new();
            for it in items {
                let Some(v) = it.as_ref().and_then(|i| const_expr_value(&i.value)) else {
                    return None;
                };
                match &it.as_ref().unwrap().key {
                    Some(k) => {
                        let Some(kv) = const_expr_value(k) else { return None };
                        out.insert(crate::value_key(&kv), v);
                    }
                    None => out.push(v),
                }
            }
            Some(Value::Array(std::rc::Rc::new(out)))
        }
        _ => None,
    }
}

/// const_expr_value with class-constant resolution (default parameters).
fn default_value(c: &Compiler, e: &Expr) -> Option<Value> {
    match &e.kind {
        // self::X / static::X / ClassName::X
        ExprKind::ClassConst(class, m) => {
            let cname = match &class.kind {
                ExprKind::Name(n) => match &n.text[..] {
                    b"self" | b"static" => c.current_class_name.clone(),
                    other => String::from_utf8_lossy(other).into_owned(),
                },
                _ => return None,
            };
            match m {
                MemberName::Ident(b) => {
                    c.const_env.get(&cname)?.get(&String::from_utf8_lossy(b).into_owned()).cloned()
                }
                _ => None,
            }
        }
        ExprKind::Binary(op, a, b) => {
            let (x, y) = (default_value(c, a), default_value(c, b));
            let (Some(x), Some(y)) = (x, y) else { return None };
            match op {
                BinOp::Add => match (x, y) {
                    (Value::Int(i), Value::Int(j)) => Some(Value::Int(i + j)),
                    _ => None,
                },
                BinOp::Sub => match (x, y) {
                    (Value::Int(i), Value::Int(j)) => Some(Value::Int(i - j)),
                    _ => None,
                },
                BinOp::Mul => match (x, y) {
                    (Value::Int(i), Value::Int(j)) => Some(Value::Int(i * j)),
                    _ => None,
                },
                BinOp::Concat => Some(Value::Str(PhpStr::new(
                    [to_const_bytes(&x), to_const_bytes(&y)].concat(),
                ))),
                _ => None,
            }
        }
        other => {
            // reuse the plain folding on a synthesized reference — the
            // simple cases are shared
            let _ = other;
            const_expr_value(e)
        }
    }
}

fn to_const_bytes(v: &Value) -> Vec<u8> {
    match v {
        Value::Str(s) => s.bytes.clone(),
        Value::Int(i) => i.to_string().into_bytes(),
        Value::Float(f) => f.to_string().into_bytes(),
        Value::Bool(b) => if *b { b"1".to_vec() } else { Vec::new() },
        Value::Null => Vec::new(),
        _ => Vec::new(),
    }
}

/// Compile an argument list, rejecting positional-after-named (php fatal).
/// Does evaluating this expression have side effects (assignment, call,
/// increment, new)? Conservative: unknown shapes count as side-effecting.
fn expr_has_side_effect(e: &Expr) -> bool {
    use ExprKind::*;
    match &e.kind {
        Int(_) | Float(_) | Str(_) | Encaps(_) | Const(_) | Magic(_) | Var(_) | VarVar(_)
        | Name(_) | ClassConst(_, _) | StaticProp(_, _) => false,
        Array(_, items) => items.iter().flatten().any(|it| expr_has_side_effect(&it.value)),
        Dim(b, i) => expr_has_side_effect(b) || i.as_deref().is_some_and(expr_has_side_effect),
        Closure(_) | ArrowFn(_) => false,
        Prop(b, _) | NullsafeProp(b, _) => expr_has_side_effect(b),
        _ => true,
    }
}

fn compile_args(c: &mut Compiler, list: &[Arg]) -> (Vec<Operand>, Vec<Option<(Operand, Operand)>>, Vec<Vec<Operand>>) {
    let mut saw_named = false;
    for a in list {
        if a.name.is_some() {
            saw_named = true;
        } else if saw_named {
            eprintln!(
                "\nFatal error: Cannot use positional argument after named argument in {file} on line {line}\nStack trace:\n#0 {{main}}",
                file = c.filename,
                line = c.current_line
            );
            std::process::exit(255);
        }
    }
    let mut argv = Vec::with_capacity(list.len());
    let mut arg_refs = Vec::with_capacity(list.len());
    // php evaluates args left-to-right: a plain-variable arg must read its
    // value BEFORE a later side-effecting arg (e.g. f($x, $x, $x = 1)) runs.
    // Our loads happen at the call op, so snapshot variable args to tmps
    // when any LATER arg has side effects.
    let side_effect_later = |idx: usize| -> bool {
        list.iter().skip(idx + 1).any(|a| expr_has_side_effect(&a.value))
    };
    for (ai, a) in list.iter().enumerate() {
        // record the last Dim chain of a variable arg (base, index) so the
        // call site can convert it to a Ref when the callee needs it
        // (zend's FETCH_DIM_FUNC_ARG trick)
        let mut origin = None;
        let v = match &a.value.kind {
            ExprKind::Var(name) if side_effect_later(ai) => {
                let cv = c.cv(&String::from_utf8_lossy(name).into_owned());
                let t = c.tmp();
                c.emit(OpKind::Assign, t.clone(), Some(cv.clone()), None);
                // by-ref lift needs the CV (not the snapshot): origin base
                // with the Lit-sentinel key marks a plain variable arg
                origin = Some((cv, Operand::Lit(0)));
                t
            }
            // f($x = expr): the assignment result is a VALUE (not a
            // variable) — must not pass by reference
            ExprKind::Assign(..) | ExprKind::AssignOp(..) | ExprKind::AssignCoalesce(..) => {
                let v = c.expr(&a.value.clone());
                // force the result into a tmp so by-ref lift can't mistake
                // it for a plain variable operand
                if let cv @ crate::Operand::Cvs(_) = v {
                    let t = c.tmp();
                    c.emit(OpKind::Assign, t.clone(), Some(cv), None);
                    t
                } else {
                    v
                }
            }
            // evaluate the dim chain bottom-up, collecting index operands
            // so the by-ref lift can auto-vivify/write through every level
            ExprKind::Dim(base, idx) => {
                let mut path = Vec::new();
                let mut root = base;
                let mut idx_expr = idx;
                loop {
                    match idx_expr {
                        Some(e) => path.push(c.expr(e)),
                        None => path.push(Operand::Const(Value::Null)),
                    }
                    match &root.kind {
                        ExprKind::Dim(inner, inner_idx) => {
                            root = inner;
                            idx_expr = inner_idx;
                        }
                        _ => break,
                    }
                }
                path.reverse();
                let b = c.expr(root);
                // rebuild the read chain: FetchDimIs per level (FUNC_ARG
                // fetches are silent; the by-ref lift may vivify later)
                let mut cur = b.clone();
                for (n, i) in path.iter().enumerate() {
                    let t = c.tmp();
                    // last level's result is the arg value
                    c.emit(OpKind::FetchDimIs, cur.clone(), Some(i.clone()), Some(t.clone()));
                    cur = t;
                    let _ = n;
                }
                origin = Some((b, Operand::Lit(path.len() as u32)));
                c.pending_ref_paths.push((ai, path));
                cur
            }
            _ => c.expr(&a.value),
        };
        argv.push(v);
        arg_refs.push(origin);
    }
    let arg_paths = std::mem::take(&mut c.pending_ref_paths);
    // order by arg index
    let mut paths: Vec<Vec<Operand>> = vec![Vec::new(); list.len()];
    for (ai, p) in arg_paths {
        paths[ai] = p;
    }
    (argv, arg_refs, paths)
}

/// Normalize attribute name (strip a leading `\`) and evaluate constant args,
/// keeping the named-argument label so `message:`/`since:` resolve correctly.
fn compile_attrs(
    c: &Compiler,
    attrs: &[Attribute],
) -> Vec<(String, Vec<(Option<String>, Value)>)> {
    attrs
        .iter()
        .map(|a| {
            let name = String::from_utf8_lossy(&a.name.text).into_owned();
            let name = name.trim_start_matches('\\').to_string();
            let args = a
                .args
                .iter()
                .map(|arg| {
                    let v = match const_expr_value(&arg.value) {
                        Some(v) => v,
                        None => {
                            // non-constant attribute arguments are a fatal
                            // error, like php's constant-expression checker
                            eprintln!(
                                "\nFatal error: Constant expression contains invalid operations in {file} on line {line}\nStack trace:\n#0 {{main}}",
                                file = c.filename,
                                line = c.current_line
                            );
                            std::process::exit(255);
                        }
                    };
                    (
                        arg.name
                            .as_ref()
                            .map(|n| String::from_utf8_lossy(n).into_owned()),
                        v,
                    )
                })
                .collect();
            (name, args)
        })
        .collect()
}

pub fn compile_program(program: &Program) -> Compiled {
    compile_program_in(program, "")
}

pub fn compile_program_in(program: &Program, filename: &str) -> Compiled {
    compile_program_base(program, filename, 0)
}

/// `base` = first static id to allocate (eval'd code continues the id space).
pub fn compile_program_base(program: &Program, filename: &str, base: u64) -> Compiled {
    let mut c = Compiler::new();
    c.filename = filename.to_string();
    c.next_static_id = base;
    // pre-pass: collect class constant literal values so default-parameter
    // expressions referencing them fold at compile time
    for stmt in program {
        if let StmtKind::Class(decl) = &stmt.kind {
            if let Some(name) = &decl.name {
                let cname = String::from_utf8_lossy(name).into_owned();
                let mut consts = std::collections::HashMap::new();
                for m in &decl.members {
                    if let Member::Consts { consts: list, .. } = m {
                        for cn in list {
                            if let Some(v) = const_expr_value(&cn.value) {
                                consts.insert(
                                    String::from_utf8_lossy(&cn.name).into_owned(),
                                    v,
                                );
                            }
                        }
                    }
                }
                c.const_env.insert(cname, consts);
            }
        }
    }
    for stmt in program {
        c.stmt(stmt);
    }
    c.ops.emit(OpKind::Return, Some(Operand::Const(Value::Null)), None, None);
    let mut main = c.ops;
    main.cv_names = c.cv;
    let functions = c.functions;
    let classes = c.classes;
    let closure_uses = c.closure_uses;
    let closures: std::collections::HashMap<u64, (crate::Function, Vec<String>)> = c
        .closures
        .into_iter()
        .map(|(id, f)| (id, (f, closure_uses.get(&id).cloned().unwrap_or_default())))
        .collect();
    let enums = c.enums;
    let strict_types = c.strict_types;
    let next_static_id = c.next_static_id;
    Compiled { main, strict_types, functions, classes, enums, closures, next_static_id }
}

struct Compiler {
    ops: OpArray,
    n_tmp: u32,
    cv: Vec<String>,
    /// Set when the compiled body contains yield.
    saw_yield: bool,
    /// Line of the statement/expression being compiled.
    current_line: u32,
    /// strict_types=1 declared in this file.
    strict_types: bool,
    /// label name -> op index.
    labels: std::collections::HashMap<String, usize>,
    /// forward goto fixups (label, placeholder op index).
    goto_fixups: Vec<(String, usize)>,
    /// The compiled file's path (for __FILE__/__DIR__).
    filename: String,
    /// Unique id source for static declarations.
    next_static_id: u64,
    /// static var names already hoisted to the function prologue
    hoisted_statics: std::collections::HashSet<String>,
    /// Unique id source for closures.
    next_closure_id: u64,
    closures: std::collections::HashMap<u64, crate::Function>,
    closure_uses: std::collections::HashMap<u64, Vec<String>>,
    functions: std::collections::HashMap<String, crate::Function>,
    classes: std::collections::HashMap<String, crate::ClassDef>,
    enums: std::collections::HashMap<String, EnumDef>,
    /// Jump sites needing the end-of-construct target (break), by depth.
    break_stack: Vec<Vec<usize>>,
    /// Jump sites needing the loop-continue target, by depth.
    continue_stack: Vec<Vec<usize>>,
    /// Loop-header positions per depth (for continue).
    loop_headers: Vec<usize>,
    /// Class constant values collected pre-pass: class -> (const -> value).
    const_env: std::collections::HashMap<String, std::collections::HashMap<String, Value>>,
    /// The class whose members are being compiled (self:: resolution).
    current_class_name: String,
    /// Assignment-LHS index cache: prepare_lhs pre-evaluates dim indices /
    /// prop object expressions (zend: they compile before the RHS), and
    /// assign() consumes the recorded operands instead of re-evaluating.
    /// Keyed by Expr node address (AST nodes compile once otherwise).
    idx_cache: Vec<(usize, Operand)>,
    /// compile_args scratch: by-ref dim-chain arg paths (arg idx → path).
    pending_ref_paths: Vec<(usize, Vec<Operand>)>,
    /// > 0 while compiling isset()/empty() operands — their dim reads are
    /// silent (BP_VAR_IS).
    silent_dims: u32,
    /// The enclosing function/method name (for __FUNCTION__/__METHOD__).
    fn_name: String,
}

impl Compiler {
    fn new() -> Compiler {
        Compiler {
            ops: OpArray::new(),
            n_tmp: 0,
            cv: Vec::new(),
            saw_yield: false,
            current_line: 0,
            strict_types: false,
            labels: std::collections::HashMap::new(),
            goto_fixups: Vec::new(),
            filename: String::new(),
            next_static_id: 0,
            hoisted_statics: std::collections::HashSet::new(),
            next_closure_id: 0,
            closures: std::collections::HashMap::new(),
            closure_uses: std::collections::HashMap::new(),
            functions: std::collections::HashMap::new(),
            classes: std::collections::HashMap::new(),
            enums: std::collections::HashMap::new(),
            break_stack: Vec::new(),
            continue_stack: Vec::new(),
            loop_headers: Vec::new(),
            const_env: std::collections::HashMap::new(),
            current_class_name: String::new(),
            idx_cache: Vec::new(),
            pending_ref_paths: Vec::new(),
            silent_dims: 0,
            fn_name: String::new(),
        }
    }

    fn tmp(&mut self) -> Operand {
        let t = self.n_tmp;
        self.n_tmp += 1;
        Operand::Tmp(t)
    }

    /// Pre-emit static initializations at the top of a function body: php
    /// binds statics at function entry, so statements before the `static`
    /// declaration already see the static variable.
    fn hoist_statics(&mut self, body: &[Stmt]) {
        fn collect(stmts: &[Stmt], out: &mut Vec<StaticVar>) {
            for st in stmts {
                if let StmtKind::Static(vars) = &st.kind {
                    out.extend(vars.iter().cloned());
                }
            }
        }
        let mut vars = Vec::new();
        collect(body, &mut vars);
        for sv in vars {
            let name = String::from_utf8_lossy(&sv.name).into_owned();
            if self.hoisted_statics.contains(&name) {
                continue;
            }
            self.hoisted_statics.insert(name.clone());
            let cv = self.cv(&name);
            let id = self.next_static_id;
            self.next_static_id += 1;
            let init = sv.init.as_ref().map(|e| self.expr(e));
            self.ops.emit_static(cv, id, init);
        }
    }

    fn cv(&mut self, name: &str) -> Operand {
        let slot = match self.cv.iter().position(|n| n == name) {
            Some(i) => i as u32,
            None => {
                self.cv.push(name.to_string());
                (self.cv.len() - 1) as u32
            }
        };
        Operand::Cvs(slot)
    }

    fn emit(&mut self, kind: OpKind, op1: Operand, op2: Option<Operand>, result: Option<Operand>) -> usize {
        let i = self.ops.emit(kind, Some(op1), op2, result);
        self.ops.ops[i].line = self.current_line;
        i
    }

    fn stmt(&mut self, s: &Stmt) {
        self.current_line = s.line;
        match &s.kind {
            StmtKind::Expr(e) => {
                // calls whose result is discarded can trigger #[\NoDiscard]
                let v = self.expr_to(e);
                let is_call = matches!(
                    e.kind,
                    ExprKind::Call(..)
                        | ExprKind::MethodCall(..)
                        | ExprKind::NullsafeMethodCall(..)
                        | ExprKind::StaticCall(..)
                );
                if is_call {
                    if let crate::Operand::Tmp(i) = v {
                        // find the trailing call op writing this tmp
                        for op in self.ops.ops.iter_mut().rev() {
                            match op.result {
                                Some(crate::Operand::Tmp(j)) if j == i => {
                                    op.discard = true;
                                    break;
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
            StmtKind::Echo(exprs) => {
                for e in exprs {
                    let v = self.expr_to(e);
                    self.emit(OpKind::Echo, v, None, None);
                }
            }
            StmtKind::If { branches, else_body } => {
                let mut end_jumps = Vec::new();
                for (i, b) in branches.iter().enumerate() {
                    let cond = self.expr_to(&b.cond);
                    let jz = self.emit(OpKind::JmpZEx, cond, None, None);
                    for st in &b.body {
                        self.stmt(st);
                    }
                    let is_last = i + 1 == branches.len() && else_body.is_none();
                    if !is_last {
                        end_jumps.push(self.emit(OpKind::Jmp, Operand::Const(Value::Null), None, None));
                    }
                    let next = self.ops.ops.len();
                    if let Some(op) = self.ops.ops.get_mut(jz) {
                        op.jump = Some(next);
                    }
                }
                if let Some(eb) = else_body {
                    for st in eb {
                        self.stmt(st);
                    }
                }
                let end = self.ops.ops.len();
                for j in end_jumps {
                    if let Some(op) = self.ops.ops.get_mut(j) {
                        op.jump = Some(end);
                    }
                }
            }
            StmtKind::While(cond, body) => {
                let start = self.ops.ops.len();
                self.loop_headers.push(start);
                self.break_stack.push(Vec::new());
                self.continue_stack.push(Vec::new());
                let c = self.expr_to(cond);
                let jz = self.emit(OpKind::JmpZEx, c, None, None);
                for st in body {
                    self.stmt(st);
                }
                self.emit(OpKind::Jmp, Operand::Const(Value::Null), None, None);
                let last = self.ops.ops.len() - 1;
                if let Some(op) = self.ops.ops.get_mut(last) {
                    op.jump = Some(start);
                }
                let end = self.ops.ops.len();
                if let Some(op) = self.ops.ops.get_mut(jz) {
                    op.jump = Some(end);
                }
                for j in self.break_stack.pop().unwrap() {
                    if let Some(op) = self.ops.ops.get_mut(j) {
                        op.jump = Some(end);
                    }
                }
                for j in self.continue_stack.pop().unwrap() {
                    if let Some(op) = self.ops.ops.get_mut(j) {
                        op.jump = Some(start);
                    }
                }
                self.loop_headers.pop();
            }
            StmtKind::DoWhile(body, cond) => {
                let start = self.ops.ops.len();
                self.loop_headers.push(start);
                self.break_stack.push(Vec::new());
                self.continue_stack.push(Vec::new());
                for st in body {
                    self.stmt(st);
                }
                let c = self.expr_to(cond);
                self.emit(OpKind::JmpNz, c, None, None);
                let last = self.ops.ops.len() - 1;
                if let Some(op) = self.ops.ops.get_mut(last) {
                    op.jump = Some(start);
                }
                let end = self.ops.ops.len();
                for j in self.break_stack.pop().unwrap() {
                    if let Some(op) = self.ops.ops.get_mut(j) {
                        op.jump = Some(end);
                    }
                }
                for j in self.continue_stack.pop().unwrap() {
                    if let Some(op) = self.ops.ops.get_mut(j) {
                        op.jump = Some(start);
                    }
                }
                self.loop_headers.pop();
            }
            StmtKind::For { init, cond, step, body } => {
                for e in init {
                    self.expr_to(e);
                }
                let start = self.ops.ops.len();
                self.loop_headers.push(start);
                self.break_stack.push(Vec::new());
                self.continue_stack.push(Vec::new());
                let mut jz = None;
                if !cond.is_empty() {
                    // evaluate conjunction of all conds
                    let mut last = None;
                    for e in cond {
                        let c = self.expr_to(e);
                        last = Some(c);
                    }
                    if let Some(c) = last {
                        jz = Some(self.emit(OpKind::JmpZEx, c, None, None));
                    }
                }
                for st in body {
                    self.stmt(st);
                }
                let cont_at = self.ops.ops.len();
                for e in step {
                    self.expr_to(e);
                }
                self.emit(OpKind::Jmp, Operand::Const(Value::Null), None, None);
                let jmp_back = self.ops.ops.len() - 1;
                if let Some(op) = self.ops.ops.get_mut(jmp_back) {
                    op.jump = Some(start);
                }
                let end = self.ops.ops.len();
                if let Some(jz) = jz {
                    if let Some(op) = self.ops.ops.get_mut(jz) {
                        op.jump = Some(end);
                    }
                }
                for j in self.break_stack.pop().unwrap() {
                    if let Some(op) = self.ops.ops.get_mut(j) {
                        op.jump = Some(end);
                    }
                }
                for j in self.continue_stack.pop().unwrap() {
                    if let Some(op) = self.ops.ops.get_mut(j) {
                        op.jump = Some(cont_at);
                    }
                }
                self.loop_headers.pop();
            }
            StmtKind::Static(vars) => {
                for sv in vars {
                    let name = String::from_utf8_lossy(&sv.name).into_owned();
                    if self.hoisted_statics.contains(&name) {
                        continue;
                    }
                    let cv = self.cv(&name);
                    let id = self.next_static_id;
                    self.next_static_id += 1;
                    let init = sv.init.as_ref().map(|e| self.expr(e));
                    self.ops.emit_static(cv.clone(), id, init);
                }
            }
            StmtKind::Global(vars) => {
                for v in vars {
                    let cv = match &v.kind {
                        ExprKind::Var(n) => {
                            self.cv(&String::from_utf8_lossy(n).into_owned())
                        }
                        _ => self.expr(v),
                    };
                    self.emit(OpKind::BindGlobal, cv, None, None);
                }
            }
            StmtKind::Unset(vars) => {
                for v in vars {
                    match &v.kind {
                        // unset($a[k]): base + key operands
                        ExprKind::Dim(base, Some(k)) => {
                            let b = self.expr(base);
                            let ki = self.expr(k);
                            self.emit(OpKind::UnsetOp, b, Some(ki), None);
                        }
                        // unset($$x / ${'i'}): resolve the name, null the slot
                        ExprKind::VarVar(inner) => {
                            let n = self.expr(inner);
                            self.emit(
                                OpKind::StoreVar,
                                n,
                                Some(Operand::Const(Value::Null)),
                                None,
                            );
                        }
                        _ => {
                            let target = self.expr(v);
                            self.emit(OpKind::UnsetOp, target, None, None);
                        }
                    }
                }
            }
            StmtKind::Try { body, catches, finally: fin } => {
                // Compile as: TryBegin(handlers); body; TryEnd; Jmp(finally/end);
                //   per catch: [handler target] bind var; body; Jmp(after);
                //   finally; end.
                self.break_stack.push(Vec::new());
                // handler targets are patched after bodies are known
                let mut handler_placeholders: Vec<usize> = Vec::new();
                let try_begin = self.emit(OpKind::TryBegin, Operand::Const(Value::Null), None, None);
                for st in body {
                    self.stmt(st);
                }
                self.emit(OpKind::TryEnd, Operand::Const(Value::Null), None, None);
                let skip_catches = self.emit(OpKind::Jmp, Operand::Const(Value::Null), None, None);
                let mut catch_info: Vec<(String, Vec<String>)> = Vec::new();
                let mut catch_end_jmps: Vec<usize> = Vec::new();
                for c in catches {
                    // bind exception to the catch var via CatchBind
                    let vname = c
                        .var
                        .as_ref()
                        .map(|n| String::from_utf8_lossy(n).into_owned())
                        .unwrap_or_default();
                    let types: Vec<String> = c
                        .types
                        .iter()
                        .map(|t| String::from_utf8_lossy(&t.text).into_owned())
                        .collect();
                    catch_info.push((vname.clone(), types));
                    let h = self.emit(OpKind::CatchBind, Operand::Const(Value::str(vname.clone())), None, None);
                    handler_placeholders.push(h);
                    for st in &c.body {
                        self.stmt(st);
                    }
                    // end of a matched catch body: jump past the remaining
                    // handlers (falling through would re-dispatch them)
                    let end_of_catch = self.emit(OpKind::Jmp, Operand::Const(Value::Null), None, None);
                    catch_end_jmps.push(end_of_catch);
                }
                let after_catches = self.emit(OpKind::Jmp, Operand::Const(Value::Null), None, None);
                let finally_at = self.ops.ops.len();
                if let Some(fin) = fin {
                    for st in fin {
                        self.stmt(st);
                    }
                    // after finally: rethrow any pending exception
                    self.emit(OpKind::RethrowPending, Operand::Const(Value::Null), None, None);
                }
                let end = self.ops.ops.len();
                // record the finally location on the TryBegin op (op2)
                let has_finally = fin.is_some();
                if let Some(op) = self.ops.ops.get_mut(try_begin) {
                    if has_finally {
                        op.op2 = Some(Operand::Const(Value::Int(finally_at as i64)));
                    }
                }
                if let Some(op) = self.ops.ops.get_mut(skip_catches) {
                    op.jump = Some(finally_at);
                }
                if let Some(op) = self.ops.ops.get_mut(after_catches) {
                    op.jump = Some(end);
                }
                for j in catch_end_jmps {
                    if let Some(op) = self.ops.ops.get_mut(j) {
                        op.jump = Some(end);
                    }
                }
                // patch TryBegin's jump to the first CatchBind handler
                if let Some(op) = self.ops.ops.get_mut(try_begin) {
                    op.jump = Some(handler_placeholders.first().copied().unwrap_or(end));
                }
                // CatchBind ops carry type lists via args
                for (i, h) in handler_placeholders.iter().enumerate() {
                    let types = catch_info[i].1.clone();
                    if let Some(op) = self.ops.ops.get_mut(*h) {
                        op.args = types.into_iter().map(|t| Operand::Const(Value::str(t))).collect();
                    }
                }
                for j in self.break_stack.pop().unwrap() {
                    if let Some(op) = self.ops.ops.get_mut(j) {
                        op.jump = Some(end);
                    }
                }
            }
            StmtKind::Goto(name) => {
                let lname = String::from_utf8_lossy(name).into_owned();
                // always emit a Jmp; patch now (backward) or later (forward)
                let i = self.emit(OpKind::Jmp, Operand::Const(Value::Null), None, None);
                if let Some(&t) = self.labels.get(&lname) {
                    if let Some(op) = self.ops.ops.get_mut(i) {
                        op.jump = Some(t);
                    }
                } else {
                    self.goto_fixups.push((lname, i));
                }
            }
            StmtKind::Label(name) => {
                let here = self.ops.ops.len();
                let lname = String::from_utf8_lossy(name).into_owned();
                self.labels.insert(lname.clone(), here);
                // backpatch forward gotos to this label
                let idxs: Vec<usize> = self
                    .goto_fixups
                    .iter()
                    .filter(|(n, _)| *n == lname)
                    .map(|(_, i)| *i)
                    .collect();
                self.goto_fixups.retain(|(n, _)| *n != lname);
                for idx in idxs {
                    if let Some(op) = self.ops.ops.get_mut(idx) {
                        op.jump = Some(here);
                    }
                }
            }
            StmtKind::Break(n) => {
                let j = self.emit(OpKind::Jmp, Operand::Const(Value::Null), None, None);
                // break N targets the Nth enclosing loop (default 1)
                let depth = n.as_ref().map(|e| match &e.kind {
                    ExprKind::Int(i) => (*i).max(1) as usize,
                    _ => 1,
                }).unwrap_or(1);
                let idx = self.break_stack.len().checked_sub(depth).unwrap_or(0);
                if let Some(level) = self.break_stack.get_mut(idx) {
                    level.push(j);
                } else if let Some(level) = self.break_stack.last_mut() {
                    level.push(j);
                }
            }
            StmtKind::Continue(n) => {
                let j = self.emit(OpKind::Jmp, Operand::Const(Value::Null), None, None);
                let depth = n.as_ref().map(|e| match &e.kind {
                    ExprKind::Int(i) => (*i).max(1) as usize,
                    _ => 1,
                }).unwrap_or(1);
                let idx = self.continue_stack.len().checked_sub(depth).unwrap_or(0);
                if let Some(level) = self.continue_stack.get_mut(idx) {
                    level.push(j);
                } else if let Some(level) = self.continue_stack.last_mut() {
                    level.push(j);
                }
            }
            StmtKind::Return(e) => {
                let v = e.as_ref().map(|e| self.expr_to(e)).unwrap_or(Operand::Const(Value::Null));
                self.emit(OpKind::Return, v, None, None);
            }
            StmtKind::Declare(directives, _) => {
                for d in directives {
                    if d.name == b"strict_types" {
                        // the value is Int(1)/Int(0)
                        if let ExprKind::Int(v) = &d.value.kind {
                            self.strict_types = *v == 1;
                        }
                    }
                }
            }
            StmtKind::Class(c) if c.kind == ClassKind::Enum => self.compile_enum(c),
            StmtKind::Class(c) => self.compile_class(c),
            StmtKind::Function(f) => {
                // compile the body into a separate op array with fresh state
                let mut fc = Compiler::new();
                fc.next_static_id = self.next_static_id;
                fc.fn_name = String::from_utf8_lossy(&f.name).into_owned();
                for st in &f.body {
                    fc.stmt(st);
                }
                self.next_static_id = fc.next_static_id;
                fc.ops.emit(OpKind::Return, Some(Operand::Const(Value::Null)), None, None);
                let name = String::from_utf8_lossy(&f.name).into_owned();
                let params = f
                    .params
                    .iter()
                    .map(|p| String::from_utf8_lossy(&p.name).into_owned())
                    .collect();
                let types = f.params.iter().map(|p| param_type(&p.ty)).collect();
                let by_ref = f.params.iter().map(|p| p.by_ref).collect();
                let variadic_idx = f.params.iter().position(|p| p.variadic);
                let defaults = f
                    .params
                    .iter()
                    .map(|p| p.default.as_ref().and_then(|d| default_value(self, d)))
                    .collect();
                let saw_yield = fc.saw_yield;
                let ret_ty = param_type(&f.return_type);
                let mut ops = fc.ops;
                ops.cv_names = fc.cv;
                let fname = String::from_utf8_lossy(&f.name).into_owned();
                self.functions.insert(name, crate::Function { name: fname, file: self.filename.clone(), ret_by_ref: f.by_ref, ops, params, types, defaults, by_ref, is_generator: saw_yield, strict_types: self.fstrict(), return_type: ret_ty, visibility: 0, is_static: false, variadic_idx, attrs: compile_attrs(self, &f.attrs) });
                // nested declarations (function/class inside a body) register
                // with the enclosing program: PHP binds them when execution
                // reaches the declaration, compile-time binding is a superset
                for (n, fun) in fc.functions {
                    self.functions.entry(n).or_insert(fun);
                }
                for (n, cd) in fc.classes {
                    self.classes.entry(n).or_insert(cd);
                }
                for (n, ed) in fc.enums {
                    self.enums.entry(n).or_insert(ed);
                }
            }
            StmtKind::Foreach { subject, key, value, by_ref, body } => {
                self.break_stack.push(Vec::new());
                self.continue_stack.push(Vec::new());
                // FE_RESET / FE_FETCH pattern: iterator state lives in a TMP
                // holding the array (position via a second counter TMP).
                let subj = self.expr(subject);
                let arr = self.tmp();
                self.emit(OpKind::Assign, arr.clone(), Some(subj.clone()), None);
                // FE_RESET over an object calls rewind() once
                self.emit(OpKind::ObjRewind, arr.clone(), None, None);
                let pos = self.tmp();
                self.emit(
                    OpKind::Assign,
                    pos.clone(),
                    Some(Operand::Const(Value::Int(0))),
                    None,
                );
                let start = self.ops.ops.len();
                // by-ref value over a plain variable: fetch the element as a
                // Ref cell of the subject's own array (writes alias back)
                let ref_base = if *by_ref
                    && matches!(value.kind, ExprKind::Var(_))
                    && matches!(&subj, Operand::Cvs(_))
                {
                    Some(subj.clone())
                } else {
                    None
                };
                // validity probe FIRST (iterator valid() precedes current());
                // op1 = subject, op2 = pos
                let valid = self.tmp();
                self.emit(OpKind::GenValid, arr.clone(), Some(pos.clone()), Some(valid.clone()));
                let jz = self.emit(OpKind::JmpZEx, valid, None, None);
                // FetchElem: value = arr[pos] (or one generator step)
                let t = self.tmp();
                match (&ref_base, &value.kind) {
                    (Some(base), ExprKind::Var(_)) => {
                        self.emit(
                            OpKind::FetchElemRef,
                            base.clone(),
                            Some(pos.clone()),
                            Some(t.clone()),
                        );
                    }
                    _ => {
                        self.emit(OpKind::FetchElem, arr.clone(), Some(pos.clone()), Some(t.clone()));
                    }
                }
                // generators: a null fetch means the frame returned — skip
                // the body (matches the pre-reorder element-based validity)
                let alive = self.tmp();
                self.emit(OpKind::GenAlive, arr.clone(), Some(t.clone()), Some(alive.clone()));
                let jz2 = self.emit(OpKind::JmpZEx, alive, None, None);
                // bind key/value CVs
                if let Some(k) = key {
                    let kidx = self.expr(k);
                    // by-ref loops read the live CV (the body may append)
                    let ksrc = ref_base.clone().unwrap_or_else(|| arr.clone());
                    self.emit(OpKind::FetchKey, ksrc, Some(pos.clone()), Some(kidx));
                }
                // value binding; a list literal destructure the element
                match &value.kind {
                    ExprKind::Array(_, items) if is_destructure_target(items) => {
                        // bind each target from t[key]
                        for (idx, item) in items.iter().enumerate() {
                            let Some(it) = item else { continue };
                            let key = match &it.key {
                                Some(k) => self.expr(k),
                                None => Operand::Const(Value::Int(idx as i64)),
                            };
                            let elem = self.tmp();
                            self.emit(OpKind::FetchDimR, t.clone(), Some(key), Some(elem.clone()));
                            self.assign(&it.value, elem);
                        }
                    }
                    _ => {
                        match (&value.kind, ref_base.is_some()) {
                            // by-ref value: alias the element cell (a plain
                            // Assign would deref the tmp through load())
                            (_, true) => {
                                let v = self.expr(value);
                                self.emit(OpKind::MakeRef, v, Some(t), None);
                            }
                            // plain variable target
                            (ExprKind::Var(_), false) => {
                                let v = self.expr(value);
                                self.emit(OpKind::Assign, v, Some(t), None);
                            }
                            // lvalue targets like $b[0] receive each element
                            _ => {
                                self.assign(value, t);
                            }
                        }
                    }
                }
                for st in body {
                    self.stmt(st);
                }
                // pos++ (op2 = subject so iterator objects can advance)
                let cont_at = self.ops.ops.len();
                self.emit(OpKind::PostIncOp, pos.clone(), Some(arr.clone()), Some(pos.clone()));
                self.emit(OpKind::Jmp, Operand::Const(Value::Null), None, None);
                let back = self.ops.ops.len() - 1;
                if let Some(op) = self.ops.ops.get_mut(back) {
                    op.jump = Some(start);
                }
                // by-ref loop exit: fold the subject array's unaliased cells
                // (a `break` skips the per-fetch fold in FetchElemRef).
                // Emitted at `end` so the jz/break targets land on it.
                let end = self.ops.ops.len();
                if let Some(base) = ref_base {
                    self.emit(OpKind::FoldCells, base, None, None);
                }
                if let Some(op) = self.ops.ops.get_mut(jz) {
                    op.jump = Some(end);
                }
                if let Some(op) = self.ops.ops.get_mut(jz2) {
                    op.jump = Some(end);
                }
                for j in self.break_stack.pop().unwrap() {
                    if let Some(op) = self.ops.ops.get_mut(j) {
                        op.jump = Some(end);
                    }
                }
                for j in self.continue_stack.pop().unwrap() {
                    if let Some(op) = self.ops.ops.get_mut(j) {
                        op.jump = Some(cont_at);
                    }
                }
            }
            StmtKind::Switch(subject, cases) => {
                // Layout: for each case, `t == cond`; JmpZ(next test); Jmp(body_i).
                // All tests precede all bodies; failure falls to default/end.
                self.break_stack.push(Vec::new());
                let subj = self.expr(subject);
                let t = self.tmp();
                self.emit(OpKind::Assign, t.clone(), Some(subj), None);
                let mut jzs: Vec<usize> = Vec::new();      // failure jumps
                let mut to_body: Vec<Option<usize>> = Vec::new(); // success jumps
                let mut default_idx = None;
                for (ci, c) in cases.iter().enumerate() {
                    match &c.cond {
                        Some(cond) => {
                            let cv = self.expr(cond);
                            let eq = self.tmp();
                            self.emit(OpKind::IsEqual, t.clone(), Some(cv), Some(eq.clone()));
                            jzs.push(self.emit(OpKind::JmpZEx, eq, None, None));
                            to_body.push(Some(self.emit(OpKind::Jmp, Operand::Const(Value::Null), None, None)));
                        }
                        None => {
                            default_idx = Some(ci);
                            jzs.push(usize::MAX); // never patched via jzs
                            to_body.push(None);
                        }
                    }
                }
                // all tests failed: default body or end
                let fail_end = self.emit(OpKind::Jmp, Operand::Const(Value::Null), None, None);
                // bodies
                let mut body_at: Vec<Option<usize>> = Vec::new();
                for c in cases {
                    body_at.push(Some(self.ops.ops.len()));
                    for st in &c.body {
                        self.stmt(st);
                    }
                }
                let end = self.ops.ops.len();
                // patch success jumps
                for (i, j) in to_body.iter().enumerate() {
                    if let Some(j) = j {
                        let target = body_at[i].unwrap_or(end);
                        if let Some(op) = self.ops.ops.get_mut(*j) {
                            op.jump = Some(target);
                        }
                    }
                }
                // patch failure jumps: test i fails -> test i+1 (jzs[i+1]-1 == its JmpZEx,
                // whose IsEqual is one before); simpler: point at the next test's JmpZEx
                for (i, j) in jzs.iter().enumerate() {
                    if *j == usize::MAX {
                        continue;
                    }
                    let target = if i + 1 < jzs.len() {
                        // next real test: find next non-MAX jz, its IsEqual index
                        let mut k = i + 1;
                        while k < jzs.len() && jzs[k] == usize::MAX {
                            k += 1;
                        }
                        if k < jzs.len() { jzs[k] - 1 } else { usize::MAX }
                    } else {
                        usize::MAX
                    };
                    let target = if target == usize::MAX {
                        // no further test: default body if any, else end
                        match default_idx {
                            Some(di) => body_at[di].unwrap_or(end),
                            None => end,
                        }
                    } else {
                        target
                    };
                    if let Some(op) = self.ops.ops.get_mut(*j) {
                        op.jump = Some(target);
                    }
                }
                // last failure jump target
                if let Some(op) = self.ops.ops.get_mut(fail_end) {
                    let target = match default_idx {
                        Some(di) => body_at[di].unwrap_or(end),
                        None => end,
                    };
                    op.jump = Some(target);
                }
                for j in self.break_stack.pop().unwrap() {
                    if let Some(op) = self.ops.ops.get_mut(j) {
                        op.jump = Some(end);
                    }
                }
            }
            StmtKind::InlineHtml(b) => {
                // raw output between code blocks (also handles the `?>` EOL
                // chunk: the lexer strips the newline directly after ?>)
                self.emit(
                    OpKind::Echo,
                    Operand::Const(Value::Str(PhpStr::new(b.clone()))),
                    None,
                    None,
                );
            }
            StmtKind::Nop => {}
            other => {
                // Not yet compiled: emit a runtime "not supported" error via Nop.
                let _ = other;
            }
        }
    }

    fn expr_to(&mut self, e: &Expr) -> Operand {
        self.expr(e)
    }

    fn expr(&mut self, e: &Expr) -> Operand {
        let line = e.line;
        self.current_line = line;
        match &e.kind {
            ExprKind::Int(i) => Operand::Const(Value::Int(*i)),
            ExprKind::Float(f) => Operand::Const(Value::Float(*f)),
            ExprKind::Str(s) => Operand::Const(Value::Str(PhpStr::new(s.clone()))),
            other => self.expr2(other, e, line),
        }
    }

    fn expr2(&mut self, kind: &ExprKind, e: &Expr, line: u32) -> Operand {
        let _ = (e, line);
        match kind {
            ExprKind::Binary(op, l, r) => {
                let a = self.expr(l);
                let b = self.expr(r);
                let t = self.tmp();
                let opcode = binop_kind(*op);
                self.emit(opcode, a, Some(b), Some(t.clone()));
                t
            }
            ExprKind::And(l, r) => {
                // short-circuit
                let a = self.expr(l);
                let t = self.tmp();
                let b = self.emit(OpKind::Bool, a, None, Some(t.clone()));
                let _ = b;
                let jz = self.emit(OpKind::JmpZEx, t.clone(), None, None);
                let b = self.expr(r);
                self.emit(OpKind::Bool, b, None, Some(t.clone()));
                let next = self.ops.ops.len();
                if let Some(op) = self.ops.ops.get_mut(jz) {
                    op.jump = Some(next);
                }
                t
            }
            ExprKind::Or(l, r) => {
                // short-circuit: if a is truthy skip evaluating b
                let a = self.expr(l);
                let t = self.tmp();
                self.emit(OpKind::Bool, a, None, Some(t.clone()));
                // truthy -> jump past the b evaluation with t already true
                let jnz = self.emit(OpKind::JmpNzEx, t.clone(), None, None);
                let b = self.expr(r);
                self.emit(OpKind::Bool, b, None, Some(t.clone()));
                let next = self.ops.ops.len();
                if let Some(op) = self.ops.ops.get_mut(jnz) {
                    op.jump = Some(next);
                }
                t
            }
            ExprKind::Unary(UnaryOp::BoolNot, x) => {
                let a = self.expr(x);
                let t = self.tmp();
                self.emit(OpKind::BoolNot, a, None, Some(t.clone()));
                t
            }
            ExprKind::Unary(UnaryOp::Minus, x) => {
                let a = self.expr(x);
                let t = self.tmp();
                self.emit(OpKind::UnaryMinus, a, None, Some(t.clone()));
                t
            }
            ExprKind::Unary(UnaryOp::Plus, x) => self.expr(x),
            ExprKind::Unary(UnaryOp::BitNot, x) => {
                let a = self.expr(x);
                let t = self.tmp();
                self.emit(OpKind::BitNot, a, None, Some(t.clone()));
                t
            }
            ExprKind::Assign(target, value) => {
                // zend: dim indices / prop object expressions evaluate before
                // the RHS; cached so assign() doesn't re-evaluate them.
                let mark = self.idx_cache.len();
                self.prepare_lhs(target);
                let v = self.expr(value);
                let r = self.assign(target, v);
                self.idx_cache.truncate(mark);
                r
            }
            ExprKind::AssignRef(target, value) => {
                let t = self.assign_target(target);
                let v = self.assign_target(value);
                self.emit(OpKind::MakeRef, t.clone(), Some(v), None);
                // the expression yields the target variable (a reference):
                // `f($b =& $a)` passes it by ref
                t
            }
            ExprKind::Var(name) => self.cv(&String::from_utf8_lossy(name).into_owned()),
            ExprKind::VarVar(inner) => {
                let n = self.expr(inner);
                let t = self.tmp();
                self.emit(OpKind::FetchVar, n, None, Some(t.clone()));
                t
            }
            ExprKind::Encaps(parts) => {
                // interpolate: build concat chain of stringified parts
                let mut acc: Option<Operand> = None;
                for part in parts {
                    let p = match part {
                        // literal chunks of interpolated strings need escape decoding
                        // (the parser stores them raw)
                        EncapsPart::Lit(l) => Operand::Const(Value::Str(PhpStr::new(
                            unescape_double(l, 0),
                        ))),
                        EncapsPart::Expr(e) => {
                            let v = self.expr(e);
                            let t = self.tmp();
                            // Cast-to-string opcode: reuse Concat with empty? cleaner:
                            // emit ToString via UnaryPlus? Add a dedicated op below.
                            self.emit(OpKind::CastString, v, None, Some(t.clone()));
                            t
                        }
                    };
                    acc = Some(match acc {
                        None => p,
                        Some(a) => {
                            let t = self.tmp();
                            self.emit(OpKind::Concat, a, Some(p), Some(t.clone()));
                            t
                        }
                    });
                }
                acc.unwrap_or(Operand::Const(Value::Str(PhpStr::new(Vec::new()))))
            }
            ExprKind::Dim(base, idx) => {
                let b = self.expr_cached(base);
                let i = match idx {
                    Some(e) => self.expr_cached(e),
                    None => Operand::Const(Value::Null),
                };
                let t = self.tmp();
                let kind = if self.silent_dims > 0 {
                    OpKind::FetchDimIs
                } else {
                    OpKind::FetchDimR
                };
                self.emit(kind, b, Some(i), Some(t.clone()));
                t
            }
            ExprKind::Array(_, items) => {
                let arr = self.tmp();
                self.emit(OpKind::InitArray, Operand::Const(Value::Null), None, Some(arr.clone()));
                for item in items.iter().flatten() {
                    let v = self.expr(&item.value);
                    match &item.key {
                        Some(k) => {
                            let k = self.expr(k);
                            self.emit(OpKind::AddArrayElement, v, Some(k), Some(arr.clone()));
                        }
                        None => {
                            self.emit(OpKind::AddArrayElement, v, None, Some(arr.clone()));
                        }
                    }
                }
                arr
            }
            ExprKind::PreInc(x) => {
                let mark = self.idx_cache.len();
                self.prepare_lhs(x);
                let v = self.expr(x);
                let t = self.tmp();
                self.emit(OpKind::Add, v, Some(Operand::Const(Value::Int(1))), Some(t.clone()));
                self.assign_back(x, t.clone());
                self.idx_cache.truncate(mark);
                t
            }
            ExprKind::PreDec(x) => {
                let mark = self.idx_cache.len();
                self.prepare_lhs(x);
                let v = self.expr(x);
                let t = self.tmp();
                self.emit(OpKind::Sub, v, Some(Operand::Const(Value::Int(1))), Some(t.clone()));
                self.assign_back(x, t.clone());
                self.idx_cache.truncate(mark);
                t
            }
            ExprKind::PostInc(x) => {
                let mark = self.idx_cache.len();
                self.prepare_lhs(x);
                let v = self.expr(x);
                let t = self.tmp();
                // post semantics: the expression yields the OLD value
                self.emit(OpKind::Assign, t.clone(), Some(v), None);
                let t2 = self.tmp();
                self.emit(
                    OpKind::Add,
                    t.clone(),
                    Some(Operand::Const(Value::Int(1))),
                    Some(t2.clone()),
                );
                self.assign_back(x, t2);
                self.idx_cache.truncate(mark);
                t
            }
            ExprKind::PostDec(x) => {
                let mark = self.idx_cache.len();
                self.prepare_lhs(x);
                let v = self.expr(x);
                let t = self.tmp();
                self.emit(OpKind::Assign, t.clone(), Some(v), None);
                let t2 = self.tmp();
                self.emit(
                    OpKind::Sub,
                    t.clone(),
                    Some(Operand::Const(Value::Int(1))),
                    Some(t2.clone()),
                );
                self.assign_back(x, t2);
                self.idx_cache.truncate(mark);
                t
            }
            ExprKind::Call(callee, args) => {
                // first-class callable `add(...)` → MakeFcc
                if args.is_none() {
                    let callee_op = match &callee.kind {
                        ExprKind::Name(n) => Operand::Const(Value::Str(PhpStr::new(n.text.clone()))),
                        ExprKind::Const(n) => Operand::Const(Value::Str(PhpStr::new(n.text.clone()))),
                        _ => self.expr(callee),
                    };
                    let t = self.tmp();
                    self.emit(OpKind::MakeFcc, callee_op, Some(Operand::Const(Value::str(String::new()))), Some(t.clone()));
                    return t;
                }
                let (argv, arg_refs, arg_paths): (Vec<Operand>, _, _) = match args {
                    Some(list) => compile_args(self, list),
                    None => (Vec::new(), Vec::new(), Vec::new()),
                };
                let arg_names: Vec<Option<String>> = match args {
                    Some(list) => list
                        .iter()
                        .map(|a| {
                            a.name
                                .as_ref()
                                .map(|n| String::from_utf8_lossy(n).into_owned())
                        })
                        .collect(),
                    None => Vec::new(),
                };
                let spread: Vec<bool> = match args {
                    Some(list) => list.iter().map(|a| a.unpack).collect(),
                    None => Vec::new(),
                };
                let t = self.tmp();
                // simple name call vs dynamic callee (closure variable)
                let callee_op = match &callee.kind {
                    ExprKind::Name(n) => {
                        Operand::Const(Value::Str(PhpStr::new(n.text.clone())))
                    }
                    ExprKind::Const(n) => Operand::Const(Value::Str(PhpStr::new(n.text.clone()))),
                    _ => self.expr(callee),
                };
                self.ops.ops.push(crate::Op {
                    kind: OpKind::DoFcalls,
                    op1: Some(callee_op),
                    op2: None,
                    result: Some(t.clone()),
                    args: argv,
                    arg_names,
                    arg_refs,
                    arg_paths,
                    spread,
                    jump: None,
                    line: self.current_line,
                    discard: false,
                });
                t
            }
            ExprKind::Conditional(c, m, e) => {
                let cond = self.expr(c);
                let cond_keep = cond.clone();
                let t = self.tmp();
                let jz = self.emit(OpKind::JmpZEx, cond, None, Some(t.clone()));
                let a = match m {
                    Some(mid) => self.expr(mid),
                    None => cond_keep, // `?:` reuses the condition value
                };
                self.emit(OpKind::Assign, t.clone(), Some(a), None);
                let jmp = self.emit(OpKind::Jmp, Operand::Const(Value::Null), None, None);
                let else_at = self.ops.ops.len();
                if let Some(op) = self.ops.ops.get_mut(jz) {
                    op.jump = Some(else_at);
                }
                let b = self.expr(e);
                self.emit(OpKind::Assign, t.clone(), Some(b), None);
                let end = self.ops.ops.len();
                if let Some(op) = self.ops.ops.get_mut(jmp) {
                    op.jump = Some(end);
                }
                t
            }
            ExprKind::Cast(kind, x) => {
                let v = self.expr(x);
                let t = self.tmp();
                let opcode = match kind {
                    CastKind::Int => OpKind::CastInt,
                    CastKind::Float => OpKind::CastFloat,
                    CastKind::String => OpKind::CastString,
                    CastKind::Bool => OpKind::CastBool,
                    CastKind::Array | CastKind::Object | CastKind::Null => OpKind::Nop,
                };
                if opcode == OpKind::Nop {
                    t
                } else {
                    self.emit(opcode, v, None, Some(t.clone()));
                    t
                }
            }
            ExprKind::Silence(inner) => {
                // @expr: suppress diagnostics while evaluating expr
                self.emit(OpKind::BeginSilence, Operand::Const(Value::Null), None, None);
                let v = self.expr(inner);
                self.emit(OpKind::EndSilence, Operand::Const(Value::Null), None, None);
                v
            }
            ExprKind::AssignOp(op, target, value) => {
                // compound assignment: desugar to op(target, value) then assign.
                // RW: the container fetch and the store share one index
                // evaluation (zend FETCH_DIM_RW + ASSIGN_DIM_OP).
                let mark = self.idx_cache.len();
                self.prepare_lhs(target);
                let cur = self.expr(target);
                let v = self.expr(value);
                let t = self.tmp();
                let opcode = binop_kind(*op);
                self.emit(opcode, cur, Some(v), Some(t.clone()));
                self.assign_back(target, t.clone());
                self.idx_cache.truncate(mark);
                t
            }
            ExprKind::Match(subject, arms) => {
                // Lowered to a cond chain in the interp via chained ternaries:
                // match(s, arms) ≡ (s === c11 || s === c12) ? b1 : (s === c21 ? b2 : default)
                let expr_tail: Option<&Expr> = None;
                // build from the last arm backwards
                let mut acc: Option<php_ast::Expr> = None;
                for arm in arms.iter().rev() {
                    let body = arm.body.clone();
                    let arm_expr = match &arm.conds {
                        Some(conds) => {
                            // cond = c1 || c2 || ...
                            let mut cond: Option<php_ast::Expr> = None;
                            for c in conds {
                                let cmp = php_ast::Expr {
                                    kind: php_ast::ExprKind::Binary(
                                        php_ast::BinOp::Identical,
                                        subject.clone(),
                                        Box::new(c.clone()),
                                    ),
                                    line: c.line,
                                };
                                cond = Some(match cond {
                                    None => cmp,
                                    Some(prev) => php_ast::Expr {
                                        kind: php_ast::ExprKind::Or(Box::new(prev), Box::new(cmp)),
                                        line: c.line,
                                    },
                                });
                            }
                            php_ast::Expr {
                                kind: php_ast::ExprKind::Conditional(
                                    Box::new(cond.unwrap()),
                                    Some(Box::new(body.clone())),
                                    Box::new(acc.unwrap_or_else(|| php_ast::Expr {
                                        kind: php_ast::ExprKind::Const(php_ast::Name {
                                            kind: php_ast::NameKind::Unqualified,
                                            text: b"null".to_vec(),
                                        }),
                                        line: 0,
                                    })),
                                ),
                                line: body.line,
                            }
                        }
                        None => body, // default arm: replaces the tail
                    };
                    acc = Some(arm_expr);
                    let _ = &expr_tail;
                }
                self.expr(&acc.unwrap())
            }
            ExprKind::Magic(m) => {
                let v = match m {
                    MagicConst::File => Value::Str(PhpStr::new(self.filename.as_bytes().to_vec())),
                    MagicConst::Dir => {
                        let dir = std::path::Path::new(&self.filename)
                            .parent()
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        Value::Str(PhpStr::new(dir.into_bytes()))
                    }
                    MagicConst::Line => Value::Int(e_line_placeholder()),
                    MagicConst::Function => Value::Str(PhpStr::new(self.fn_name.as_bytes().to_vec())),
                    MagicConst::Method => Value::Str(PhpStr::new(self.fn_name.as_bytes().to_vec())),
                    MagicConst::Class => Value::Str(PhpStr::new(self.current_class_name.as_bytes().to_vec())),
                    _ => Value::Str(PhpStr::new(Vec::new())),
                };
                Operand::Const(v)
            }
            ExprKind::New(class, args) => {
                // `new $expr` evaluates the class name at runtime
                let cname = match &class.kind {
                    ExprKind::Name(n) => String::from_utf8_lossy(&n.text).into_owned(),
                    _ => String::new(),
                };
                let (argv, arg_refs, arg_paths): (Vec<Operand>, _, _) = compile_args(self, args);
                let t = self.tmp();
                // dynamic class: evaluate the expression into the name slot
                let class_op = if cname.is_empty() {
                    let c = self.expr(class);
                    let t2 = self.tmp();
                    self.emit(OpKind::CastString, c, None, Some(t2.clone()));
                    Some(t2)
                } else {
                    None
                };
                let i = self.ops.emit_new(&cname, argv, Some(t.clone()), arg_refs);
                if let Some(op) = self.ops.ops.get_mut(i) {
                    op.arg_paths = arg_paths;
                }
                if let Some(op) = self.ops.ops.get_mut(i) {
                    op.line = self.current_line;
                    if let Some(c) = class_op {
                        op.op1 = Some(c);
                    }
                }
                t
            }
            ExprKind::NullsafeMethodCall(obj, name, args) => {
                // obj?->m(...): a null obj short-circuits the call, yielding null
                let o = self.expr(obj);
                let ok = self.tmp();
                self.emit(OpKind::IsNotNull, o.clone(), None, Some(ok.clone()));
                let jz = self.emit(OpKind::JmpZEx, ok, None, None);
                let (argv, arg_refs, arg_paths): (Vec<Operand>, _, _) = match args {
                    Some(list) => compile_args(self, list),
                    None => (Vec::new(), Vec::new(), Vec::new()),
                };
                let mname = match name {
                    MemberName::Ident(b) => String::from_utf8_lossy(b).into_owned(),
                    MemberName::Expr(_) => String::new(),
                };
                let t = self.tmp();
                let names: Vec<Option<String>> = match args {
                    Some(list) => list
                        .iter()
                        .map(|a| a.name.as_ref().map(|n| String::from_utf8_lossy(n).into_owned()))
                        .collect(),
                    None => Vec::new(),
                };
                let spreads: Vec<bool> = match args {
                    Some(list) => list.iter().map(|a| a.unpack).collect(),
                    None => Vec::new(),
                };
                let mi = self.ops.emit_method_call(o, &mname, argv, Some(t.clone()), self.current_line, names, arg_refs, spreads);
                if let Some(op) = self.ops.ops.get_mut(mi) {
                    op.arg_paths = arg_paths;
                }
                let jmp = self.emit(OpKind::Jmp, Operand::Const(Value::Null), None, None);
                let null_at = self.ops.ops.len();
                if let Some(op) = self.ops.ops.get_mut(jz) {
                    op.jump = Some(null_at);
                }
                self.emit(OpKind::Assign, t.clone(), Some(Operand::Const(Value::Null)), None);
                let end = self.ops.ops.len();
                if let Some(op) = self.ops.ops.get_mut(jmp) {
                    op.jump = Some(end);
                }
                t
            }
            ExprKind::MethodCall(obj, name, args) => {
                let o = self.expr(obj);
                let mname = match name {
                    MemberName::Ident(b) => String::from_utf8_lossy(b).into_owned(),
                    MemberName::Expr(_) => String::new(),
                };
                // first-class callable `$o->m(...)`
                if args.is_none() {
                    let t = self.tmp();
                    self.emit(
                        OpKind::MakeFcc,
                        o,
                        Some(Operand::Const(Value::str(mname))),
                        Some(t.clone()),
                    );
                    return t;
                }
                let (argv, arg_refs, arg_paths): (Vec<Operand>, _, _) = match args {
                    Some(list) => compile_args(self, list),
                    None => (Vec::new(), Vec::new(), Vec::new()),
                };
                let names: Vec<Option<String>> = match args {
                    Some(list) => list
                        .iter()
                        .map(|a| a.name.as_ref().map(|n| String::from_utf8_lossy(n).into_owned()))
                        .collect(),
                    None => Vec::new(),
                };
                let t = self.tmp();
                let spreads: Vec<bool> = match args {
                    Some(list) => list.iter().map(|a| a.unpack).collect(),
                    None => Vec::new(),
                };
                let mi = self.ops.emit_method_call(
                    o,
                    &mname,
                    argv,
                    Some(t.clone()),
                    self.current_line,
                    names,
                    arg_refs,
                    spreads,
                );
                if let Some(op) = self.ops.ops.get_mut(mi) {
                    op.arg_paths = arg_paths;
                }
                t
            }
            ExprKind::StaticProp(class, prop) => {
                let cname = match &class.kind {
                    ExprKind::Name(n) => String::from_utf8_lossy(&n.text).into_owned(),
                    _ => String::new(),
                };
                let pname = match &prop.kind {
                    ExprKind::Var(n) => String::from_utf8_lossy(n).into_owned(),
                    _ => String::new(),
                };
                let t = self.tmp();
                self.emit(
                    OpKind::FetchStaticProp,
                    Operand::Const(Value::str(cname)),
                    Some(Operand::Const(Value::str(pname))),
                    Some(t.clone()),
                );
                t
            }
            ExprKind::Prop(obj, name) => {
                let o = self.expr_cached(obj);
                let mname = match name {
                    MemberName::Ident(b) => String::from_utf8_lossy(b).into_owned(),
                    MemberName::Expr(_) => String::new(),
                };
                let t = self.tmp();
                self.emit(OpKind::FetchPropR, o, Some(Operand::Const(Value::str(mname))), Some(t.clone()));
                t
            }
            ExprKind::StaticCall(class, name, args) if args.is_none() => {
                // first-class callable `Cls::m(...)` / `$obj::m(...)`
                let cname = match &class.kind {
                    ExprKind::Name(n) => String::from_utf8_lossy(&n.text).into_owned(),
                    _ => String::new(),
                };
                let mname = match name {
                    MemberName::Ident(b) => String::from_utf8_lossy(b).into_owned(),
                    MemberName::Expr(_) => String::new(),
                };
                // encode as a synthetic "Class::method" callee with empty name
                let t = self.tmp();
                self.emit(
                    OpKind::MakeFcc,
                    Operand::Const(Value::str(format!("{cname}::{mname}"))),
                    Some(Operand::Const(Value::str(String::new()))),
                    Some(t.clone()),
                );
                t
            }
            ExprKind::StaticCall(class, name, args) => {
                // class name: parent/self/static resolved at runtime
                let cname = match &class.kind {
                    ExprKind::Name(n) => match &n.text[..] {
                        b"parent" | b"self" | b"static" => String::from_utf8_lossy(&n.text).into_owned(),
                        _ => String::from_utf8_lossy(&n.text).into_owned(),
                    },
                    _ => String::new(),
                };
                let (argv, arg_refs, arg_paths): (Vec<Operand>, _, _) = match args {
                    Some(list) => compile_args(self, list),
                    None => (Vec::new(), Vec::new(), Vec::new()),
                };
                let mname = match name {
                    MemberName::Ident(b) => String::from_utf8_lossy(b).into_owned(),
                    MemberName::Expr(_) => String::new(),
                };
                let names: Vec<Option<String>> = match args {
                    Some(list) => list
                        .iter()
                        .map(|a| a.name.as_ref().map(|n| String::from_utf8_lossy(n).into_owned()))
                        .collect(),
                    None => Vec::new(),
                };
                let spreads: Vec<bool> = match args {
                    Some(list) => list.iter().map(|a| a.unpack).collect(),
                    None => Vec::new(),
                };
                let t = self.tmp();
                let si = self.ops.emit_static_call(&cname, &mname, argv, Some(t.clone()), self.current_line, names, arg_refs, spreads);
                if let Some(op) = self.ops.ops.get_mut(si) {
                    op.arg_paths = arg_paths;
                }
                t
            }
            ExprKind::ClassConst(class, name) => {
                let cname = match &class.kind {
                    ExprKind::Name(n) => String::from_utf8_lossy(&n.text).into_owned(),
                    _ => String::new(),
                };
                let const_name = match name {
                    MemberName::Ident(b) => String::from_utf8_lossy(b).into_owned(),
                    MemberName::Expr(_) => String::new(),
                };
                let t = self.tmp();
                self.emit(
                    OpKind::FetchClassConst,
                    Operand::Const(Value::str(cname)),
                    Some(Operand::Const(Value::str(const_name))),
                    Some(t.clone()),
                );
                t
            }
            ExprKind::Instanceof(obj, class) => {
                let o = self.expr(obj);
                let cname = match &class.kind {
                    ExprKind::Name(n) => String::from_utf8_lossy(&n.text).into_owned(),
                    _ => String::new(),
                };
                let t = self.tmp();
                self.emit(
                    OpKind::InstanceofOp,
                    o,
                    Some(Operand::Const(Value::str(cname))),
                    Some(t.clone()),
                );
                t
            }
            ExprKind::ArrowFn(a) => {
                let my_id = self.next_closure_id;
                self.next_closure_id += 1;
                let param_names: Vec<String> = a
                    .params
                    .iter()
                    .map(|p| String::from_utf8_lossy(&p.name).into_owned())
                    .collect();
                let mut fc = Compiler::new();
                fc.filename = self.filename.clone();
                fc.next_closure_id = self.next_closure_id;
                fc.next_static_id = self.next_static_id;
                for p in &a.params {
                    fc.cv(&String::from_utf8_lossy(&p.name).into_owned());
                }
                // body: return <expr>;
                let ret = fc.expr(&a.body);
                fc.ops.emit(OpKind::Return, Some(ret), None, None);
                let params: Vec<String> = a
                    .params
                    .iter()
                    .map(|p| String::from_utf8_lossy(&p.name).into_owned())
                    .collect();
                let types: Vec<Option<crate::ParamType>> =
                    a.params.iter().map(|p| param_type(&p.ty)).collect();
                let defaults: Vec<Option<Value>> = a
                    .params
                    .iter()
                    .map(|p| p.default.as_ref().and_then(|d| default_value(self, d)))
                    .collect();
                let by_ref: Vec<bool> = a.params.iter().map(|p| p.by_ref).collect();
                // auto-capture: every CV used in the body but not a parameter
                let param_set: std::collections::HashSet<&String> = params.iter().collect();
                let uses: Vec<String> = fc
                    .cv
                    .iter()
                    .filter(|n| !param_set.contains(*n))
                    .cloned()
                    .collect();
                // transitive captures must be CVs of THIS closure frame too
                let mut cv_names = fc.cv.clone();
                let inner_names: Vec<String> = fc
                    .closure_uses
                    .values()
                    .flatten()
                    .filter(|n| !param_names.contains(*n) && !cv_names.contains(*n))
                    .cloned()
                    .collect();
                for n in &inner_names {
                    cv_names.push(n.clone());
                }
                let mut ops = fc.ops;
                ops.cv_names = cv_names;
                self.next_closure_id = fc.next_closure_id;
                self.next_static_id = fc.next_static_id;
                let inner_uses: Vec<String> = fc
                    .closure_uses
                    .values()
                    .flatten()
                    .filter(|n| !param_names.contains(*n))
                    .cloned()
                    .collect();
                let saw_yield = fc.saw_yield;
                for (nid, nf) in fc.closures {
                    self.closures.insert(nid, nf);
                }
                for (nid, nu) in fc.closure_uses {
                    self.closure_uses.insert(nid, nu);
                }
                // arrow fn auto-capture: own body CVs + transitive inner uses
                let mut all_uses = uses;
                for n in &inner_uses {
                    if !all_uses.contains(n) {
                        all_uses.push(n.clone());
                    }
                }
                let ret_ty = param_type(&a.return_type);
                self.closures.insert(
                    my_id,
                    crate::Function { name: "{closure}".into(), file: self.filename.clone(), ret_by_ref: a.by_ref, ops, params, types, defaults, by_ref, is_generator: fc.saw_yield, strict_types: self.fstrict(), return_type: ret_ty, visibility: 0, is_static: false, variadic_idx: a.params.iter().position(|p| p.variadic), attrs: compile_attrs(self, &a.attrs) },
                );
                self.closure_uses.insert(my_id, all_uses);
                // make the transitive names visible in THIS frame too so an
                // enclosing closure/arrow chain can capture them
                for n in &inner_uses {
                    self.cv(&n);
                }
                let t = self.tmp();
                self.emit(
                    OpKind::MakeClosure,
                    Operand::Const(Value::Int(my_id as i64)),
                    None,
                    Some(t.clone()),
                );
                t
            }
            ExprKind::Closure(c) => {
                // allocate THIS closure's id before compiling the body so that
                // nested closures continue the sequence
                let my_id = self.next_closure_id;
                self.next_closure_id += 1;
                let mut fc = Compiler::new();
                fc.filename = self.filename.clone();
                fc.next_closure_id = self.next_closure_id;
                fc.next_static_id = self.next_static_id;
                // `use` variables are CVs of the enclosing (this) frame too,
                // so nested closures can capture them by name
                for u in &c.uses {
                    fc.cv(&String::from_utf8_lossy(&u.name).into_owned());
                }
                // parameters are always CVs, even when unused in the body
                for p in &c.params {
                    fc.cv(&String::from_utf8_lossy(&p.name).into_owned());
                }
                for st in &c.body {
                    fc.stmt(st);
                }
                fc.ops.emit(OpKind::Return, Some(Operand::Const(Value::Null)), None, None);
                let params = c
                    .params
                    .iter()
                    .map(|p| String::from_utf8_lossy(&p.name).into_owned())
                    .collect();
                let types = c.params.iter().map(|p| param_type(&p.ty)).collect();
                let defaults = c
                    .params
                    .iter()
                    .map(|p| p.default.as_ref().and_then(|d| default_value(self, d)))
                    .collect();
                let by_ref = c.params.iter().map(|p| p.by_ref).collect();
                let uses: Vec<String> = c
                    .uses
                    .iter()
                    .map(|u| String::from_utf8_lossy(&u.name).into_owned())
                    .collect();
                let saw_yield = fc.saw_yield;
                let ret_ty = param_type(&c.return_type);
                let mut ops = fc.ops;
                ops.cv_names = fc.cv;
                let id = my_id;
                self.next_closure_id = fc.next_closure_id;
                self.next_static_id = fc.next_static_id;
                let inner_uses_snapshot = fc.closure_uses.clone();
                for (nid, nf) in fc.closures {
                    self.closures.insert(nid, nf);
                }
                for (nid, nu) in fc.closure_uses {
                    self.closure_uses.insert(nid, nu);
                }
                self.closures.insert(id, crate::Function { name: "{closure}".into(), file: self.filename.clone(), ret_by_ref: c.by_ref, ops, params, types, defaults, by_ref, is_generator: saw_yield, strict_types: self.fstrict(), return_type: ret_ty, visibility: 0, is_static: false, variadic_idx: c.params.iter().position(|p| p.variadic), attrs: compile_attrs(self, &c.attrs) });
                self.closure_uses.insert(id, uses.clone());
                let t = self.tmp();
                self.emit(
                    OpKind::MakeClosure,
                    Operand::Const(Value::Int(id as i64)),
                    None,
                    Some(t.clone()),
                );
                t
            }
            ExprKind::Yield(value, key) => {
                self.saw_yield = true;
                let v = match value {
                    Some(e) => self.expr(e),
                    None => Operand::Const(Value::Null),
                };
                let k = match key {
                    Some(e) => self.expr(e),
                    None => Operand::Const(Value::Null),
                };
                let t = self.tmp();
                self.emit(OpKind::YieldOp, v, Some(k), Some(t.clone()));
                t
            }
            ExprKind::YieldFrom(x) => {
                self.saw_yield = true;
                let v = self.expr(x);
                let t = self.tmp();
                self.emit(OpKind::YieldOp, v, Some(Operand::Const(Value::Bool(true))), Some(t.clone()));
                t
            }
            ExprKind::Coalesce(l, r) => {
                // l ?? r: evaluate l; if null (unset/missing count as null),
                // yield r without a warning (BP_VAR_IS semantics)
                let a = if let ExprKind::Dim(base, idx) = &l.kind {
                    let b = self.expr(base);
                    let i = match idx {
                        Some(e) => self.expr(e),
                        None => Operand::Const(Value::Null),
                    };
                    let t = self.tmp();
                    self.emit(OpKind::FetchDimIs, b, Some(i), Some(t.clone()));
                    t
                } else {
                    self.expr(l)
                };
                let t = self.tmp();
                // CoalesceOp: null -> false
                self.emit(OpKind::CoalesceOp, a.clone(), None, Some(t.clone()));
                let jz = self.emit(OpKind::JmpZEx, t.clone(), None, None);
                // reuse a's value: store into t
                self.emit(OpKind::Assign, t.clone(), Some(a), None);
                let jmp = self.emit(OpKind::Jmp, Operand::Const(Value::Null), None, None);
                let else_at = self.ops.ops.len();
                if let Some(op) = self.ops.ops.get_mut(jz) {
                    op.jump = Some(else_at);
                }
                let b = self.expr(r);
                self.emit(OpKind::Assign, t.clone(), Some(b), None);
                let end = self.ops.ops.len();
                if let Some(op) = self.ops.ops.get_mut(jmp) {
                    op.jump = Some(end);
                }
                t
            }
            ExprKind::Throw(x) if matches!(&x.kind, ExprKind::New(..)) => {
                // throw expression: evaluate to a sentinel after throwing;
                // the interp aborts the frame before using the result anyway
                let v = self.expr(x);
                self.emit(OpKind::ThrowOp, v, None, None);
                Operand::Const(Value::Null)
            }
            ExprKind::Throw(x) => {
                let v = self.expr(x);
                self.emit(OpKind::ThrowOp, v, None, None);
                Operand::Const(Value::Null)
            }
            ExprKind::Print(x) => {
                // print expr: emit the value then yield 1
                let v = self.expr(x);
                self.emit(OpKind::Echo, v, None, None);
                Operand::Const(Value::Int(1))
            }
            ExprKind::Empty(x) => {
                self.silent_dims += 1;
                let v = self.expr(x);
                self.silent_dims -= 1;
                let t = self.tmp();
                self.emit(OpKind::CastBool, v, None, Some(t.clone()));
                let t2 = self.tmp();
                self.emit(OpKind::BoolNot, t, None, Some(t2.clone()));
                t2
            }
            ExprKind::Isset(vars) => {
                // isset($a, $b, $a[k]): all operands must be set and non-null
                let t = self.tmp();
                // start with true; each operand re-binds t
                self.emit(OpKind::Assign, t.clone(), Some(Operand::Const(Value::Bool(true))), None);
                self.silent_dims += 1;
                for v in vars {
                    let is = self.expr(v);
                    self.emit(OpKind::IssetOp, is, None, Some(t.clone()));
                }
                self.silent_dims -= 1;
                t
            }
            ExprKind::Clone(x) => {
                let v = self.expr(x);
                let t = self.tmp();
                self.emit(OpKind::CloneOp, v, None, Some(t.clone()));
                t
            }
            ExprKind::CloneWith(args) => {
                // args[0] = object, args[1] = overrides array expression
                let mut it = args.iter();
                let obj = it.next().map(|a| self.expr(&a.value));
                let overrides = it.next().map(|a| self.expr(&a.value));
                let obj = obj.unwrap_or(Operand::Const(Value::Null));
                let t = self.tmp();
                self.emit(OpKind::CloneOp, obj, overrides, Some(t.clone()));
                t
            }
            ExprKind::Include(kind, path) => {
                let v = self.expr(path);
                let t = self.tmp();
                let flag = match kind {
                    IncludeKind::Include => 0i64,
                    IncludeKind::IncludeOnce => 1,
                    IncludeKind::Require => 2,
                    IncludeKind::RequireOnce => 3,
                    IncludeKind::Eval => 4,
                };
                self.emit(
                    OpKind::Inc,
                    v,
                    Some(Operand::Const(Value::Int(flag))),
                    Some(t.clone()),
                );
                t
            }
            ExprKind::Parenthesized(x) => self.expr(x),
            ExprKind::Const(name) => match &name.text[..] {
                b"true" => Operand::Const(Value::Bool(true)),
                b"false" => Operand::Const(Value::Bool(false)),
                b"null" => Operand::Const(Value::Null),
                b"PHP_INT_SIZE" => Operand::Const(Value::Int(8)),
                b"PHP_INT_MAX" => Operand::Const(Value::Int(i64::MAX)),
                b"PHP_INT_MIN" => Operand::Const(Value::Int(i64::MIN)),
                b"PHP_FLOAT_EPSILON" => Operand::Const(Value::Float(f64::EPSILON)),
                b"PHP_EOL" => Operand::Const(Value::Str(PhpStr::new(b"\n".to_vec()))),
                b"PHP_VERSION" => Operand::Const(Value::Str(PhpStr::new(b"8.5.11".to_vec()))),
                b"__FILE__" => {
                    Operand::Const(Value::Str(PhpStr::new(self.filename.as_bytes().to_vec())))
                }
                b"__DIR__" => {
                    let dir = std::path::Path::new(&self.filename)
                        .parent()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    Operand::Const(Value::Str(PhpStr::new(dir.into_bytes())))
                }
                // unknown names resolve at runtime (define() + E_ALL etc.)
                _ => {
                    let t = self.tmp();
                    self.emit(
                        OpKind::FetchConst,
                        Operand::Const(Value::Str(PhpStr::new(name.text.clone()))),
                        None,
                        Some(t.clone()),
                    );
                    t
                }
            },
            other => {
                let _ = other;
                // unsupported for now — constant null
                Operand::Const(Value::Null)
            }
        }
    }

    /// Compile an enum: cases become class constants holding EnumCase values;
    /// ->value/->name and ::from/tryFrom/cases work at runtime.
    fn compile_enum(&mut self, c: &ClassDecl) {
        let name = String::from_utf8_lossy(c.name.as_ref().unwrap()).into_owned();
        let mut consts = std::collections::HashMap::new();
        let mut cases: Vec<String> = Vec::new();
        let backing_is_string = matches!(&c.backing_type, Some(php_ast::Type::Named(n)) if &n.text[..] == b"string");
        for m in &c.members {
            if let Member::EnumCase { name: case_name, value, .. } = m {
                let cname = String::from_utf8_lossy(case_name).into_owned();
                let v = match &value {
                    Some(e) => match &e.kind {
                        ExprKind::Int(i) => Some(Value::Int(*i)),
                        ExprKind::Str(s) => Some(Value::Str(PhpStr::new(s.clone()))),
                        _ => None,
                    },
                    None => None,
                };
                consts.insert(cname.clone(), v.unwrap_or(Value::Null));
                cases.push(cname);
            }
        }
        let _ = backing_is_string;
        self.enums.insert(
            name,
            EnumDef { consts, cases },
        );
    }

    /// Compile a class declaration into the class table.
    fn compile_class(&mut self, c: &ClassDecl) {
        let name = String::from_utf8_lossy(c.name.as_ref().unwrap()).into_owned();
        // self:: in default parameter values resolves against this class
        let saved_cname = std::mem::replace(&mut self.current_class_name, name.clone());
        // php fatals: Cannot apply #[\Deprecated] to class X
        if c.attrs.iter().any(|a| a.name.text.ends_with(b"Deprecated")) {
            // compile-time fatal: no "thrown in" tail (matches php exactly)
            eprintln!(
                "\nFatal error: Cannot apply #[\\Deprecated] to class {name} in {file} on line {line}\nStack trace:\n#0 {{main}}",
                file = self.filename,
                line = c.line
            );
            std::process::exit(255);
        }
        let extends = c.extends.first().map(|n| String::from_utf8_lossy(&n.text).into_owned());
        let mut methods = std::collections::HashMap::new();
        let mut props = Vec::new();
        let mut consts = std::collections::HashMap::new();
        // flatten trait uses first
        let mut members: Vec<Member> = Vec::new();
        for m in &c.members {
            match m {
                Member::UseTrait { traits, adaptations } => {
                    for tname in traits {
                        let tn = String::from_utf8_lossy(&tname.text).into_owned();
                        if let Some(t) = self.classes.get(&tn) {
                            for (pname, default, is_static, pty, vis, svis) in &t.props {
                                props.push((pname.clone(), default.clone(), *is_static, pty.clone(), *vis, *svis));
                            }
                            for (mname, f) in &t.methods {
                                methods.insert(mname.clone(), f.clone());
                            }
                        }
                    }
                    // trait adaptations: alias/insteadof (subset: aliases)
                    for a in adaptations {
                        if let TraitAdaptation::Alias { method, alias, .. } = a {
                            let src_name = String::from_utf8_lossy(method).into_owned();
                            let f = methods.get(&src_name).cloned();
                            if let (Some(f), Some(alias)) = (f, alias) {
                                methods.insert(String::from_utf8_lossy(alias).into_owned(), f);
                            }
                        }
                    }
                }
                other => members.push(other.clone()),
            }
        }
        for m in &members {
            match m {
                Member::Method(meth) => {
                    // constructor promotion declares properties too; visibility
                    // (incl. asymmetric set) from the parameter modifiers
                    if String::from_utf8_lossy(&meth.name).into_owned() == "__construct" {
                        for p in &meth.params {
                            if p.modifiers.public
                                || p.modifiers.protected
                                || p.modifiers.private
                                || p.modifiers.readonly
                                || p.modifiers.public_set
                                || p.modifiers.protected_set
                                || p.modifiers.private_set
                            {
                                let vis = if p.modifiers.private {
                                    2u8
                                } else if p.modifiers.protected {
                                    1u8
                                } else {
                                    0u8
                                };
                                let set_vis = if p.modifiers.private_set {
                                    2u8
                                } else if p.modifiers.protected_set {
                                    1u8
                                } else if p.modifiers.public_set {
                                    0u8
                                } else {
                                    vis
                                };
                                props.push((
                                    String::from_utf8_lossy(&p.name).into_owned(),
                                    None,
                                    false,
                                    param_type(&p.ty),
                                    vis,
                                    set_vis,
                                ));
                            }
                        }
                    }
                    let mut fc = Compiler::new();
                    fc.filename = self.filename.clone();
                    fc.next_static_id = self.next_static_id;
                    fc.fn_name = format!("{}::{}", name, String::from_utf8_lossy(&meth.name));
                    // $this occupies a reserved CV slot (name "this")
                    let this = fc.cv("this");
                    let _ = this;
                    // constructor promotion: `public float $w` params assign
                    // themselves to properties at the top of __construct
                    let promoted: Vec<String> = meth
                        .params
                        .iter()
                        .filter(|p| {
                            p.modifiers.public
                                || p.modifiers.protected
                                || p.modifiers.private
                                || p.modifiers.readonly
                        })
                        .map(|p| String::from_utf8_lossy(&p.name).into_owned())
                        .collect();
                    if !promoted.is_empty() {
                        // emit $this->prop = $prop for each promoted param, in
                        // declaration order, before the body (prepend later by
                        // compiling first — body stmts follow)
                        for pname in &promoted {
                            let cv = fc.cv(pname);
                            let this_cv = fc.cv("this");
                            fc.emit(
                                OpKind::AssignProp,
                                this_cv,
                                Some(Operand::Const(Value::str(pname.clone()))),
                                Some(cv),
                            );
                        }
                    }
                    for st in meth.body.iter().flatten() {
                        fc.stmt(st);
                    }
                    fc.ops.emit(OpKind::Return, Some(Operand::Const(Value::Null)), None, None);
                    let params = meth
                        .params
                        .iter()
                        .map(|p| String::from_utf8_lossy(&p.name).into_owned())
                        .collect();
                    let types = meth.params.iter().map(|p| param_type(&p.ty)).collect();
                    let defaults = meth
                        .params
                        .iter()
                        .map(|p| p.default.as_ref().and_then(|d| default_value(self, d)))
                        .collect();
                    let by_ref = meth.params.iter().map(|p| p.by_ref).collect();
                    let variadic_idx = meth.params.iter().position(|p| p.variadic);
                    let mname = String::from_utf8_lossy(&meth.name).into_owned();
                    let saw_yield = fc.saw_yield;
                    let ret_ty = param_type(&meth.return_type);
                    let mut ops = fc.ops;
                    ops.cv_names = fc.cv;
                    let vis = if meth.modifiers.private { 2u8 } else if meth.modifiers.protected { 1u8 } else { 0u8 };
                    self.next_static_id = fc.next_static_id;
                    // declarations nested in method bodies register globally
                    for (n, fun) in fc.functions {
                        self.functions.entry(n).or_insert(fun);
                    }
                    for (n, cd) in fc.classes {
                        self.classes.entry(n).or_insert(cd);
                    }
                    for (n, ed) in fc.enums {
                        self.enums.entry(n).or_insert(ed);
                    }
                    let full_name = format!("{name}::{}", mname);
                    methods.insert(mname, crate::Function { name: full_name, file: self.filename.clone(), ret_by_ref: meth.by_ref, ops, params, types, defaults, by_ref, is_generator: saw_yield, strict_types: self.fstrict(), return_type: ret_ty, visibility: vis, is_static: meth.modifiers.is_static, variadic_idx, attrs: compile_attrs(self, &meth.attrs) });
                }
                Member::Properties { modifiers, props: plist, ty, .. } => {
                    let pty = param_type(ty);
                    // asymmetric visibility: read from the main modifiers,
                    // write from the (set) modifiers when present
                    let set_vis = if modifiers.private_set {
                        2u8
                    } else if modifiers.protected_set {
                        1u8
                    } else if modifiers.public_set {
                        0u8
                    } else {
                        // inherit the main visibility
                        if modifiers.private { 2u8 } else if modifiers.protected { 1u8 } else { 0u8 }
                    };
                    // property hooks -> synthetic methods bound at runtime
                    for p in plist {
                        if let Some(hooks) = &p.hooks {
                            for h in hooks {
                                let hook_mname = if h.by_ref {
                                    format!("__hookRef_{}", String::from_utf8_lossy(&p.name))
                                } else {
                                    format!("__hookGet_{}", String::from_utf8_lossy(&p.name))
                                };
                                let mname2 = format!("__hookSet_{}", String::from_utf8_lossy(&p.name));
                                let _ = (hook_mname, mname2);
                                // compile set hook body: params bound by name
                                if !h.params.is_none() {
                                    let mut fc = Compiler::new();
                                    let this = fc.cv("this");
                                    let _ = this;
                                    let _ = &h.params;
                                    match &h.body {
                                        HookBody::Block(stmts) => {
                                            for st in stmts {
                                                fc.stmt(st);
                                            }
                                        }
                                        HookBody::Short(e) => {
                                            let v = fc.expr(e);
                                            fc.ops.emit(OpKind::Return, Some(v), None, None);
                                        }
                                        HookBody::None => {}
                                    }
                                    fc.ops.emit(OpKind::Return, Some(Operand::Const(Value::Null)), None, None);
                                    let mut ops = fc.ops;
                                    ops.cv_names = fc.cv;
                                    let fname = format!("__hookSet_{}", String::from_utf8_lossy(&p.name));
                                    methods.insert(
                                        fname.clone(),
                                        crate::Function {
                                            name: fname,
                                            file: self.filename.clone(),
                                            ret_by_ref: false,
                                            ops,
                                            params: vec![String::from_utf8_lossy(
                                                &h.params.as_ref().map(|ps| ps[0].name.clone()).unwrap_or_default(),
                                            ).into_owned()],
                                            types: vec![None],
                                            defaults: vec![None],
                                            by_ref: vec![false],
                                            is_generator: false,
                                            strict_types: self.fstrict(),
                                            return_type: None,
                                            visibility: 0,
                                            is_static: false,
                                            variadic_idx: None,
                                            attrs: Vec::new(),
                                        },
                                    );
                                } else {
                                    // get hook
                                    let mut fc = Compiler::new();
                                    let this = fc.cv("this");
                                    let _ = this;
                                    match &h.body {
                                        HookBody::Block(stmts) => {
                                            for st in stmts {
                                                fc.stmt(st);
                                            }
                                        }
                                        HookBody::Short(e) => {
                                            let v = fc.expr(e);
                                            fc.ops.emit(OpKind::Return, Some(v), None, None);
                                        }
                                        HookBody::None => {}
                                    }
                                    fc.ops.emit(OpKind::Return, Some(Operand::Const(Value::Null)), None, None);
                                    let mut ops = fc.ops;
                                    ops.cv_names = fc.cv;
                                    let fname = format!("__hookGet_{}", String::from_utf8_lossy(&p.name));
                                    methods.insert(
                                        fname.clone(),
                                        crate::Function {
                                            name: fname,
                                            file: self.filename.clone(),
                                            ret_by_ref: false,
                                            ops,
                                            params: vec![],
                                            types: vec![],
                                            defaults: vec![],
                                            by_ref: vec![false],
                                            is_generator: false,
                                            strict_types: self.fstrict(),
                                            return_type: None,
                                            visibility: 0,
                                            is_static: false,
                                            variadic_idx: None,
                                            attrs: Vec::new(),
                                        },
                                    );
                                }
                            }
                        }
                    }
                    for p in plist {
                        let default = match &p.default {
                            Some(d) => default_value(self, d),
                            None => None,
                        };
                        let is_static = modifiers.is_static;
                        let vis = if modifiers.private { 2u8 } else if modifiers.protected { 1u8 } else { 0u8 };
                        props.push((String::from_utf8_lossy(&p.name).into_owned(), default, is_static, pty.clone(), vis, set_vis));
                    }
                }
                Member::Consts { consts: clist, .. } => {
                    for cn in clist {
                        let v = default_value(self, &cn.value)
                            .unwrap_or(Value::Null);
                        consts.insert(String::from_utf8_lossy(&cn.name).into_owned(), v);
                    }
                }
                _ => {}
            }
        }
        let interfaces = c
            .implements
            .iter()
            .map(|n| String::from_utf8_lossy(&n.text).into_owned())
            .collect();
        self.current_class_name = saved_cname;
        self.classes.insert(
            name,
            ClassDef { name: String::new(), extends, interfaces, methods, props, consts, attrs: compile_attrs(self, &c.attrs) },
        );
    }

    /// The assignable slot for `= &`: CV/TMP operands.
    fn assign_target(&mut self, target: &Expr) -> Operand {
        self.expr(target)
    }

    /// Store `value` back into `target` (for ++/-- sugar).
    fn assign_back(&mut self, target: &Expr, value: Operand) {
        self.assign(target, value);
    }

    /// Evaluate an expression once and cache the result operand by node
    /// address. Assignment targets and RW uses (`$a[i()]++`) consume the
    /// cache so side effects fire exactly once.
    fn expr_cached(&mut self, e: &Expr) -> Operand {
        let key = e as *const _ as usize;
        if let Some(op) = self.idx_cache.iter().rev().find(|(k, _)| *k == key) {
            return op.1.clone();
        }
        let op = self.expr(e);
        self.idx_cache.push((key, op.clone()));
        op
    }

    /// Evaluate the LHS of an assignment ahead of the RHS (zend: dim
    /// indices / prop object expressions compile before the value).
    fn prepare_lhs(&mut self, target: &Expr) {
        match &target.kind {
            ExprKind::Dim(base, idx) => {
                self.prepare_lhs(base);
                if let Some(e) = idx {
                    self.expr_cached(e);
                }
            }
            ExprKind::Array(_, items) if is_destructure_target_lvalue(items) => {
                for it in items.iter().flatten() {
                    self.prepare_lhs(&it.value);
                    if let Some(k) = &it.key {
                        self.expr_cached(k);
                    }
                }
            }
            ExprKind::Prop(obj, _) => {
                self.expr_cached(obj);
            }
            _ => {}
        }
    }

    fn assign(&mut self, target: &Expr, value: Operand) -> Operand {
        match &target.kind {
            ExprKind::Var(name) => {
                let cv = self.cv(&String::from_utf8_lossy(name).into_owned());
                self.emit(OpKind::Assign, cv, Some(value.clone()), None);
                value
            }
            ExprKind::VarVar(inner) => {
                // ${expr} = v: resolve the name at runtime, store into (or
                // create) that slot
                let n = self.expr(inner);
                self.emit(OpKind::StoreVar, n, Some(value.clone()), None);
                value
            }
            ExprKind::Prop(obj, name) => {
                let o = self.expr_cached(obj);
                let mname = match name {
                    MemberName::Ident(b) => String::from_utf8_lossy(b).into_owned(),
                    MemberName::Expr(_) => String::new(),
                };
                self.emit(
                    OpKind::AssignProp,
                    o,
                    Some(Operand::Const(Value::str(mname))),
                    Some(value.clone()),
                );
                value
            }
            ExprKind::StaticProp(class, prop) => {
                let cname = match &class.kind {
                    ExprKind::Name(n) => String::from_utf8_lossy(&n.text).into_owned(),
                    _ => String::new(),
                };
                let pname = match &prop.kind {
                    ExprKind::Var(n) => String::from_utf8_lossy(n).into_owned(),
                    _ => String::new(),
                };
                self.emit(
                    OpKind::AssignStaticProp,
                    Operand::Const(Value::str(cname)),
                    Some(Operand::Const(Value::str(pname))),
                    Some(value.clone()),
                );
                value
            }
            ExprKind::Array(_, items) if is_destructure_target_lvalue(items) => {
                // list()/[] destructuring: store the RHS once, then bind each
                // element by its key (target indices were pre-evaluated by
                // prepare_lhs and come back through the cache)
                let rhs = self.tmp();
                self.emit(OpKind::Assign, rhs.clone(), Some(value.clone()), None);
                for (idx, item) in items.iter().enumerate() {
                    let Some(it) = item else { continue }; // holes are skipped
                    let key = match &it.key {
                        Some(k) => self.expr_cached(k),
                        None => Operand::Const(Value::Int(idx as i64)),
                    };
                    // element value: rhs[key]
                    let elem = self.tmp();
                    self.emit(OpKind::FetchDimR, rhs.clone(), Some(key), Some(elem.clone()));
                    self.assign(&it.value, elem);
                }
                value
            }
            ExprKind::Dim(base, idx) if matches!(&base.kind, ExprKind::Prop(..)) => {
                let ExprKind::Prop(obj, pname) = &base.kind else { unreachable!() };
                // $obj->prop[k] = v — write back into the object property
                let o = self.expr_cached(obj);
                let prop = match pname {
                    MemberName::Ident(b) => String::from_utf8_lossy(b).into_owned(),
                    MemberName::Expr(_) => String::new(),
                };
                let i = match idx {
                    Some(e) => self.expr_cached(e),
                    None => Operand::Const(Value::Null),
                };
                self.emit(
                    OpKind::AssignDimProp,
                    o,
                    Some(i),
                    Some(value.clone()),
                );
                // prop name rides in args
                if let Some(op) = self.ops.ops.last_mut() {
                    op.args.push(Operand::Const(Value::str(prop)));
                }
                value
            }
            ExprKind::Dim(base, idx) => {
                // $a[k] = v — deep chain walk; indices come from the LHS
                // cache (evaluated before the RHS) where present.
                let i = match idx {
                    Some(e) => self.expr_cached(e),
                    None => Operand::Const(Value::Null),
                };
                let mut path = vec![i];
                let mut root = base;
                while let ExprKind::Dim(inner, inner_idx) = &root.kind {
                    let ii = match inner_idx {
                        Some(e) => self.expr_cached(e),
                        None => Operand::Const(Value::Null),
                    };
                    path.push(ii);
                    root = inner;
                }
                path.reverse();
                // Non-variable roots (C::$p[k]=v, $o->a[k][j]=v deep chains):
                // read the root into a tmp, deep-write, store back.
                let base_op = self.expr(root);
                self.emit(
                    OpKind::AssignDimDeep,
                    base_op.clone(),
                    Some(value.clone()),
                    None,
                );
                if let Some(op) = self.ops.ops.last_mut() {
                    op.args = path;
                }
                // persist the written value back into property roots
                match &root.kind {
                    ExprKind::StaticProp(class, prop) => {
                        let cname = match &class.kind {
                            ExprKind::Name(n) => String::from_utf8_lossy(&n.text).into_owned(),
                            _ => String::new(),
                        };
                        let pname = match &prop.kind {
                            ExprKind::Var(n) => String::from_utf8_lossy(n).into_owned(),
                            _ => String::new(),
                        };
                        self.emit(
                            OpKind::AssignStaticProp,
                            Operand::Const(Value::str(cname)),
                            Some(Operand::Const(Value::str(pname))),
                            Some(base_op.clone()),
                        );
                    }
                    ExprKind::Prop(pobj, pname) => {
                        let o = self.expr_cached(pobj);
                        let mname = match pname {
                            MemberName::Ident(b) => String::from_utf8_lossy(b).into_owned(),
                            MemberName::Expr(_) => String::new(),
                        };
                        self.emit(
                            OpKind::AssignProp,
                            o,
                            Some(Operand::Const(Value::str(mname))),
                            Some(base_op.clone()),
                        );
                    }
                    _ => {}
                }
                value
            }
            _ => Operand::Const(Value::Null),
        }
    }
}

fn e_line_placeholder() -> i64 {
    0
}

fn binop_kind(op: BinOp) -> OpKind {
    match op {
        BinOp::Add => OpKind::Add,
        BinOp::Sub => OpKind::Sub,
        BinOp::Mul => OpKind::Mul,
        BinOp::Div => OpKind::Div,
        BinOp::Mod => OpKind::Mod,
        BinOp::Pow => OpKind::Pow,
        BinOp::Concat => OpKind::Concat,
        BinOp::Sl => OpKind::Sl,
        BinOp::Sr => OpKind::Sr,
        BinOp::BitAnd => OpKind::BitAnd,
        BinOp::BitOr => OpKind::BitOr,
        BinOp::BitXor => OpKind::BitXor,
        BinOp::BoolXor => OpKind::BoolXor,
        BinOp::Identical => OpKind::IsIdentical,
        BinOp::NotIdentical => OpKind::IsNotIdentical,
        BinOp::Equal => OpKind::IsEqual,
        BinOp::NotEqual => OpKind::IsNotEqual,
        BinOp::Smaller => OpKind::IsSmaller,
        BinOp::SmallerOrEqual => OpKind::IsSmallerOrEqual,
        BinOp::Greater => OpKind::IsGreater,
        BinOp::GreaterOrEqual => OpKind::IsGreaterOrEqual,
        BinOp::Spaceship => OpKind::Spaceship,
    }
}
