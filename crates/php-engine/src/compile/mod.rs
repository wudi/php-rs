//! AST → op arrays, following `zend_compile.c`.
//!
//! Like Zend, variable writes are compiled "delayed": index/property-name
//! expressions are evaluated first, then the right-hand side, then the
//! container fetch ops (`PathBegin`/`PathDim`/`PathObj`) and the final
//! write op.

#![forbid(unsafe_code)]

mod cexpr;
mod class;
pub mod export;
pub mod expr;
mod slots;
pub mod stmt;
pub(crate) mod template;
pub(crate) mod walk;

use std::collections::HashMap;
use std::rc::Rc;

use php_ast::{ClassKind, Name, NameKind, Program};

use crate::constexpr::CExpr;
use crate::func::{AttrDecl, FuncRef};
use crate::heap_allocation::{FixedHeader, legacy_rc_request_without_metadata};
use crate::opcode::{Op, OpArray, OpArrayRef, Opcode, Operand, TryCatch};
use crate::owned_vec::OwnedVec;
use crate::types::TypeDecl;
use crate::zval::{ZStr, Zval};

/// A compile-time error (`E_COMPILE_ERROR`), or a parse error.
#[derive(Debug, Clone)]
pub struct CompileError {
    pub msg: String,
    pub line: u32,
    /// "Parse error" vs "Fatal error"
    pub parse: bool,
    /// Zend reports some compile errors as a thrown `CompileError` instead of
    /// `E_COMPILE_ERROR`, so `try { eval(...) } catch (CompileError)` catches
    /// them (zend_compile.c's zend_throw_exception calls).
    pub throw: bool,
    /// Warnings raised before this error, in compile order
    /// (`self.warnings` drained at the point the error was raised).
    pub warnings: CompileWarnings,
}

pub(crate) type CompileWarnings = Vec<(i64, String, u32)>;

pub type CResult<T> = Result<T, CompileError>;

/// Facts about the runtime the compiler may consult (early binding).
pub trait CompileEnv {
    /// Is a class with this (lowercased) name already declared?
    fn class_exists(&self, lcname: &[u8]) -> bool;
    /// Parent prototypes needed for early inheritance checks, in lookup order.
    fn inherited_methods(&self, _class: &[u8], names: &[&[u8]]) -> Vec<Option<FuncRef>> {
        vec![None; names.len()]
    }
    /// Is a function with this lowercased name already declared?
    fn function_exists(&self, lcname: &[u8]) -> bool;
    /// Only internal functions may use dedicated VM builtin opcodes. A disabled
    /// builtin can be replaced by user code with entirely different behavior.
    fn function_is_builtin(&self, _lcname: &[u8]) -> bool {
        false
    }
    /// Where an existing user function was declared, for
    /// `do_bind_function_error`. Built-ins have no location.
    fn function_location(&self, _lcname: &[u8]) -> Option<(ZStr, u32)> {
        None
    }
    /// Internal extension declaration mode. This accepts reserved internal
    /// function names such as `assert` when compiling extension metadata.
    fn is_stub(&self) -> bool {
        false
    }
    /// `CG(multibyte)`: is zend.multibyte on?
    fn multibyte(&self) -> bool {
        false
    }
    /// `zend_is_auto_global` at compile time: `$_SERVER`/`$_ENV`/`$_REQUEST`
    /// exist from request start, `auto_globals_jit` creates the rest on the
    /// first compiled reference (zend_compile.c:1974).
    fn auto_global(&self, _name: &[u8]) {}
    /// `zend_try_ct_eval_const`: the value of a constant already defined when
    /// the code is compiled, when it may be substituted into the op array
    /// (a scalar or a constant array, not deprecated).
    fn ct_eval_const(&self, _name: &[u8]) -> Option<Zval> {
        None
    }
}

/// Compiled class declaration (bound to a `ClassEntry` by DECLARE_CLASS).
#[derive(Debug, Clone)]
pub struct ClassDecl {
    pub name: ZStr,
    pub kind: ClassKind,
    pub flags: u32,
    pub parent: Option<ZStr>,
    pub interfaces: Vec<ZStr>,
    pub traits: Vec<ZStr>,
    pub trait_rules: Vec<TraitRule>,
    pub consts: Vec<ConstDecl>,
    pub props: OwnedVec<PropDecl>,
    pub methods: Vec<FuncRef>,
    pub cases: Vec<CaseDecl>,
    pub enum_backing: u32,
    pub attrs: Vec<AttrDecl>,
    pub doc: Option<ZStr>,
    pub filename: ZStr,
    pub line_start: u32,
    pub line_end: u32,
}

const CLASS_DECL_REQUEST: usize = legacy_rc_request_without_metadata(
    std::alloc::Layout::new::<ClassDecl>(),
    size_of::<OwnedVec<PropDecl>>() - size_of::<Vec<PropDecl>>(),
);

struct SharedClassDecl {
    decl: ClassDecl,
    _allocation: FixedHeader<CLASS_DECL_REQUEST>,
}

/// Shared compiler declaration with a charge that follows the last owner.
#[derive(Clone)]
#[repr(transparent)]
pub struct ClassDeclRef(Rc<SharedClassDecl>);

impl ClassDeclRef {
    pub(crate) fn new(decl: ClassDecl) -> Self {
        let allocation = FixedHeader::new();
        let _physical = allocation.physical_scope();
        Self(Rc::new(SharedClassDecl {
            decl,
            _allocation: allocation,
        }))
    }

    pub(crate) fn get_mut(&mut self) -> Option<&mut ClassDecl> {
        Rc::get_mut(&mut self.0).map(|owner| &mut owner.decl)
    }

    pub(crate) fn is_sole_owner(&self) -> bool {
        Rc::strong_count(&self.0) == 1
    }
}

impl std::ops::Deref for ClassDeclRef {
    type Target = ClassDecl;

    fn deref(&self) -> &ClassDecl {
        &self.0.decl
    }
}

impl std::fmt::Debug for ClassDeclRef {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&**self, fmt)
    }
}

#[derive(Debug, Clone)]
pub enum TraitRule {
    /// `T::m insteadof A, B`
    Precedence {
        trait_name: ZStr,
        method: ZStr,
        instead_of: Vec<ZStr>,
    },
    /// `[T::]m as [visibility] [alias]`
    Alias {
        trait_name: Option<ZStr>,
        method: ZStr,
        flags: u32,
        alias: Option<ZStr>,
    },
}

#[derive(Debug, Clone)]
pub struct ConstDecl {
    pub name: ZStr,
    pub expr: CExpr,
    pub flags: u32,
    pub ty: Option<TypeDecl>,
    pub attrs: Vec<AttrDecl>,
    pub doc: Option<ZStr>,
    pub line: u32,
}

#[derive(Debug, Clone)]
pub struct PropDecl {
    pub name: ZStr,
    pub flags: u32,
    pub ty: Option<TypeDecl>,
    pub default: Option<CExpr>,
    pub hooks: [Option<FuncRef>; 2],
    pub attrs: Vec<AttrDecl>,
    pub doc: Option<ZStr>,
    pub line: u32,
}

impl Clone for OwnedVec<PropDecl> {
    fn clone(&self) -> Self {
        Self::from_exact_iter(self.iter().cloned())
    }
}

#[derive(Debug, Clone)]
pub struct CaseDecl {
    pub name: ZStr,
    pub value: Option<CExpr>,
    pub attrs: Vec<AttrDecl>,
    pub doc: Option<ZStr>,
    pub line: u32,
}

/// Result of compiling a file.
#[derive(Clone)]
pub struct CompiledFile {
    pub main: OpArrayRef,
    /// top-level functions declared before execution (early binding)
    pub functions: Vec<FuncRef>,
    /// top-level classes declared before execution
    pub classes: Vec<ClassDeclRef>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FnKind {
    Main,
    Function,
    Method,
    Closure,
    Arrow,
}

/// Unwind-stack entries (`zend_loop_var`).
#[derive(Clone, Debug)]
pub(crate) enum LoopVar {
    /// a loop without a freeable var (while/for/do)
    Plain,
    /// foreach: FE_FREE this tmp
    Foreach(u32),
    /// switch/match subject: FREE this tmp (None if it's a CV/const)
    Switch(Option<u32>),
    /// inside try with finally: FAST_CALL tmp + try index
    FastCall(u32, u32),
    /// inside finally: DISCARD_EXCEPTION tmp
    Discard(u32),
}

#[derive(Default, Debug)]
pub(crate) struct LoopJumps {
    pub brk: Vec<usize>,
    pub cont: Vec<usize>,
    /// loop depth this entry corresponds to in `loop_vars`
    pub is_switch: bool,
    /// `zend_brk_cont_element.parent`: index of the enclosing entry (-1 is none)
    pub parent: i64,
}

/// A label's position (`zend_label`): the op number and the loop/switch
/// nesting (`brk_cont`) it was declared in.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LabelInfo {
    pub op: usize,
    pub brk_cont: i64,
}

/// A jump whose target is only checked once the enclosing block closes
/// (`zend_resolve_goto_label` / `zend_check_finally_breakout` in pass two).
#[derive(Debug)]
pub(crate) enum JumpCheck {
    Goto {
        op: usize,
        label: ZStr,
        /// `opline->extended_value`: the loop/switch nesting at the goto
        brk_cont: i64,
        /// first op of the unwind block `zend_handle_loops_and_finally` emitted
        unwind_start: usize,
    },
    /// A `break`/`continue`, already patched to its target op
    BrkCont { op: usize },
}

/// `zend_brk_cont_element`: one loop/switch nesting level. It outlives the
/// loop because a label or goto may be nested in it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BrkCont {
    /// enclosing level's index (-1 at the outermost)
    pub parent: i64,
    /// op index of the loop's free op, or -1 when the loop has no freeable var
    /// (only its sign is read, as in Zend)
    pub start: i64,
}

pub(crate) struct ClassCtx {
    /// resolved class name (None for traits: resolved at runtime)
    pub name: ZStr,
    pub is_trait: bool,
    pub is_interface: bool,
    pub has_parent: bool,
}

/// Per-function compilation state (`CG(context)` + active op array).
pub(crate) struct FnCtx {
    pub kind: FnKind,
    pub ops: OwnedVec<Op>,
    pub literals: OwnedVec<Zval>,
    pub lit_map: HashMap<LitKey, u32>,
    pub vars: Vec<ZStr>,
    pub var_map: HashMap<ZStr, u32>,
    pub num_tmps: u32,
    pub try_catch: Vec<TryCatch>,
    pub loop_vars: Vec<LoopVar>,
    pub loops: Vec<LoopJumps>,
    /// `CG(context).brk_cont_array`: every loop/switch ever closed, indexed by
    /// `LoopJumps::index` (a label and a goto may both be nested in one)
    pub brk_cont: Vec<BrkCont>,
    /// `CG(context).current_brk_cont`: innermost open loop's entry index
    pub cur_brk: i64,
    /// label name -> position (`CG(context).labels`)
    pub labels: HashMap<ZStr, LabelInfo>,
    /// most recently declared label: `label: try` compares against it
    pub last_label: Option<LabelInfo>,
    /// gotos and break/continues awaiting pass-two checks, in emission order
    pub jumps: Vec<JumpCheck>,
    pub statics: Vec<crate::opcode::StaticVarDecl>,
    pub cexprs: Vec<CExpr>,
    /// `#[...]` of top-level `const` declarations, indexed by the same `ext`
    /// as their `cexprs` entry
    pub const_attrs: Vec<Vec<crate::func::AttrDecl>>,
    pub funcs: Vec<FuncRef>,
    pub classes: Vec<ClassDeclRef>,
    pub is_generator: bool,
    pub returns_ref: bool,
    pub has_return_type: bool,
    pub return_type: Option<TypeDecl>,
    /// function name for __FUNCTION__ / __METHOD__
    pub fn_name: ZStr,
    pub in_finally: u32,
    /// try nesting index for FAST_RET's outer try
    pub cur_try: Option<u32>,
    pub line_start: u32,
    /// `CG(context).has_assigned_to_http_response_header`: a write or a
    /// parameter of that name silences the read deprecation
    pub has_assigned_to_http_response_header: bool,
    /// `CG(context).active_property_info_name`: the property whose hook list
    /// is being compiled (`parent::$prop::get()` checks it)
    pub active_prop: Option<ZStr>,
    /// `CG(context).active_property_hook_kind`: 0 get, 1 set, None outside
    pub active_hook: Option<u32>,
    /// result temps some op defines (`last_live_range` in Zend terms)
    pub defined_tmps: std::collections::HashSet<u32>,
}

#[derive(Hash, PartialEq, Eq)]
pub(crate) enum LitKey {
    Null,
    Bool(bool),
    Long(i64),
    Double(u64),
    Str(Vec<u8>),
}

impl FnCtx {
    pub fn new(kind: FnKind, fn_name: ZStr, line: u32) -> FnCtx {
        FnCtx {
            kind,
            ops: OwnedVec::new(),
            literals: OwnedVec::new(),
            lit_map: HashMap::new(),
            vars: Vec::new(),
            var_map: HashMap::new(),
            num_tmps: 0,
            try_catch: Vec::new(),
            loop_vars: Vec::new(),
            loops: Vec::new(),
            brk_cont: Vec::new(),
            cur_brk: -1,
            labels: HashMap::new(),
            last_label: None,
            jumps: Vec::new(),
            statics: Vec::new(),
            cexprs: Vec::new(),
            const_attrs: Vec::new(),
            funcs: Vec::new(),
            classes: Vec::new(),
            is_generator: false,
            returns_ref: false,
            has_return_type: false,
            return_type: None,
            fn_name,
            in_finally: 0,
            cur_try: None,
            line_start: line,
            has_assigned_to_http_response_header: false,
            active_prop: None,
            active_hook: None,
            defined_tmps: Default::default(),
        }
    }
}

pub struct Compiler<'e> {
    pub(crate) env: &'e dyn CompileEnv,
    pub(crate) filename: ZStr,
    pub(crate) ns: Option<ZStr>,
    /// lowercase alias → name
    pub(crate) use_class: HashMap<Vec<u8>, ZStr>,
    pub(crate) use_fn: HashMap<Vec<u8>, ZStr>,
    /// case-sensitive alias → name
    pub(crate) use_const: HashMap<Vec<u8>, ZStr>,
    /// `FC(seen_symbols)`: declarations registered while compiling the
    /// current namespace, so `use` and later declarations notice collisions
    pub(crate) seen_symbols: HashMap<Vec<u8>, u8>,
    pub(crate) fns: Vec<FnCtx>,
    pub(crate) class_ctx: Vec<ClassCtx>,
    pub(crate) line: u32,
    pub(crate) strict_types: bool,
    pub(crate) hoisted_fns: Vec<FuncRef>,
    pub(crate) hoisted_classes: Vec<ClassDeclRef>,
    /// lowercase names of classes early-bound in this compilation
    pub(crate) bound_classes: Vec<Vec<u8>>,
    /// early-bound declarations by lowercase name, for `zend_can_early_bind`
    pub(crate) known_classes: HashMap<Vec<u8>, ClassDeclRef>,
    /// lowercase name and line of each top-level function early-bound here
    pub(crate) declared_fns: Vec<(Vec<u8>, u32)>,
    pub(crate) halt_offset: Option<usize>,
    /// nesting of function bodies (top-level statements are at depth 0)
    pub(crate) stmt_depth: u32,
    /// `compile_stmt` re-entry. A top-level statement is 1; a statement inside
    /// it is deeper. `__HALT_COMPILER()` is only legal at 1.
    pub(crate) inner_stmts: u32,
    /// declare(strict_types) must be the first statement
    pub(crate) seen_non_declare: bool,
    /// `FC(has_bracketed_namespaces)` / `FC(in_namespace)`
    pub(crate) has_bracketed: bool,
    pub(crate) in_namespace: bool,
    pub(crate) is_eval: bool,
    /// compiled warnings (E_COMPILE_WARNING / E_DEPRECATED at compile time)
    pub warnings: CompileWarnings,
    /// nullsafe chain nesting and pending JmpNull ops
    pub(crate) chain_depth: u32,
    pub(crate) short_circuit: Vec<usize>,
    /// `??=` memoization state
    pub(crate) memo: Option<Memo>,
    /// property name while compiling a property hook (__PROPERTY__)
    pub(crate) cur_hook_prop: Option<ZStr>,
    /// the next `compile_function_body` is a property hook: its context gets
    /// `active_prop`/`active_hook` (`zend_compile_property_hooks`)
    pub(crate) pending_hook: Option<(ZStr, u32)>,
    /// class being compiled: parent name, readonly flag, declared props
    pub(crate) cur_parent_name: Option<ZStr>,
    pub(crate) cur_class_readonly: bool,
    pub(crate) cur_class_props: Vec<ZStr>,
    pub(crate) cur_method_abstract: bool,
    /// class whose attribute list is being compiled: arguments resolve
    /// `self::`/`parent::` against it (zend_compile_attributes runs with
    /// CG(active_class_entry) set)
    pub(crate) attr_scope: Option<ClassCtx>,
    /// the attribute list of a closure/arrow function is being compiled, so
    /// `self::class` stays a runtime fetch (zend_compile_attributes runs with
    /// the closure's op_array active)
    pub(crate) attr_in_closure: bool,
    /// the declaration whose attribute list is being compiled. Zend compiles
    /// attributes with that op_array active, so a closure written as an
    /// attribute argument is named after it (`{closure:foo():3}`).
    pub(crate) attr_owner: Option<(FnKind, ZStr)>,
    /// the next statement is a direct child of the file's statement list and
    /// every earlier one is a declare (`zend_is_first_statement`)
    pub(crate) encoding_first: bool,
    /// `FC(declarables).ticks`: emit a Ticks op after each statement
    pub(crate) ticks: i64,
}

thread_local! {
    static RTD_KEY: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// `CG(rtd_key_counter)`: suffix for anonymous class names.
pub(crate) fn next_rtd_key() -> u32 {
    RTD_KEY.with(|k| {
        let v = k.get();
        k.set(v + 1);
        v
    })
}

pub(crate) fn rtd_key() -> u32 {
    RTD_KEY.with(|k| k.get())
}

/// `CG(rtd_key_counter)` is compile globals: it restarts with each request.
pub(crate) fn reset_rtd_key() {
    RTD_KEY.with(|k| k.set(0));
}

pub(crate) struct Memo {
    pub compile: bool,
    pub map: Vec<(*const php_ast::Expr, Operand)>,
}

pub(crate) fn err<T>(msg: impl Into<String>, line: u32) -> CResult<T> {
    Err(CompileError {
        msg: msg.into(),
        line,
        parse: false,
        throw: false,
        warnings: Vec::new(),
    })
}

/// A compile error Zend throws as `CompileError` (`zend_throw_exception`).
pub(crate) fn throw_err<T>(msg: impl Into<String>, line: u32) -> CResult<T> {
    Err(CompileError {
        msg: msg.into(),
        line,
        parse: false,
        throw: true,
        warnings: Vec::new(),
    })
}

pub(crate) const RESERVED_CLASS_NAMES: &[&str] = &[
    "bool", "false", "float", "int", "null", "parent", "self", "static", "string", "true", "void",
    "never", "iterable", "object", "mixed", "array", "callable",
];

/// `ZEND_SYMBOL_CLASS` / `ZEND_SYMBOL_FUNCTION` / `ZEND_SYMBOL_CONST`
pub(crate) const SEEN_CLASS: u8 = 1;
pub(crate) const SEEN_FUNCTION: u8 = 2;
pub(crate) const SEEN_CONST: u8 = 4;

/// `zend_resolve_non_class_name` drops the `\` of a fully-qualified import the
/// first time the alias is used (`zend_string_init(ZSTR_VAL(name) + 1, ...)`).
fn strip_leading_sep(s: &ZStr) -> ZStr {
    match s.as_bytes().strip_prefix(b"\\") {
        Some(rest) => ZStr::from_slice(rest),
        None => s.clone(),
    }
}

impl<'e> Compiler<'e> {
    pub fn new(env: &'e dyn CompileEnv, filename: &[u8]) -> Compiler<'e> {
        Compiler {
            env,
            filename: ZStr::from_slice(filename),
            ns: None,
            use_class: HashMap::new(),
            use_fn: HashMap::new(),
            use_const: HashMap::new(),
            seen_symbols: HashMap::new(),
            fns: Vec::new(),
            class_ctx: Vec::new(),
            line: 1,
            strict_types: false,
            hoisted_fns: Vec::new(),
            hoisted_classes: Vec::new(),
            bound_classes: Vec::new(),
            known_classes: HashMap::new(),
            declared_fns: Vec::new(),
            halt_offset: None,
            stmt_depth: 0,
            inner_stmts: 0,
            seen_non_declare: false,
            has_bracketed: false,
            in_namespace: false,
            is_eval: false,
            warnings: Vec::new(),
            chain_depth: 0,
            short_circuit: Vec::new(),
            memo: None,
            cur_hook_prop: None,
            pending_hook: None,
            cur_parent_name: None,
            cur_class_readonly: false,
            cur_class_props: Vec::new(),
            cur_method_abstract: false,
            attr_scope: None,
            attr_in_closure: false,
            attr_owner: None,
            encoding_first: false,
            ticks: 0,
        }
    }

    /// Compile a whole file/eval body.
    pub fn compile_file(self, prog: &Program) -> CResult<(CompiledFile, CompileWarnings)> {
        self.compile_file_from_source(prog, None)
    }

    fn compile_file_from_source(
        mut self,
        prog: &Program,
        source: Option<&[u8]>,
    ) -> CResult<(CompiledFile, CompileWarnings)> {
        self.fns.push(FnCtx::new(FnKind::Main, ZStr::empty(), 1));
        if let Err(e) = self.compile_top_stmts(prog) {
            let e = self.with_warnings(e);
            return Err(e);
        }
        // Zend emits the implicit file return at the scanner's final line.
        if let Some(source) = source {
            let scanned = self
                .halt_offset
                .and_then(|end| source.get(..end))
                .unwrap_or(source);
            self.line = 1 + scanned
                .iter()
                .enumerate()
                .filter(|&(i, &byte)| {
                    byte == b'\n' || (byte == b'\r' && scanned.get(i + 1) != Some(&b'\n'))
                })
                .count() as u32;
        }
        let line = self.line;
        if self.is_eval {
            self.emit_return_null(line);
        } else {
            let one = self.lit(Zval::Long(1));
            self.emit(Opcode::Return, one, Operand::Unused, Operand::Unused);
        }
        let ctx = self.fns.pop().unwrap();
        let mut oa = match self.finish_op_array(ctx) {
            Ok(oa) => oa,
            Err(e) => {
                let e = self.with_warnings(e);
                return Err(e);
            }
        };
        oa.halt_offset = self.halt_offset;
        Ok((
            CompiledFile {
                main: OpArrayRef::new(oa),
                functions: std::mem::take(&mut self.hoisted_fns),
                classes: std::mem::take(&mut self.hoisted_classes),
            },
            self.warnings,
        ))
    }

    /// Zend emits a compile warning the moment it is raised, so a later
    /// compile error still has it printed first; the compiler only collects
    /// them, so hand the pending ones to the error that aborts the compile.
    fn with_warnings(&mut self, mut e: CompileError) -> CompileError {
        e.warnings = std::mem::take(&mut self.warnings);
        e
    }

    pub(crate) fn cur(&mut self) -> &mut FnCtx {
        self.fns.last_mut().unwrap()
    }

    // ---- emission -----------------------------------------------------------

    pub(crate) fn emit(
        &mut self,
        code: Opcode,
        op1: Operand,
        op2: Operand,
        result: Operand,
    ) -> usize {
        let line = self.line;
        let f = self.cur();
        f.ops.push(Op::new(code, op1, op2, result, line));
        // A result temp is born defined: a statement that later drops it
        // frees it, and a suspended frame's cleanup releases it either way
        if let Operand::Tmp(t) = result {
            f.defined_tmps.insert(t);
        }
        f.ops.len() - 1
    }

    pub(crate) fn emit_ext(
        &mut self,
        code: Opcode,
        op1: Operand,
        op2: Operand,
        result: Operand,
        ext: u32,
    ) -> usize {
        let i = self.emit(code, op1, op2, result);
        self.cur().ops[i].ext = ext;
        i
    }

    /// Emit an op producing a fresh TMP.
    pub(crate) fn emit_tmp(&mut self, code: Opcode, op1: Operand, op2: Operand) -> Operand {
        let t = self.new_tmp();
        self.emit(code, op1, op2, t);
        t
    }

    pub(crate) fn emit_jmp(&mut self, code: Opcode, op1: Operand) -> usize {
        self.emit(code, op1, Operand::Unused, Operand::Unused)
    }

    pub(crate) fn next_op(&mut self) -> usize {
        self.cur().ops.len()
    }

    pub(crate) fn patch_jmp(&mut self, at: usize, target: usize) {
        self.cur().ops[at].jmp = target as u32;
    }

    pub(crate) fn patch_to_here(&mut self, at: usize) {
        let t = self.next_op();
        self.patch_jmp(at, t);
    }

    pub(crate) fn new_tmp(&mut self) -> Operand {
        let f = self.cur();
        let t = f.num_tmps;
        f.num_tmps += 1;
        Operand::Tmp(t)
    }

    pub(crate) fn lit(&mut self, v: Zval) -> Operand {
        let key = match &v {
            Zval::Null => Some(LitKey::Null),
            Zval::Bool(b) => Some(LitKey::Bool(*b)),
            Zval::Long(l) => Some(LitKey::Long(*l)),
            Zval::Double(d) => Some(LitKey::Double(d.to_bits())),
            Zval::Str(s) => Some(LitKey::Str(s.to_vec())),
            _ => None,
        };
        if let Zval::Arr(a) = &v {
            crate::vm::gc::register_immutable(a);
        }
        let f = self.cur();
        if let Some(k) = key {
            if let Some(&i) = f.lit_map.get(&k) {
                return Operand::Const(i);
            }
            // a literal string is interned: it has no refcount even when
            // several op arrays share it (Z_REFCOUNTED_P is false)
            let v = match v {
                Zval::Str(s) => Zval::Str(ZStr::interned(s.rc())),
                v => v,
            };
            let i = f.literals.len() as u32;
            f.literals.push(v);
            f.lit_map.insert(k, i);
            Operand::Const(i)
        } else {
            let i = f.literals.len() as u32;
            f.literals.push(v);
            Operand::Const(i)
        }
    }

    pub(crate) fn lit_str(&mut self, s: &[u8]) -> Operand {
        self.lit(Zval::Str(ZStr::from_slice(s)))
    }

    /// `zend_compile_simple_var` with BP_VAR_R.
    pub(crate) fn var_read(&mut self, name: &[u8], line: u32) -> u32 {
        if name == b"http_response_header" && !self.cur().has_assigned_to_http_response_header {
            self.compile_warning(
                crate::vm::errors::E::DEPRECATED,
                "The predefined locally scoped $http_response_header variable is deprecated, \
                 call http_get_last_response_headers() instead",
                line,
            );
        }
        self.lookup_cv(name)
    }

    /// BP_VAR_W: the assignment silences the deprecation for the whole body.
    pub(crate) fn var_write(&mut self, name: &[u8]) -> u32 {
        if name == b"http_response_header" {
            self.cur().has_assigned_to_http_response_header = true;
        }
        self.lookup_cv(name)
    }

    pub(crate) fn lookup_cv(&mut self, name: &[u8]) -> u32 {
        // zend_compile_simple_var: a jit auto-global is created at the first
        // reference, however the variable is used
        if crate::compile::walk::is_auto_global(name) {
            self.env.auto_global(name);
        }
        let f = self.cur();
        if let Some(&i) = f.var_map.get(name) {
            return i;
        }
        let i = f.vars.len() as u32;
        let z = ZStr::from_slice(name);
        f.vars.push(z.clone());
        f.var_map.insert(z, i);
        i
    }

    pub(crate) fn add_cexpr(&mut self, e: CExpr) -> u32 {
        let f = self.cur();
        f.cexprs.push(e);
        (f.cexprs.len() - 1) as u32
    }

    pub(crate) fn emit_return_null(&mut self, line: u32) {
        self.line = line;
        let n = self.lit(Zval::Null);
        let is_gen = self.cur().is_generator;
        let by_ref = self.cur().returns_ref;
        self.emit_ext(
            if is_gen {
                Opcode::GeneratorReturn
            } else if by_ref {
                Opcode::ReturnByRef
            } else {
                Opcode::Return
            },
            n,
            Operand::Unused,
            Operand::Unused,
            crate::opcode::IMPLICIT_RETURN,
        );
    }

    /// Pass two's jump resolution: `zend_resolve_goto_label` for each goto,
    /// then `zend_check_finally_breakout` for every goto and break/continue.
    fn resolve_jumps(f: &mut FnCtx) -> CResult<()> {
        for j in std::mem::take(&mut f.jumps) {
            let (op, target) = match j {
                JumpCheck::BrkCont { op } => (op, f.ops[op].jmp as usize),
                JumpCheck::Goto {
                    op,
                    label,
                    brk_cont,
                    unwind_start,
                } => {
                    let Some(dest) = f.labels.get(&label).copied() else {
                        return err(
                            format!("'goto' to undefined label '{}'", label.to_string_lossy()),
                            f.ops[op].line,
                        );
                    };
                    Self::resolve_goto_label(f, op, dest, brk_cont, unwind_start)?;
                    (op, dest.op)
                }
            };
            Self::check_finally_breakout(f, op, target)?;
        }
        Ok(())
    }

    /// `zend_resolve_goto_label`: reject a jump into a loop/switch, drop the
    /// unwind ops the jump does not need, and point the JMP at the label.
    fn resolve_goto_label(
        f: &mut FnCtx,
        op: usize,
        dest: LabelInfo,
        brk_cont: i64,
        unwind_start: usize,
    ) -> CResult<()> {
        let line = f.ops[op].line;
        let mut remove_oplines = op - unwind_start;
        let mut current = brk_cont;
        while current != dest.brk_cont {
            if current == -1 {
                return err("'goto' into loop or switch statement is disallowed", line);
            }
            if f.brk_cont[current as usize].start >= 0 {
                remove_oplines -= 1;
            }
            current = f.brk_cont[current as usize].parent;
        }
        // a goto from inside a try (before its finally) to a label outside the
        // try still has to run the finally: keep that FAST_CALL
        for elem in &f.try_catch {
            if elem.try_op as usize > op {
                break;
            }
            if elem.finally_op != 0
                && op < elem.finally_op as usize - 1
                && (dest.op > elem.finally_end as usize || dest.op < elem.try_op as usize)
            {
                remove_oplines -= 1;
            }
        }
        f.ops[op].jmp = dest.op as u32;
        // Zend NOPs *downward* from the JMP, so it drops the outermost unwind
        // ops (emitted last) and keeps the ones nearest the jump.
        for i in 0..remove_oplines {
            f.ops[op - 1 - i].code = Opcode::Nop;
        }
        Ok(())
    }

    /// `zend_check_finally_breakout`: a jump may not enter or leave a finally
    /// block. `op` is the jumping instruction, `dst` its target.
    fn check_finally_breakout(f: &FnCtx, op: usize, dst: usize) -> CResult<()> {
        let line = f.ops[op].line;
        for tc in &f.try_catch {
            if tc.finally_op == 0 {
                continue;
            }
            let (fo, fe) = (tc.finally_op as usize, tc.finally_end as usize);
            if (op < fo || op >= fe) && (fo..=fe).contains(&dst) {
                return err("jump into a finally block is disallowed", line);
            }
            if (fo..=fe).contains(&op) && (dst > fe || dst < fo) {
                return err("jump out of a finally block is disallowed", line);
            }
        }
        Ok(())
    }

    /// Resolve TMP numbering into slots and goto targets; build the OpArray.
    pub(crate) fn finish_op_array(&mut self, mut f: FnCtx) -> CResult<OpArray> {
        Self::resolve_jumps(&mut f)?;
        // `pass_two`'s ZEND_FREE_ON_RETURN tail (zend_opcode.c:1009): an
        // exception from a loop var freed on return is logically thrown at the
        // loop's own FE_FREE, so record that distance for HANDLE_EXCEPTION
        let mut last_use: std::collections::HashMap<u32, usize> = std::collections::HashMap::new();
        for i in 0..f.ops.len() {
            let op = &f.ops[i];
            if !matches!(
                op.code,
                crate::opcode::Opcode::Free | crate::opcode::Opcode::FeFree
            ) {
                continue;
            }
            let crate::opcode::Operand::Tmp(t) = op.op1 else {
                continue;
            };
            last_use.insert(t, i);
        }
        for i in 0..f.ops.len() {
            let op = &f.ops[i];
            let crate::opcode::Operand::Tmp(t) = op.op1 else {
                continue;
            };
            if op.ext & 1 == 0
                || !matches!(
                    op.code,
                    crate::opcode::Opcode::Free | crate::opcode::Opcode::FeFree
                )
            {
                continue;
            }
            let Some(&last) = last_use.get(&t) else {
                continue;
            };
            if last > i {
                // a nested loop's own free-on-return chains on top of this one
                let tail = f.ops[last].ext & 1;
                let extra = f.ops[last].jmp as usize;
                f.ops[i].jmp = (last - i + if tail != 0 { extra } else { 0 }) as u32;
            }
        }
        let ncv = f.vars.len() as u32;
        let fix = |o: &mut Operand| {
            if let Operand::Tmp(t) = o {
                *t += ncv;
            }
        };
        for op in &mut f.ops {
            fix(&mut op.op1);
            fix(&mut op.op2);
            fix(&mut op.result);
        }
        let auto_globals = f
            .vars
            .iter()
            .enumerate()
            .filter(|(_, v)| {
                // $GLOBALS and $_SESSION are not CVs; they resolve through the global symbol table.
                v.as_bytes() != b"GLOBALS"
                    && v.as_bytes() != b"_SESSION"
                    && walk::is_auto_global(v.as_bytes())
            })
            .map(|(i, _)| i as u32)
            .collect();
        let mut oa = OpArray {
            auto_globals,
            fn_cache: (0..f.ops.len()).map(|_| Default::default()).collect(),
            fn_cache_dirty: std::cell::Cell::new(false),
            dynamic_call_fallback: Default::default(),
            instanceof_cache: std::cell::RefCell::new(Vec::new()),
            fast_jit_hits: std::cell::Cell::new(0),
            fast_jit_code: std::cell::Cell::new(0),
            fast_abi_code: std::cell::Cell::new(0),
            param_ce_cache: [
                std::cell::Cell::new(0),
                std::cell::Cell::new(0),
                std::cell::Cell::new(0),
                std::cell::Cell::new(0),
            ],
            ret_ce_cache: std::cell::Cell::new(0),
            method_cache: Default::default(),
            static_method_cache: Default::default(),
            class_constant_cache: Default::default(),
            property_cache: Default::default(),
            has_integer_loops: false,
            new_live: {
                // `zend_add_live_range`: an exception at op N releases the
                // NEW results whose range covers N
                let mut last_use: std::collections::HashMap<u32, u32> = Default::default();
                for (i, op) in f.ops.iter().enumerate() {
                    for o in [op.op1, op.op2] {
                        if let Operand::Tmp(t) = o {
                            last_use.insert(t, i as u32);
                        }
                    }
                }
                let mut v = Vec::new();
                for (i, op) in f.ops.iter().enumerate() {
                    if op.code != crate::opcode::Opcode::New {
                        continue;
                    }
                    let Operand::Tmp(slot) = op.result else {
                        continue;
                    };
                    let end = last_use.get(&slot).map_or(i as u32 + 1, |&l| l + 1);
                    v.push(crate::opcode::NewLive {
                        start: i as u32 + 1,
                        call: op.jmp,
                        end,
                        slot,
                    });
                }
                v
            },
            tmp_def: Default::default(),
            ops: f.ops,
            literals: f.literals,
            vars: f.vars,
            num_slots: ncv + f.num_tmps,
            filename: self.filename.clone(),
            line_start: f.line_start,
            line_end: self.line,
            try_catch: f.try_catch,
            statics: f.statics,
            cexprs: f.cexprs,
            const_attrs: f.const_attrs,
            funcs: f.funcs,
            classes: f.classes,
            strict_types: self.strict_types,
            is_generator: f.is_generator,
            halt_offset: None,
            #[cfg(feature = "jit")]
            jit: Default::default(),
        };
        if f.kind != FnKind::Main {
            slots::reuse_temporaries(&mut oa);
        }
        for (i, op) in oa.ops.iter().enumerate() {
            if let Operand::Tmp(t) = op.result {
                oa.tmp_def.insert(t, i);
            }
        }
        Ok(oa)
    }

    // ---- names ----------------------------------------------------------------

    fn join_ns(&self, rest: &[u8]) -> ZStr {
        match &self.ns {
            Some(ns) => {
                let mut v = ns.to_vec();
                v.push(b'\\');
                v.extend_from_slice(rest);
                ZStr::new(v)
            }
            None => ZStr::from_slice(rest),
        }
    }

    pub(crate) fn is_special_class(lc: &[u8]) -> bool {
        lc == b"self" || lc == b"parent" || lc == b"static"
    }

    /// `zend_resolve_class_name`.
    pub(crate) fn resolve_class_name(&self, name: &Name, line: u32) -> CResult<ZStr> {
        let text = &name.text;
        match name.kind {
            NameKind::FullyQualified => {
                return Ok(ZStr::from_slice(text));
            }
            NameKind::Relative => return Ok(self.join_ns(text)),
            NameKind::Unqualified => {}
        }
        let lc = text.to_ascii_lowercase();
        if !text.contains(&b'\\') {
            if Self::is_special_class(&lc) {
                return Ok(ZStr::from_slice(text));
            }
            if let Some(full) = self.use_class.get(&lc) {
                return Ok(strip_leading_sep(full));
            }
            let _ = line;
            return Ok(self.join_ns(text));
        }
        // qualified: the first segment may be an imported namespace/class
        let first_end = text.iter().position(|&c| c == b'\\').unwrap();
        let first = lc[..first_end].to_vec();
        if let Some(full) = self.use_class.get(&first) {
            let mut v = full.to_vec();
            v.extend_from_slice(&text[first_end..]);
            return Ok(ZStr::new(v));
        }
        Ok(self.join_ns(text))
    }

    /// Resolve a class name used in `new X`, `X::`, `instanceof X`, etc.
    /// Reserved type names are rejected like Zend's `zend_assert_valid_class_name`.
    pub(crate) fn resolve_class_ref(&self, name: &Name, line: u32) -> CResult<ZStr> {
        let r = self.resolve_class_name(name, line)?;
        Ok(r)
    }

    /// `zend_register_seen_symbol` / `zend_have_seen_symbol`; class and
    /// function names are keyed lowercased, constants case-sensitively.
    pub(crate) fn register_seen_symbol(&mut self, name: &[u8], kind: u8) {
        *self.seen_symbols.entry(name.to_vec()).or_insert(0) |= kind;
    }

    pub(crate) fn have_seen_symbol(&self, name: &[u8], kind: u8) -> bool {
        self.seen_symbols.get(name).is_some_and(|v| v & kind != 0)
    }

    /// `zend_check_already_in_use`: an import may not shadow a declaration
    /// unless it points at that same declaration.
    pub(crate) fn check_already_in_use(
        &self,
        kind: u8,
        old_name: &[u8],
        new_name: &[u8],
        check_name: &[u8],
        line: u32,
    ) -> CResult<()> {
        if old_name.eq_ignore_ascii_case(check_name) {
            return Ok(());
        }
        let what = match kind {
            SEEN_FUNCTION => " function",
            SEEN_CONST => " const",
            _ => "",
        };
        err(
            format!(
                "Cannot use{what} {} as {} because the name is already in use",
                String::from_utf8_lossy(old_name),
                String::from_utf8_lossy(new_name)
            ),
            line,
        )
    }

    /// `zend_assert_valid_class_name`: `what` is the full kind phrase
    /// ("a class name", "an interface name", "a class alias", ...).
    pub(crate) fn check_class_name_valid(&self, name: &[u8], line: u32, what: &str) -> CResult<()> {
        let lc = name.to_ascii_lowercase();
        if RESERVED_CLASS_NAMES
            .iter()
            .any(|r| r.as_bytes() == lc.as_slice())
        {
            return err(
                format!(
                    "Cannot use \"{}\" as {} as it is reserved",
                    String::from_utf8_lossy(name),
                    what
                ),
                line,
            );
        }
        Ok(())
    }

    /// Function name for a call: (primary, fallback-for-unqualified-in-ns).
    pub(crate) fn resolve_function_name(&self, name: &Name) -> (ZStr, Option<ZStr>) {
        let text = &name.text;
        match name.kind {
            NameKind::FullyQualified => return (ZStr::from_slice(text), None),
            NameKind::Relative => return (self.join_ns(text), None),
            NameKind::Unqualified => {}
        }
        if !text.contains(&b'\\') {
            if let Some(full) = self.use_fn.get(&text.to_ascii_lowercase()) {
                return (strip_leading_sep(full), None);
            }
            if self.ns.is_some() {
                return (self.join_ns(text), Some(ZStr::from_slice(text)));
            }
            return (ZStr::from_slice(text), None);
        }
        let first_end = text.iter().position(|&c| c == b'\\').unwrap();
        let first = text[..first_end].to_ascii_lowercase();
        if let Some(full) = self.use_class.get(&first) {
            let mut v = strip_leading_sep(full).to_vec();
            v.extend_from_slice(&text[first_end..]);
            return (ZStr::new(v), None);
        }
        (self.join_ns(text), None)
    }

    /// Constant name: (primary, fallback).
    pub(crate) fn resolve_const_name(&self, name: &Name) -> (ZStr, Option<ZStr>) {
        let text = &name.text;
        match name.kind {
            NameKind::FullyQualified => return (ZStr::from_slice(text), None),
            NameKind::Relative => return (self.join_ns(text), None),
            NameKind::Unqualified => {}
        }
        if !text.contains(&b'\\') {
            if let Some(full) = self.use_const.get(text.as_slice()) {
                return (strip_leading_sep(full), None);
            }
            if self.ns.is_some() {
                return (self.join_ns(text), Some(ZStr::from_slice(text)));
            }
            return (ZStr::from_slice(text), None);
        }
        let first_end = text.iter().position(|&c| c == b'\\').unwrap();
        let first = text[..first_end].to_ascii_lowercase();
        if let Some(full) = self.use_class.get(&first) {
            let mut v = full.to_vec();
            v.extend_from_slice(&text[first_end..]);
            return (ZStr::new(v), None);
        }
        (self.join_ns(text), None)
    }

    pub(crate) fn current_class_name(&self) -> Option<ZStr> {
        self.class_ctx.last().map(|c| c.name.clone())
    }

    pub(crate) fn compile_warning(&mut self, level: i64, msg: impl Into<String>, line: u32) {
        self.warnings.push((level, msg.into(), line));
    }
}

/// Compile a parsed program for the given file. `src` is the text the scanner
/// saw (`lex_src`), so escape warnings use its line numbers.
pub fn compile(
    env: &dyn CompileEnv,
    prog: &Program,
    filename: &[u8],
    src: &[u8],
    is_eval: bool,
    short_tags: bool,
) -> CResult<(CompiledFile, CompileWarnings)> {
    let mut c = Compiler::new(env, filename);
    c.is_eval = is_eval;
    // Raised while the scanner decodes the literal, before any later
    // compile-time deprecation on the same string.
    for (line, msg) in php_lexer::string_compile_warnings(src, short_tags) {
        c.compile_warning(crate::vm::E::COMPILE_WARNING, msg, line);
    }
    c.compile_file_from_source(
        prog,
        cfg!(any(feature = "ext-pcov", feature = "ext-xdebug")).then_some(src),
    )
}
