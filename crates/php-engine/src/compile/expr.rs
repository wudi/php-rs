//! Expressions (`compile_expr` and the var fetch machinery).

use php_ast::{
    Arg, ArrayItem, ArraySyntax, BinOp, CanonCast, CastKind, EncapsPart, Expr, ExprKind,
    IncludeKind, MagicConst, MemberName, Name, NameKind, UnaryOp,
};

use super::{CResult, Compiler, FnKind, err};
use crate::array::{Key, ZArray};
use crate::func::{FastBuiltin, Func, FuncRef};
use crate::opcode::{Op, Opcode, Operand, PARENT_HOOK, fetch_class, path_base};
use crate::zval::{ZStr, Zval};

fn source_directory(filename: &[u8]) -> Option<&[u8]> {
    let slash = memchr::memrchr(b'/', filename)?;
    Some(&filename[..slash.max(1)])
}

/// Fold only byte strings that cannot call PHP or emit a diagnostic.
/// Leave filenames without a directory to compile_magic's cwd fallback.
fn append_literal_string(e: &Expr, filename: &[u8], bytes: &mut Vec<u8>) -> Option<()> {
    match &e.kind {
        ExprKind::Str(s) => bytes.extend_from_slice(s),
        ExprKind::Magic(MagicConst::File) => bytes.extend_from_slice(filename),
        ExprKind::Magic(MagicConst::Dir) => bytes.extend_from_slice(source_directory(filename)?),
        ExprKind::Binary(BinOp::Concat, left, right) => {
            append_literal_string(left, filename, bytes)?;
            append_literal_string(right, filename, bytes)?;
        }
        ExprKind::Parenthesized(inner) => append_literal_string(inner, filename, bytes)?,
        _ => return None,
    }
    Some(())
}

/// FetchR/IsSet ext flag: the variable-variable is looked up in globals
pub const FETCH_GLOBAL: u32 = 1;
// SEND_* `ext` holds the 1-based argument number in the low 24 bits (a
// mysqli_stmt_bind_param() call can carry 65522 of them); flags sit above it.
/// SendVarEx flag: the value comes from a function call. A value return is a
/// TMP (`SEND_VAL_EX`, Error); a by-ref return stays a reference.
pub const SEND_FROM_CALL: u32 = 1 << 24;
/// SendVal flag: runtime by-ref check (SEND_VAL_EX)
pub const SEND_VAL_EX: u32 = 1 << 25;
/// SendVal flag: SEND_USER, a by-ref parameter warns and wraps
pub const SEND_USER: u32 = 1 << 26;
/// FUNC_ARG fetch whose dimension starts from a temporary expression.
pub const SEND_TEMP_WRITE: u32 = 1 << 27;
/// SendVarEx flag: operand is FETCH_THIS (PHP's SEND_VAR_EX, no Notice).
pub const SEND_THIS: u32 = 1 << 28;
/// The argument number mask in a SEND_* `ext`.
pub const SEND_ARGS: u32 = 0xff_ffff;
/// BindLexical flags
pub const BIND_REF: u32 = 1;
pub const BIND_IMPLICIT: u32 = 2;
/// `compile_expr`'s write-context wording: a method or static call is
/// reported as a method, every other call as a function
pub(crate) fn write_ctx_call_msg(e: &Expr) -> &'static str {
    if matches!(
        e.kind,
        ExprKind::MethodCall(..) | ExprKind::NullsafeMethodCall(..) | ExprKind::StaticCall(..)
    ) {
        "Can't use method return value in write context"
    } else {
        "Can't use function return value in write context"
    }
}

/// IssetIsEmpty flag
pub const ISEMPTY: u32 = 1;
/// JmpNull short-circuit kinds (ext)
pub const SC_EXPR: u32 = 0;
pub const SC_ISSET: u32 = 1;
pub const SC_EMPTY: u32 = 2;
/// JMP_NULL_BP_VAR_IS: no undefined-variable warning
pub const SC_BP_VAR_IS: u32 = 4;
/// Cast ext values
pub const CAST_NULL: u32 = 0;
pub const CAST_BOOL: u32 = 1;
pub const CAST_LONG: u32 = 2;
pub const CAST_DOUBLE: u32 = 3;
pub const CAST_STRING: u32 = 4;
pub const CAST_ARRAY: u32 = 5;
pub const CAST_OBJECT: u32 = 6;
/// IncDecDim kinds
pub const INC_PRE: u32 = 0;
pub const DEC_PRE: u32 = 1;
pub const INC_POST: u32 = 2;
pub const DEC_POST: u32 = 3;
/// FetchDimR/FetchObjR ext: fetch is the base of a further dim/prop
/// (affects "Trying to access array offset" style messages: none in 8.x)
pub const INCLUDE_ONCE_FLAG: u32 = 0;

/// Where a write goes.
#[derive(Clone, Copy, Debug)]
pub(crate) enum WTarget {
    Cv(u32),
    /// container, key (Unused key = append)
    Dim(Operand, Operand),
    /// container (Unused = $this), property name
    Obj(Operand, Operand),
    /// class operand, name, class-kind ext
    StaticProp(Operand, Operand, u32),
    /// `$$name`
    VarVar(Operand),
    /// `$GLOBALS[name]`
    Global(Operand),
}

/// `vm_set_opcode_handler`'s commutative rule: operand kinds sort as
/// UNUSED(0) < CONST(1) < TMP(2) < VAR(4) < CV(8), and op1 < op2 swaps.
fn commutative_swap(lk: u8, rk: u8) -> bool {
    lk < rk
}

/// `try_ct_eval_binary_op` for the numeric operators: both operands are
/// constants, and `binary_op_produces_error` holds, so the fold emits
/// no warning and cannot throw. Comparisons and array union stay unfolded.
fn ct_eval_binary(op: BinOp, a: &Zval, b: &Zval) -> Option<Zval> {
    use crate::vm::ops::{Num, fits_long, is_numeric_str};

    // try_get_long / try_get_double
    fn num(v: &Zval) -> Option<Num> {
        match v {
            Zval::Long(l) => Some(Num::Long(*l)),
            Zval::Double(d) => Some(Num::Double(*d)),
            Zval::Bool(b) => Some(Num::Long(*b as i64)),
            Zval::Null => Some(Num::Long(0)),
            Zval::Str(s) => is_numeric_str(s, false).map(|i| i.num),
            _ => None,
        }
    }
    // is_op_long_compatible: the value survives a lossless cast to long
    fn exact_long(v: &Zval) -> Option<i64> {
        match num(v)? {
            Num::Long(l) => Some(l),
            Num::Double(d) if fits_long(d) && d.trunc() == d => Some(d as i64),
            _ => None,
        }
    }

    // `&`, `|`, `^` on two strings work on the bytes
    if matches!(op, BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor)
        && let (Zval::Str(x), Zval::Str(y)) = (a, b)
    {
        use crate::vm::ops::StringBitwise;
        let op = match op {
            BinOp::BitOr => StringBitwise::Or,
            BinOp::BitAnd => StringBitwise::And,
            _ => StringBitwise::Xor,
        };
        return Some(Zval::Str(ZStr::from_buffer(op.apply(x, y))));
    }

    // `%`, `<<`, `>>`, `&`, `|`, `^` cast both operands to long first
    let (x, y) = match op {
        BinOp::Mod | BinOp::Sl | BinOp::Sr | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor => {
            (Num::Long(exact_long(a)?), Num::Long(exact_long(b)?))
        }
        _ => (num(a)?, num(b)?),
    };
    let ints = match (x, y) {
        (Num::Long(x), Num::Long(y)) => Some((x, y)),
        _ => None,
    };
    match op {
        BinOp::Add | BinOp::Sub | BinOp::Mul => match (x, y) {
            (Num::Long(x), Num::Long(y)) => {
                let r = match op {
                    BinOp::Add => x.checked_add(y),
                    BinOp::Sub => x.checked_sub(y),
                    _ => x.checked_mul(y),
                };
                Some(match r {
                    Some(r) => Zval::Long(r),
                    None => Zval::Double(match op {
                        BinOp::Add => x as f64 + y as f64,
                        BinOp::Sub => x as f64 - y as f64,
                        _ => x as f64 * y as f64,
                    }),
                })
            }
            _ => {
                let (x, y) = (numf(x), numf(y));
                Some(Zval::Double(match op {
                    BinOp::Add => x + y,
                    BinOp::Sub => x - y,
                    _ => x * y,
                }))
            }
        },
        BinOp::Div => {
            let (x, y) = (numf(x), numf(y));
            if y == 0.0 {
                return None; // DivisionByZeroError
            }
            Some(match ints {
                Some((x, y)) if !(y == -1 && x == i64::MIN) && x % y == 0 => Zval::Long(x / y),
                _ => Zval::Double(x / y),
            })
        }
        BinOp::Mod => {
            let (x, y) = ints.unwrap();
            if y == 0 {
                return None; // DivisionByZeroError
            }
            Some(Zval::Long(if y == -1 { 0 } else { x % y }))
        }
        BinOp::Pow => match (x, y) {
            (Num::Long(b), Num::Long(mut e)) => {
                if e < 0 {
                    if b == 0 {
                        return None; // deprecation
                    }
                    return Some(Zval::Double((b as f64).powf(e as f64)));
                }
                let mut l1: i64 = 1;
                let mut l2 = b;
                while e >= 1 {
                    if e % 2 != 0 {
                        match l1.checked_mul(l2) {
                            Some(v) => l1 = v,
                            None => {
                                return Some(Zval::Double(l1 as f64 * (l2 as f64).powf(e as f64)));
                            }
                        }
                        e -= 1;
                    } else {
                        match l2.checked_mul(l2) {
                            Some(v) => {
                                l2 = v;
                                e /= 2;
                            }
                            None => {
                                return Some(Zval::Double(l1 as f64 * (l2 as f64).powf(e as f64)));
                            }
                        }
                    }
                }
                Some(Zval::Long(l1))
            }
            _ => {
                let (b, e) = (numf(x), numf(y));
                if b == 0.0 && e < 0.0 {
                    return None; // deprecation
                }
                Some(Zval::Double(b.powf(e)))
            }
        },
        BinOp::Sl | BinOp::Sr => {
            let (x, y) = ints.unwrap();
            if y < 0 {
                return None; // ArithmeticError: Bit shift by negative number
            }
            if op == BinOp::Sl {
                Some(Zval::Long(if y >= 64 {
                    0
                } else {
                    x.wrapping_shl(y as u32)
                }))
            } else {
                Some(Zval::Long(if y >= 64 {
                    if x < 0 { -1 } else { 0 }
                } else {
                    x >> y
                }))
            }
        }
        BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor => {
            let (x, y) = ints.unwrap();
            Some(Zval::Long(match op {
                BinOp::BitAnd => x & y,
                BinOp::BitOr => x | y,
                _ => x ^ y,
            }))
        }
        _ => None,
    }
}

fn numf(n: crate::vm::ops::Num) -> f64 {
    match n {
        crate::vm::ops::Num::Long(l) => l as f64,
        crate::vm::ops::Num::Double(d) => d,
    }
}

pub(crate) fn binop_code(op: BinOp) -> Opcode {
    match op {
        BinOp::Add => Opcode::Add,
        BinOp::Sub => Opcode::Sub,
        BinOp::Mul => Opcode::Mul,
        BinOp::Div => Opcode::Div,
        BinOp::Mod => Opcode::Mod,
        BinOp::Pow => Opcode::Pow,
        BinOp::Concat => Opcode::Concat,
        BinOp::Sl => Opcode::Sl,
        BinOp::Sr => Opcode::Sr,
        BinOp::BitAnd => Opcode::BwAnd,
        BinOp::BitOr => Opcode::BwOr,
        BinOp::BitXor => Opcode::BwXor,
        BinOp::BoolXor => Opcode::BoolXor,
        BinOp::Identical => Opcode::IsIdentical,
        BinOp::NotIdentical => Opcode::IsNotIdentical,
        BinOp::Equal => Opcode::IsEqual,
        BinOp::NotEqual => Opcode::IsNotEqual,
        BinOp::Smaller => Opcode::IsSmaller,
        BinOp::SmallerOrEqual => Opcode::IsSmallerOrEqual,
        BinOp::Greater => Opcode::IsSmaller,
        BinOp::GreaterOrEqual => Opcode::IsSmallerOrEqual,
        BinOp::Spaceship => Opcode::Spaceship,
    }
}

/// AssignOp ext encoding of a binary operator.
pub fn binop_to_ext(op: BinOp) -> u32 {
    binop_code(op) as u32
}

impl<'e> Compiler<'e> {
    pub(crate) fn compile_expr(&mut self, e: &Expr) -> CResult<Operand> {
        self.compile_expr_ex(e, false)
    }

    pub(crate) fn is_variable(e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Var(_)
            | ExprKind::VarVar(_)
            | ExprKind::Dim(..)
            | ExprKind::Prop(..)
            | ExprKind::NullsafeProp(..)
            | ExprKind::StaticProp(..) => true,
            ExprKind::Parenthesized(i) => Self::is_variable(i) && false,
            _ => false,
        }
    }

    pub(crate) fn is_call(e: &Expr) -> bool {
        matches!(
            &e.kind,
            ExprKind::Call(..)
                | ExprKind::MethodCall(..)
                | ExprKind::NullsafeMethodCall(..)
                | ExprKind::StaticCall(..)
        )
    }

    /// The expressions `compile_expr` leaves in a VAR operand rather
    /// than a TMP (compile.c:3866, 4922).
    fn is_tmp_var(e: &Expr) -> bool {
        matches!(
            &e.kind,
            ExprKind::New(..)
                | ExprKind::NewAnon(..)
                | ExprKind::Include(..)
                | ExprKind::ShellExec(..)
                | ExprKind::Pipe(..)
        )
    }

    /// A `list()`/`[]` assignment with a by-ref element: it compiles through
    /// `MAKE_REF`, which leaves an IS_VAR-like operand.
    fn list_assign_makes_var(e: &Expr) -> bool {
        matches!(&e.kind, ExprKind::Assign(t, _) if matches!(&t.kind, ExprKind::Array(_, items) if Self::list_has_refs(items)))
    }

    fn is_this(e: &Expr) -> bool {
        matches!(&e.kind, ExprKind::Var(n) if n == b"this")
    }

    fn unparen(e: &Expr) -> &Expr {
        match &e.kind {
            ExprKind::Parenthesized(i) => Self::unparen(i),
            _ => e,
        }
    }

    /// Compile an expression for its value (BP_VAR_R).
    pub(crate) fn compile_expr_ex(&mut self, e: &Expr, discard: bool) -> CResult<Operand> {
        self.line = e.line;
        // `??=` memoization (compile_memoized_expr)
        if let Some(m) = &self.memo {
            if m.compile {
                let saved = self.memo.take();
                let r = self.compile_expr_inner(e, discard);
                self.memo = saved;
                let r = r?;
                let keep = match r {
                    Operand::Tmp(_) => {
                        let k = self.new_tmp();
                        self.emit(Opcode::CopyTmp, r, Operand::Unused, k);
                        k
                    }
                    o => o,
                };
                self.memo
                    .as_mut()
                    .unwrap()
                    .map
                    .push((e as *const Expr, keep));
                return Ok(r);
            }
            let p = e as *const Expr;
            if let Some(&(_, o)) = m.map.iter().find(|(q, _)| *q == p) {
                return Ok(o);
            }
        }
        self.compile_expr_inner(e, discard)
    }

    fn compile_expr_inner(&mut self, e: &Expr, discard: bool) -> CResult<Operand> {
        let line = e.line;
        match &e.kind {
            ExprKind::Int(i) => Ok(self.lit(Zval::Long(*i))),
            ExprKind::Float(f) => Ok(self.lit(Zval::Double(*f))),
            ExprKind::Str(s) => Ok(self.lit_str(s)),
            ExprKind::Encaps(parts) => self.compile_encaps(parts, line),
            ExprKind::ShellExec(parts) => {
                // compile_shell_exec: E_DEPRECATED at compile time.
                self.compile_warning(
                    crate::vm::errors::E::DEPRECATED,
                    "The backtick (`) operator is deprecated, use shell_exec() instead",
                    line,
                );
                let s = self.compile_encaps(parts, line)?;
                let name = self.lit_str(b"shell_exec");
                self.emit(
                    Opcode::InitFcallByName,
                    Operand::Unused,
                    name,
                    Operand::Unused,
                );
                self.emit_ext(Opcode::SendVal, s, Operand::Unused, Operand::Unused, 1);
                Ok(self.emit_tmp(Opcode::DoFcall, Operand::Unused, Operand::Unused))
            }
            ExprKind::Array(syntax, items) => {
                if *syntax == ArraySyntax::List {
                    return err("Cannot use list() as standalone expression", line);
                }
                self.compile_array(items, line)
            }
            ExprKind::Const(name) => self.compile_const(name, line),
            ExprKind::Magic(m) => self.compile_magic(*m, line),
            ExprKind::Var(name) => {
                if name == b"this" {
                    return Ok(self.emit_tmp(Opcode::FetchThis, Operand::Unused, Operand::Unused));
                }
                if name == b"GLOBALS" || name == b"_SESSION" {
                    // auto-globals are not CVs: FETCH_R with FETCH_GLOBAL
                    let n = self.lit_str(name);
                    let t = self.new_tmp();
                    self.emit_ext(Opcode::FetchR, n, Operand::Unused, t, FETCH_GLOBAL);
                    return Ok(t);
                }
                self.env.auto_global(name);
                Ok(Operand::Cv(self.var_read(name, line)))
            }
            ExprKind::VarVar(inner) => {
                let n = self.compile_expr(inner)?;
                Ok(self.emit_tmp(Opcode::FetchR, n, Operand::Unused))
            }
            ExprKind::Dim(_, None) => err("Cannot use [] for reading", line),
            ExprKind::Dim(..)
            | ExprKind::Prop(..)
            | ExprKind::NullsafeProp(..)
            | ExprKind::StaticProp(..) => self.compile_chain_read(e, false),
            ExprKind::ClassConst(class, name) => {
                self.compile_chain_root(e, |c| c.compile_class_const(class, name, line))
            }
            ExprKind::Call(callee, args) => {
                self.compile_chain_root(e, |c| c.compile_call(callee, args.as_deref(), line))
            }
            ExprKind::MethodCall(..) | ExprKind::NullsafeMethodCall(..) => {
                self.compile_chain_read(e, false)
            }
            ExprKind::StaticCall(class, name, args) => self.compile_chain_root(e, |c| {
                c.compile_static_call(class, name, args.as_deref(), line)
            }),
            ExprKind::New(class, args) => self.compile_new(class, args.as_deref(), line),
            ExprKind::NewAnon(decl, args) => {
                let class_op = self.compile_anon_class(decl)?;
                self.compile_new_with_class(class_op, 0, args.as_deref(), line)
            }
            ExprKind::Name(n) => {
                // a bare name in expression position is a constant
                self.compile_const(n, line)
            }
            ExprKind::Assign(target, value) => self.compile_assign(target, value, line, discard),
            ExprKind::AssignRef(target, source) => self.compile_assign_ref(target, source, line),
            ExprKind::AssignOp(op, target, value) => {
                self.compile_compound_assign(*op, target, value, line)
            }
            ExprKind::AssignCoalesce(target, value) => {
                self.compile_assign_coalesce(target, value, line)
            }
            ExprKind::Binary(op, a, b) => self.compile_binary(*op, a, b),
            ExprKind::Unary(op, a) => self.compile_unary(*op, a),
            ExprKind::And(a, b) | ExprKind::Or(a, b) => {
                let is_and = matches!(e.kind, ExprKind::And(..));
                // `compile_short_circuiting`: a constant left operand
                // that decides the result emits no code for the right side
                // (the ast is still built, so classes declared there exist
                // only if the right side is compiled)
                if let Some(v) = Self::literal_value(a) {
                    let t = crate::vm::ops::truthy(&v);
                    if is_and && !t {
                        return Ok(self.lit(Zval::Bool(t)));
                    }
                    if !is_and && t {
                        return Ok(self.lit(Zval::Bool(t)));
                    }
                    let rv = self.compile_expr(b)?;
                    return Ok(self.emit_tmp(Opcode::Bool, rv, Operand::Unused));
                }
                let l = self.compile_expr(a)?;
                let r = self.new_tmp();
                let j = self.emit(
                    if is_and {
                        Opcode::JmpZEx
                    } else {
                        Opcode::JmpNzEx
                    },
                    l,
                    Operand::Unused,
                    r,
                );
                let rv = self.compile_expr(b)?;
                self.emit(Opcode::Bool, rv, Operand::Unused, r);
                self.patch_to_here(j);
                Ok(r)
            }
            ExprKind::Coalesce(a, b) => {
                let l = self.compile_var_is(a)?;
                let r = self.new_tmp();
                let j = self.emit(Opcode::Coalesce, l, Operand::Unused, r);
                let rv = self.compile_expr(b)?;
                self.emit(Opcode::QmAssign, rv, Operand::Unused, r);
                self.patch_to_here(j);
                Ok(r)
            }
            ExprKind::Conditional(cond, then, els) => {
                // `compile_conditional`: a nested ternary on the left
                // needs parentheses. PHP keeps this as a flag on the inner
                // conditional; we keep a Parenthesized node instead.
                if let ExprKind::Conditional(_, imid, _) = &cond.kind {
                    match (imid.is_some(), then.is_some()) {
                        (true, true) => {
                            return err(
                                "Unparenthesized `a ? b : c ? d : e` is not supported. Use either `(a ? b : c) ? d : e` or `a ? b : (c ? d : e)`",
                                line,
                            );
                        }
                        (true, false) => {
                            return err(
                                "Unparenthesized `a ? b : c ?: d` is not supported. Use either `(a ? b : c) ?: d` or `a ? b : (c ?: d)`",
                                line,
                            );
                        }
                        // `a ?: b ?: c` is harmless: both spellings agree
                        (false, false) => {}
                        (false, true) => {
                            return err(
                                "Unparenthesized `a ?: b ? c : d` is not supported. Use either `(a ?: b) ? c : d` or `a ?: (b ? c : d)`",
                                line,
                            );
                        }
                    }
                }
                let c = self.compile_expr(cond)?;
                let r = self.new_tmp();
                match then {
                    None => {
                        let j = self.emit(Opcode::JmpSet, c, Operand::Unused, r);
                        let ev = self.compile_expr(els)?;
                        self.emit(Opcode::QmAssign, ev, Operand::Unused, r);
                        self.patch_to_here(j);
                    }
                    Some(t) => {
                        let jz = self.emit_jmp(Opcode::JmpZ, c);
                        let tv = self.compile_expr(t)?;
                        self.emit(Opcode::QmAssign, tv, Operand::Unused, r);
                        let jend = self.emit_jmp(Opcode::Jmp, Operand::Unused);
                        self.patch_to_here(jz);
                        let ev = self.compile_expr(els)?;
                        self.emit(Opcode::QmAssign, ev, Operand::Unused, r);
                        self.patch_to_here(jend);
                    }
                }
                Ok(r)
            }
            ExprKind::Pipe(a, b) => self.compile_pipe(a, b, line),
            ExprKind::PreInc(t) => self.compile_incdec(t, INC_PRE, line),
            ExprKind::PreDec(t) => self.compile_incdec(t, DEC_PRE, line),
            ExprKind::PostInc(t) => self.compile_incdec(t, INC_POST, line),
            ExprKind::PostDec(t) => self.compile_incdec(t, DEC_POST, line),
            ExprKind::Cast(kind, a) => {
                // `compile_cast`: the old spelling still casts, with a
                // deprecation naming both forms
                let kind = match *kind {
                    CastKind::NonCanonical(c) => {
                        let (written, canonical, resolved) = match c {
                            CanonCast::Int => ("(integer)", "int", CastKind::Int),
                            CanonCast::Float => ("(double)", "float", CastKind::Float),
                            CanonCast::String => ("(binary)", "string", CastKind::String),
                            CanonCast::Bool => ("(boolean)", "bool", CastKind::Bool),
                        };
                        self.compile_warning(
                            crate::vm::E::DEPRECATED,
                            format!(
                                "Non-canonical cast {written} is deprecated, use the ({canonical}) cast instead"
                            ),
                            line,
                        );
                        resolved
                    }
                    k => k,
                };
                let ext = match kind {
                    CastKind::Int => CAST_LONG,
                    CastKind::Float => CAST_DOUBLE,
                    CastKind::String => CAST_STRING,
                    CastKind::Array => CAST_ARRAY,
                    CastKind::Object => CAST_OBJECT,
                    CastKind::Bool => CAST_BOOL,
                    CastKind::NonCanonical(_) => unreachable!(),
                    CastKind::Null => return err("The (unset) cast is no longer supported", line),
                };
                let v = self.compile_expr(a)?;
                let t = self.new_tmp();
                self.emit_ext(
                    if ext == CAST_BOOL {
                        Opcode::Bool
                    } else {
                        Opcode::Cast
                    },
                    v,
                    Operand::Unused,
                    t,
                    ext,
                );
                Ok(t)
            }
            ExprKind::VoidCast(a) => {
                if !discard {
                    return err("(void) can only be used as a standalone statement", line);
                }
                // the inner expression keeps its result (RETURN_VALUE_USED), so
                // a #[\NoDiscard] call is not reported; the value is freed by an
                // explicit FREE carrying FREE_VOID_CAST
                // (compile.c:5771)
                let v = self.compile_expr(a)?;
                if matches!(v, Operand::Tmp(_) | Operand::Path) {
                    self.emit_ext(Opcode::Free, v, Operand::Unused, Operand::Unused, 4);
                } else {
                    self.free_result(v);
                }
                Ok(Operand::Unused)
            }
            ExprKind::Silence(a) => {
                let t = self.emit_tmp(Opcode::BeginSilence, Operand::Unused, Operand::Unused);
                // For @$var PHP forces a FETCH so the CV read happens inside
                // the silenced section (compile_silence).
                // `compile_silence` looks through parentheses: `@($x)`
                // takes the same FETCH path as `@$x`
                let inner = match &a.kind {
                    ExprKind::Parenthesized(i) => i.as_ref(),
                    _ => a,
                };
                let v = match &inner.kind {
                    ExprKind::Var(n) if n != b"this" && n != b"GLOBALS" && n != b"_SESSION" => {
                        self.var_read(n, a.line);
                        let lit = self.lit_str(n);
                        self.emit_tmp(Opcode::FetchR, lit, Operand::Unused)
                    }
                    _ => self.compile_expr_ex(inner, discard)?,
                };
                self.emit(Opcode::EndSilence, t, Operand::Unused, Operand::Unused);
                Ok(v)
            }
            ExprKind::Instanceof(a, class) => {
                let v = self.compile_expr(a)?;
                if let Operand::Const(_) = v {
                    // compile_instanceof: a constant operand is false
                    return Ok(self.lit(Zval::Bool(false)));
                }
                let (c, ext) = self.compile_class_ref(class)?;
                let t = self.new_tmp();
                self.emit_ext(Opcode::InstanceOf, v, c, t, ext);
                Ok(t)
            }
            ExprKind::Clone(a) => {
                let v = self.compile_expr(a)?;
                Ok(self.emit_tmp(Opcode::Clone, v, Operand::Unused))
            }
            ExprKind::CloneWith(args) => {
                // `clone($obj, [...])` is a call to the clone() function
                let name = self.lit_str(b"clone");
                self.emit(
                    Opcode::InitFcallByName,
                    Operand::Unused,
                    name,
                    Operand::Unused,
                );
                self.compile_args(args)?;
                Ok(self.emit_tmp(Opcode::DoFcall, Operand::Unused, Operand::Unused))
            }
            ExprKind::Print(a) => {
                let v = self.compile_expr(a)?;
                self.emit(Opcode::Echo, v, Operand::Unused, Operand::Unused);
                Ok(self.lit(Zval::Long(1)))
            }
            ExprKind::Exit(a) => {
                let v = match a {
                    Some(a) => self.compile_expr(a)?,
                    None => Operand::Unused,
                };
                self.emit(Opcode::Exit, v, Operand::Unused, Operand::Unused);
                Ok(self.lit(Zval::Null))
            }
            ExprKind::Throw(a) => {
                let v = self.compile_expr(a)?;
                self.emit(Opcode::Throw, v, Operand::Unused, Operand::Unused);
                Ok(self.lit(Zval::Null))
            }
            ExprKind::Isset(vars) => {
                // Every isset test already produces a boolean. On a short
                // circuit, write false directly to the last test's result.
                // Its nullsafe edges also target that same temporary.
                let (last, prefix) = vars.split_last().expect("isset requires an operand");
                let mut jumps = Vec::with_capacity(prefix.len());
                for v in prefix {
                    let test = self.compile_isset_or_empty(v, false)?;
                    jumps.push(self.emit_jmp(Opcode::JmpZEx, test));
                }
                let result = self.compile_isset_or_empty(last, false)?;
                for j in jumps {
                    self.cur().ops[j].result = result;
                    self.patch_to_here(j);
                }
                Ok(result)
            }
            ExprKind::Empty(a) => self.compile_isset_or_empty(a, true),
            ExprKind::Include(kind, a) => {
                let v = self.compile_expr(a)?;
                let ext = match kind {
                    IncludeKind::Include => 1,
                    IncludeKind::IncludeOnce => 2,
                    IncludeKind::Require => 3,
                    IncludeKind::RequireOnce => 4,
                    IncludeKind::Eval => 5,
                };
                let t = self.new_tmp();
                self.emit_ext(Opcode::IncludeOrEval, v, Operand::Unused, t, ext);
                Ok(t)
            }
            ExprKind::Yield(value, key) => {
                self.compile_yield(value.as_deref(), key.as_deref(), line)
            }
            ExprKind::YieldFrom(a) => {
                self.check_yield_allowed(line)?;
                // compile_yield_from (compile.c): the delegate's
                // values would have to be forwarded by reference
                if self.cur().returns_ref {
                    return err(
                        "Cannot use \"yield from\" inside a by-reference generator",
                        line,
                    );
                }
                let v = self.compile_expr(a)?;
                // `emit_op` stores `CG(lineno)` as it stands after
                // the operand, not the `yield from` keyword. A multi-line
                // `new class` leaves the line of `new`.
                Ok(self.emit_tmp(Opcode::YieldFrom, v, Operand::Unused))
            }
            ExprKind::Match(subject, arms) => self.compile_match(subject, arms, line),
            ExprKind::Closure(c) => self.compile_closure_expr(c, line),
            ExprKind::ArrowFn(a) => self.compile_arrow_fn(a, line),
            ExprKind::Parenthesized(a) => self.compile_expr_ex(a, discard),
        }
    }

    // ---- literals / strings / arrays ---------------------------------------------

    fn compile_encaps(&mut self, parts: &[EncapsPart], line: u32) -> CResult<Operand> {
        let r = self.new_tmp();
        let mut first = true;
        for p in parts {
            let v = match p {
                EncapsPart::Lit(l) => {
                    if l.is_empty() {
                        continue;
                    }
                    self.lit_str(l)
                }
                EncapsPart::Expr(e) => self.compile_expr(e)?,
                EncapsPart::DollarCurly(e, var_var) => {
                    // compile_encaps_list warns only for the AST shapes
                    // the grammar produces for `${...}`
                    let msg = if *var_var {
                        Some(
                            "Using ${expr} (variable variables) in strings is deprecated, use {${expr}} instead",
                        )
                    } else {
                        matches!(e.kind, ExprKind::Var(_) | ExprKind::Dim(..))
                            .then_some("Using ${var} in strings is deprecated, use {$var} instead")
                    };
                    if let Some(m) = msg {
                        // `compile_expr_inner` does not move `CG(lineno)`
                        // onto the `${` child, so the warning stays on the
                        // enclosing string (the heredoc body, not the inner expr).
                        self.compile_warning(crate::vm::errors::E::DEPRECATED, m, line);
                    }
                    self.compile_expr(e)?
                }
            };
            if first {
                self.emit(Opcode::RopeInit, v, Operand::Unused, r);
                first = false;
            } else {
                self.emit(Opcode::RopeAdd, r, v, r);
            }
        }
        if first {
            return Ok(self.lit_str(b""));
        }
        Ok(r)
    }

    /// Try to build a constant array at compile time.
    /// `try_ct_eval_class_name`: a plain `Name::class` folds to its
    /// resolved class-name string, like php-src, so `[A::class, 'm']` is a
    /// compile-time (immutable) array literal and not a GC-counted runtime one.
    /// self/parent/static stay runtime (`compile_class_name_fetch`).
    fn ct_eval_class_name(&self, e: &Expr) -> Option<Zval> {
        let ExprKind::ClassConst(class, MemberName::Ident(n)) = &e.kind else {
            return None;
        };
        if !n.eq_ignore_ascii_case(b"class") {
            return None;
        }
        let class = Self::unparen(class);
        let ExprKind::Name(name) = &class.kind else {
            return None;
        };
        let lc = name.text.to_ascii_lowercase();
        if name.kind == NameKind::Unqualified
            && !name.text.contains(&b'\\')
            && matches!(lc.as_slice(), b"self" | b"parent" | b"static")
        {
            return None;
        }
        self.resolve_class_ref(name, e.line).ok().map(Zval::Str)
    }

    /// A constant array element: the plain-literal fold, plus `::class`.
    fn const_array_elem(&self, e: &Expr) -> Option<Zval> {
        Self::literal_value(e).or_else(|| self.ct_eval_class_name(e))
    }

    fn const_array(&mut self, items: &[Option<ArrayItem>]) -> CResult<Option<ZArray>> {
        let mut a = ZArray::for_literal(items.len());
        for it in items {
            let Some(it) = it.as_ref() else {
                return Ok(None);
            };
            if it.by_ref {
                return Ok(None);
            }
            if it.unpack {
                // `try_ct_eval_array`: an unpacked constant array is
                // merged here; any other constant type is a compile error
                let Some(v) = Self::literal_value(&it.value) else {
                    return Ok(None);
                };
                let Zval::Arr(src) = v else {
                    return err(
                        format!(
                            "Only arrays and Traversables can be unpacked, {} given",
                            v.value_name()
                        ),
                        it.value.line,
                    );
                };
                for (k, v) in src.iter() {
                    if k.is_int() {
                        a.push(v.clone());
                    } else {
                        a.set(k.clone(), v.clone());
                    }
                }
                continue;
            }
            // array elements of a literal are interned strings, like the
            // literal strings in the op array
            let Some(v) = self.const_array_elem(&it.value) else {
                return Ok(None);
            };
            let v = Self::intern_elem(v);
            match &it.key {
                None => {
                    a.push(v);
                }
                Some(k) => {
                    let Some(kv) = self.const_array_elem(k) else {
                        return Ok(None);
                    };
                    let key = match kv {
                        Zval::Long(l) => Key::Int(l),
                        Zval::Str(s) => Key::from_zstr(&s),
                        Zval::Bool(b) => Key::Int(b as i64),
                        // ADD_ARRAY_ELEMENT reports the null offset at
                        // run time, so such a literal must not be folded
                        Zval::Null => return Ok(None),
                        Zval::Double(d)
                            if d.is_finite() && d.fract() == 0.0 && d.abs() < 9.2e18 =>
                        {
                            Key::Int(d as i64)
                        }
                        _ => return Ok(None),
                    };
                    a.set(key, v);
                }
            }
        }
        Ok(Some(a))
    }

    /// Strings stored in a literal array are not in the op array's literal
    /// table: only the empty string and single characters are interned
    /// (empty_string / ZSTR_CHAR), the rest are ordinary strings.
    fn intern_elem(v: Zval) -> Zval {
        match v {
            Zval::Str(s) if s.len() <= 1 => Zval::Str(ZStr::interned(s.rc())),
            v => v,
        }
    }

    /// Literal value of a constant-foldable expression.
    pub(crate) fn literal_value(e: &Expr) -> Option<Zval> {
        Self::literal_value_in(e, None)
    }

    /// Only declaration arrays opt into folding path-dependent strings. Other
    /// callers use literal_value to make syntactic decisions about operands.
    pub(super) fn literal_value_in(e: &Expr, filename: Option<&[u8]>) -> Option<Zval> {
        match &e.kind {
            ExprKind::Int(i) => Some(Zval::Long(*i)),
            ExprKind::Float(f) => Some(Zval::Double(*f)),
            ExprKind::Str(s) => Some(Zval::Str(ZStr::from_slice(s))),
            ExprKind::Const(n) if n.kind != NameKind::Relative && !n.text.contains(&b'\\') => {
                match n.text.to_ascii_lowercase().as_slice() {
                    b"true" => Some(Zval::Bool(true)),
                    b"false" => Some(Zval::Bool(false)),
                    b"null" => Some(Zval::Null),
                    _ => None,
                }
            }
            ExprKind::Unary(UnaryOp::Minus, a) => match &a.kind {
                ExprKind::Int(i) => Some(Zval::Long(i.wrapping_neg())),
                ExprKind::Float(f) => Some(Zval::Double(-f)),
                _ => None,
            },
            ExprKind::Unary(UnaryOp::Plus, a) => match &a.kind {
                ExprKind::Int(i) => Some(Zval::Long(*i)),
                ExprKind::Float(f) => Some(Zval::Double(*f)),
                _ => None,
            },
            ExprKind::Array(ArraySyntax::Short | ArraySyntax::Long, items) => {
                let mut a = ZArray::for_literal(items.len());
                for it in items {
                    let it = it.as_ref()?;
                    if it.by_ref || it.unpack {
                        return None;
                    }
                    let v = Self::intern_elem(Self::literal_value_in(&it.value, filename)?);
                    match &it.key {
                        None => {
                            a.push(v)?;
                        }
                        Some(k) => {
                            let key = match Self::literal_value_in(k, filename)? {
                                Zval::Long(l) => Key::Int(l),
                                Zval::Str(s) => Key::from_zstr(&s),
                                Zval::Bool(b) => Key::Int(b as i64),
                                Zval::Null if filename.is_none() => Key::Str(ZStr::empty()),
                                _ => return None,
                            };
                            a.set(key, v);
                        }
                    }
                }
                Some(Zval::arr(a))
            }
            ExprKind::Binary(BinOp::Concat, ..) => {
                let mut bytes = Vec::new();
                append_literal_string(e, filename?, &mut bytes)?;
                Some(Zval::Str(ZStr::new(bytes)))
            }
            ExprKind::Parenthesized(a) => Self::literal_value_in(a, filename),
            _ => None,
        }
    }

    /// An `AST_ARRAY_ELEM` node's line: its first child, the key when
    /// there is one.
    pub(crate) fn array_item_line(it: &ArrayItem) -> u32 {
        it.key.as_ref().map_or(it.value.line, |k| k.line)
    }

    fn compile_array(&mut self, items: &[Option<ArrayItem>], line: u32) -> CResult<Operand> {
        if let Some(pos) = items.iter().position(|i| i.is_none()) {
            // `try_ct_eval_array`: report at the line of the last
            // non-empty element
            let ln = items[..pos]
                .iter()
                .rev()
                .flatten()
                .next()
                .map_or(line, Self::array_item_line);
            return err("Cannot use empty array elements in arrays", ln);
        }
        if let Some(a) = self.const_array(items)? {
            return Ok(self.lit(Zval::arr(a)));
        }
        let r = self.new_tmp();
        let mut init = None;
        for it in items.iter().flatten() {
            if it.unpack {
                if init.is_none() {
                    init = Some(self.emit(Opcode::InitArray, Operand::Unused, Operand::Unused, r));
                }
                let v = self.compile_expr(&it.value)?;
                self.emit(Opcode::AddArrayUnpack, v, Operand::Unused, r);
                continue;
            }
            let key = match &it.key {
                Some(k) => self.compile_expr(k)?,
                None => Operand::Unused,
            };
            let val = if it.by_ref {
                if !Self::is_variable(&it.value) && !Self::is_call(&it.value) {
                    return err(
                        "Cannot assign reference to non referenceable value",
                        it.value.line,
                    );
                }
                self.compile_fetch_ref(&it.value)?
            } else {
                self.compile_expr(&it.value)?
            };
            let code = if init.is_none() {
                init = Some(self.next_op());
                Opcode::InitArray
            } else {
                Opcode::AddArrayElement
            };
            // Smaller literals already start with the minimum table size.
            let size = if code == Opcode::InitArray && items.len() > 8 {
                (items.len() as u32) << 1
            } else {
                0
            };
            self.emit_ext(code, val, key, r, size | it.by_ref as u32);
        }
        // INIT_ARRAY.jmp is the exclusive end of construction. On an
        // exception, release the unfinished table before entering a handler
        // or retiring the frame's locals. Even the first key can throw.
        if let Some(start) = init {
            self.patch_to_here(start);
        }
        Ok(r)
    }

    fn compile_const(&mut self, name: &php_ast::Name, line: u32) -> CResult<Operand> {
        if name.kind != NameKind::Relative && !name.text.contains(&b'\\') {
            match name.text.to_ascii_lowercase().as_slice() {
                b"true" => return Ok(self.lit(Zval::Bool(true))),
                b"false" => return Ok(self.lit(Zval::Bool(false))),
                b"null" => return Ok(self.lit(Zval::Null)),
                _ => {}
            }
        }
        if name.text.eq_ignore_ascii_case(b"__COMPILER_HALT_OFFSET__")
            && name.kind != NameKind::Relative
            && let Some(off) = self.halt_offset
        {
            return Ok(self.lit(Zval::Long(off as i64)));
        }
        let _ = line;
        let (primary, fallback) = self.resolve_const_name(name);
        // try_ct_eval_const: a constant that already exists is inlined as
        // a CONST operand (its namespaced name only; the global fallback stays
        // a runtime lookup).
        if let Some(v) = self.env.ct_eval_const(&primary) {
            // new_interned_string_request copies a shared string before
            // interning it. A literal must not add an owner to a dynamic
            // constant that remains visible through constant().
            if let Zval::Str(s) = &v
                && !s.is_interned()
            {
                return Ok(self.lit_str(s));
            }
            return Ok(self.lit(v));
        }
        let p = self.lit(Zval::Str(primary));
        let f = match fallback {
            Some(f) => self.lit(Zval::Str(f)),
            None => Operand::Unused,
        };
        Ok(self.emit_tmp(Opcode::FetchConstant, p, f))
    }

    fn compile_magic(&mut self, m: MagicConst, line: u32) -> CResult<Operand> {
        let v: Zval = match m {
            MagicConst::Line => Zval::Long(line as i64),
            MagicConst::File => Zval::Str(self.filename.clone()),
            MagicConst::Dir => {
                let f = self.filename.as_bytes();
                let d = match source_directory(f) {
                    Some(dir) => dir.to_vec(),
                    // try_ct_eval_magic_const: dirname "." becomes getcwd()
                    None => std::env::current_dir()
                        .map(|d| d.to_string_lossy().into_owned().into_bytes())
                        .unwrap_or_else(|_| b".".to_vec()),
                };
                Zval::Str(ZStr::new(d))
            }
            MagicConst::Namespace => Zval::Str(self.ns.clone().unwrap_or_default()),
            MagicConst::Class => {
                if let Some(c) = self.class_ctx.last() {
                    if c.is_trait {
                        // resolved at runtime to the using class
                        let t = self.new_tmp();
                        self.emit_ext(
                            Opcode::FetchClassName,
                            Operand::Unused,
                            Operand::Unused,
                            t,
                            fetch_class::SELF,
                        );
                        return Ok(t);
                    }
                    Zval::Str(c.name.clone())
                } else {
                    Zval::empty_str()
                }
            }
            MagicConst::Trait => match self.class_ctx.last() {
                Some(c) if c.is_trait => Zval::Str(c.name.clone()),
                _ => Zval::empty_str(),
            },
            MagicConst::Function => {
                let f = self.fns.last().unwrap();
                match f.kind {
                    FnKind::Main => Zval::empty_str(),
                    _ => Zval::Str(f.fn_name.clone()),
                }
            }
            MagicConst::Method => {
                let f = self.fns.last().unwrap();
                match f.kind {
                    FnKind::Main => Zval::empty_str(),
                    // a class constant compiled from inside a function is not
                    // "in" that function (compile.c T_METHOD_C)
                    FnKind::Function if self.class_ctx.last().is_some() => Zval::empty_str(),
                    FnKind::Method => {
                        let cname = self
                            .class_ctx
                            .last()
                            .map(|c| c.name.to_vec())
                            .unwrap_or_default();
                        let mut v = cname;
                        v.extend_from_slice(b"::");
                        v.extend_from_slice(&f.fn_name);
                        Zval::Str(ZStr::new(v))
                    }
                    _ => Zval::Str(f.fn_name.clone()),
                }
            }
            MagicConst::Property => match &self.cur_hook_prop {
                Some(p) => Zval::Str(p.clone()),
                None => Zval::empty_str(),
            },
        };
        Ok(self.lit(v))
    }

    // ---- operators -------------------------------------------------------------------

    fn compile_binary(&mut self, op: BinOp, a: &Expr, b: &Expr) -> CResult<Operand> {
        // fold string concatenation of literals
        let l = self.compile_expr(a)?;
        let r = self.compile_expr(b)?;
        // `compile_binary_op` folds two constant operands; the result is
        // then IS_CONST, which `compile_class_name` rejects
        if let (Operand::Const(li), Operand::Const(ri)) = (l, r) {
            let va = self.cur().literals[li as usize].clone();
            let vb = self.cur().literals[ri as usize].clone();
            if let Some(v) = ct_eval_binary(op, &va, &vb) {
                return Ok(self.lit(v));
            }
        }
        let code = binop_code(op);
        let t = self.new_tmp();
        match op {
            BinOp::Greater | BinOp::GreaterOrEqual => {
                self.emit(code, r, l, t);
            }
            // compile_binary_op: a constant array operand of `.` gets a
            // CAST to string emitted before the CONCAT, so its "Array to string
            // conversion" warning (and any Error it raises) comes first
            BinOp::Concat => {
                let l = self.concat_cast_const(l);
                let r = self.concat_cast_const(r);
                self.emit(code, l, r, t);
            }
            // VM `COMMUTATIVE`: vm_set_opcode_handler swaps the
            // operands of a commutative op when op1's kind sorts before op2's
            // (UNUSED < CONST < TMP < VAR < CV), so "array * stdClass"
            // reports stdClass first
            _ if matches!(
                op,
                BinOp::Mul
                    | BinOp::BitAnd
                    | BinOp::BitOr
                    | BinOp::BitXor
                    | BinOp::BoolXor
                    | BinOp::Identical
                    | BinOp::NotIdentical
                    | BinOp::Equal
                    | BinOp::NotEqual
            ) && commutative_swap(Self::bin_kind(a, l), Self::bin_kind(b, r)) =>
            {
                self.emit(code, r, l, t);
            }
            _ => {
                self.emit(code, l, r, t);
            }
        }
        Ok(t)
    }

    /// A constant array operand of `.` is cast to string at compile time.
    fn concat_cast_const(&mut self, o: Operand) -> Operand {
        let Operand::Const(i) = o else { return o };
        if matches!(self.cur().literals.get(i as usize), Some(Zval::Arr(_))) {
            let t = self.new_tmp();
            self.emit_ext(Opcode::Cast, o, Operand::Unused, t, CAST_STRING);
            return t;
        }
        o
    }

    /// Operand kind for the commutative swap: 0 UNUSED, 1 CONST, 2 TMP,
    /// 4 VAR, 8 CV.
    fn bin_kind(e: &Expr, o: Operand) -> u8 {
        // `new`/`include`/`shell_exec` compile to an IS_VAR operand even
        // though the VM models them as TMPs
        if Self::is_tmp_var(Self::unparen(e)) {
            return 4;
        }
        match o {
            Operand::Unused => 0,
            Operand::Const(_) => 1,
            Operand::Tmp(_) => 2,
            Operand::Path => 4,
            Operand::Cv(_) => 8,
        }
    }

    fn compile_unary(&mut self, op: UnaryOp, a: &Expr) -> CResult<Operand> {
        match op {
            UnaryOp::Minus | UnaryOp::Plus => {
                if let Some(v) = Self::literal_value(&Expr {
                    kind: ExprKind::Unary(op, Box::new(a.clone())),
                    line: a.line,
                    span: a.span,
                }) {
                    return Ok(self.lit(v));
                }
                let v = self.compile_expr(a)?;
                let m = self.lit(Zval::Long(if op == UnaryOp::Minus { -1 } else { 1 }));
                Ok(self.emit_tmp(Opcode::Mul, v, m))
            }
            UnaryOp::BoolNot => {
                let v = self.compile_expr(a)?;
                Ok(self.emit_tmp(Opcode::BoolNot, v, Operand::Unused))
            }
            UnaryOp::BitNot => {
                let v = self.compile_expr(a)?;
                Ok(self.emit_tmp(Opcode::BwNot, v, Operand::Unused))
            }
        }
    }

    fn compile_pipe(&mut self, a: &Expr, b: &Expr, line: u32) -> CResult<Operand> {
        // `compile_pipe`: a bare arrow function on the right needs
        // parentheses to show where the pipeline ends
        if matches!(b.kind, ExprKind::ArrowFn(_)) {
            return err(
                "Arrow functions on the right hand side of |> must be parenthesized",
                line,
            );
        }
        let arg = self.compile_expr(a)?;
        // keep the operand in a TMP so it survives the callee evaluation
        let arg = match arg {
            Operand::Cv(_) => {
                let t = self.new_tmp();
                self.emit(Opcode::QmAssign, arg, Operand::Unused, t);
                t
            }
            o => o,
        };
        let b = Self::unparen(b);
        match &b.kind {
            ExprKind::Call(callee, None) => {
                self.compile_call_init(callee, line)?;
            }
            ExprKind::MethodCall(obj, name, None) => {
                let o = if Self::is_this(obj) {
                    Operand::Unused
                } else {
                    self.compile_expr(obj)?
                };
                let n = self.compile_member_name(name)?;
                self.emit(Opcode::InitMethodCall, o, n, Operand::Unused);
            }
            ExprKind::StaticCall(class, name, None) => {
                let (c, ext) = self.compile_class_ref(class)?;
                let n = self.compile_member_name(name)?;
                self.emit_ext(Opcode::InitStaticMethodCall, c, n, Operand::Unused, ext);
            }
            _ => {
                let f = self.compile_expr(b)?;
                self.emit(Opcode::InitDynamicCall, Operand::Unused, f, Operand::Unused);
            }
        }
        self.emit_ext(
            Opcode::SendVal,
            arg,
            Operand::Unused,
            Operand::Unused,
            1 | SEND_VAL_EX,
        );
        Ok(self.emit_tmp(Opcode::DoFcall, Operand::Unused, Operand::Unused))
    }

    // ---- variable fetches (R / IS) and nullsafe chains -------------------------------

    /// Is `e` part of a short-circuitable chain?
    fn is_chain(e: &Expr) -> bool {
        matches!(
            &e.kind,
            ExprKind::Dim(..)
                | ExprKind::Prop(..)
                | ExprKind::NullsafeProp(..)
                | ExprKind::StaticProp(..)
                | ExprKind::MethodCall(..)
                | ExprKind::NullsafeMethodCall(..)
                | ExprKind::Call(..)
                | ExprKind::StaticCall(..)
        )
    }

    /// Run `f` as the root of a nullsafe chain: JmpNull ops recorded while
    /// compiling the chain are patched to jump past it with `result` = null.
    fn compile_chain_root(
        &mut self,
        _e: &Expr,
        f: impl FnOnce(&mut Self) -> CResult<Operand>,
    ) -> CResult<Operand> {
        // only the base of a chain is "inside" it; arguments, indexes etc.
        // compiled by `f` start their own short-circuit scope
        let outer = self.chain_depth == 0;
        let saved = std::mem::replace(&mut self.chain_depth, 0);
        let mark = self.short_circuit.len();
        let r = f(self);
        self.chain_depth = saved;
        let r = r?;
        if outer && self.short_circuit.len() > mark {
            let target = self.next_op() as u32;
            while self.short_circuit.len() > mark {
                let j = self.short_circuit.pop().unwrap();
                let op = &mut self.cur().ops[j];
                op.jmp = target;
                op.result = r;
            }
        }
        Ok(r)
    }

    /// R/IS-mode read of a dim/prop/static-prop/method chain.
    pub(crate) fn compile_chain_read(&mut self, e: &Expr, is: bool) -> CResult<Operand> {
        self.compile_chain_root(e, |c| {
            let mut d = Vec::new();
            let r = c.delayed_read(e, is, &mut d)?;
            c.emit_delayed(d);
            Ok(r)
        })
    }

    pub(crate) fn emit_delayed(&mut self, d: Vec<Op>) {
        let f = self.cur();
        for op in d {
            f.ops.push(op);
        }
    }

    /// Flush the receiver fetches before the guard (compile.c:3160).
    /// A null receiver must skip dynamic member names and later indexes.
    fn emit_nullsafe_guard(&mut self, pending: &mut Vec<Op>, base: Operand, sc: u32, line: u32) {
        self.emit_delayed(std::mem::take(pending));
        let j = self.emit_ext(Opcode::JmpNull, base, Operand::Unused, Operand::Unused, sc);
        self.cur().ops[j].line = line;
        self.short_circuit.push(j);
    }

    fn mk_op(&self, code: Opcode, op1: Operand, op2: Operand, result: Operand, ext: u32) -> Op {
        let mut o = Op::new(code, op1, op2, result, self.line);
        o.ext = ext;
        o
    }

    /// Delayed compile of a read: sub-expressions (indexes, names, calls)
    /// are emitted now; the fetch ops are appended to `d`.
    fn delayed_read(&mut self, e: &Expr, is: bool, d: &mut Vec<Op>) -> CResult<Operand> {
        let line = e.line;
        match &e.kind {
            ExprKind::Dim(base, idx) => {
                if Self::is_globals_var(base)
                    && let Some(idx) = idx
                {
                    let n = self.compile_expr(idx)?;
                    let t = self.new_tmp();
                    d.push(self.mk_op(
                        if is { Opcode::FetchIs } else { Opcode::FetchR },
                        n,
                        Operand::Unused,
                        t,
                        FETCH_GLOBAL,
                    ));
                    return Ok(t);
                }
                let Some(idx) = idx else {
                    return err("Cannot use [] for reading", line);
                };
                let b = self.delayed_read(base, is, d)?;
                let i = self.compile_expr(idx)?;
                let t = self.new_tmp();
                let mut op = self.mk_op(
                    if is {
                        Opcode::FetchDimIs
                    } else {
                        Opcode::FetchDimR
                    },
                    b,
                    i,
                    t,
                    0,
                );
                op.line = line;
                d.push(op);
                Ok(t)
            }
            ExprKind::Prop(base, name) | ExprKind::NullsafeProp(base, name) => {
                let nullsafe = matches!(e.kind, ExprKind::NullsafeProp(..));
                let b = if Self::is_this(base) {
                    Operand::Unused
                } else {
                    self.delayed_read(base, is, d)?
                };
                if nullsafe {
                    let sc = if is { SC_BP_VAR_IS } else { SC_EXPR };
                    self.emit_nullsafe_guard(d, b, sc, line);
                }
                let n = self.compile_member_name(name)?;
                let t = self.new_tmp();
                let mut op = self.mk_op(
                    if is {
                        Opcode::FetchObjIs
                    } else {
                        Opcode::FetchObjR
                    },
                    b,
                    n,
                    t,
                    0,
                );
                op.line = line;
                d.push(op);
                Ok(t)
            }
            ExprKind::StaticProp(class, name) => {
                // `null?->foo()::$bar` is one chain: the JMP_NULL covers the
                // static fetch, not only the method call
                let (c, ext) = self.compile_class_ref_in_chain(class)?;
                let n = self.compile_static_prop_name(name)?;
                let t = self.new_tmp();
                d.push(self.mk_op(
                    if is {
                        Opcode::FetchStaticPropIs
                    } else {
                        Opcode::FetchStaticPropR
                    },
                    c,
                    n,
                    t,
                    ext,
                ));
                Ok(t)
            }
            ExprKind::MethodCall(obj, name, args)
            | ExprKind::NullsafeMethodCall(obj, name, args) => {
                // `??=` memoizes the call (`compile_var` on a method
                // call). The write path then reuses that value.
                let ptr = e as *const Expr;
                if self.memo.as_ref().is_some_and(|m| !m.compile)
                    && let Some(&(_, o)) = self
                        .memo
                        .as_ref()
                        .unwrap()
                        .map
                        .iter()
                        .find(|(q, _)| *q == ptr)
                {
                    return Ok(o);
                }
                let recording = self.memo.as_ref().is_some_and(|m| m.compile);
                // `compile_method_call`: a short-circuiting chain makes
                // the callable conversion fatal
                if args.is_none()
                    && (matches!(e.kind, ExprKind::NullsafeMethodCall(..))
                        || Self::contains_nullsafe(obj))
                {
                    return err(
                        "Cannot combine nullsafe operator with Closure creation",
                        line,
                    );
                }
                // nested calls compile with memoization off, matching
                // `compile_memoized_expr`
                let saved_memo = if recording { self.memo.take() } else { None };
                let compiled = (|| {
                    let nullsafe = matches!(e.kind, ExprKind::NullsafeMethodCall(..));
                    let o = if Self::is_this(obj) {
                        Operand::Unused
                    } else {
                        self.delayed_read(obj, false, d)?
                    };
                    if nullsafe {
                        let sc = if is { SC_BP_VAR_IS } else { SC_EXPR };
                        self.emit_nullsafe_guard(d, o, sc, line);
                    } else {
                        self.emit_delayed(std::mem::take(d));
                    }
                    self.line = line;
                    self.compile_method_call_from(o, name, args.as_deref(), line)
                })();
                if let Some(saved) = saved_memo {
                    self.memo = Some(saved);
                }
                let r = compiled?;
                if recording {
                    let keep = match r {
                        Operand::Tmp(_) => {
                            let k = self.new_tmp();
                            self.emit(Opcode::CopyTmp, r, Operand::Unused, k);
                            k
                        }
                        o => o,
                    };
                    self.memo.as_mut().unwrap().map.push((ptr, keep));
                }
                Ok(r)
            }
            ExprKind::Var(n) if n == b"this" => {
                Ok(self.emit_tmp(Opcode::FetchThis, Operand::Unused, Operand::Unused))
            }
            ExprKind::VarVar(inner) => {
                // isset/empty fetch the named variable without a warning
                let n = self.compile_expr(inner)?;
                let pending = std::mem::take(d);
                self.emit_delayed(pending);
                let code = if is { Opcode::FetchIs } else { Opcode::FetchR };
                Ok(self.emit_tmp(code, n, Operand::Unused))
            }
            ExprKind::Var(n) if n == b"GLOBALS" => self.compile_expr(e),
            ExprKind::Var(n) if n == b"_SESSION" => {
                let lit = self.lit_str(n);
                let t = self.new_tmp();
                d.push(self.mk_op(
                    if is { Opcode::FetchIs } else { Opcode::FetchR },
                    lit,
                    Operand::Unused,
                    t,
                    FETCH_GLOBAL,
                ));
                Ok(t)
            }
            ExprKind::Var(n) => {
                // BP_VAR_IS (isset/??) never warns
                let cv = if is {
                    self.lookup_cv(n)
                } else {
                    self.var_read(n, line)
                };
                Ok(Operand::Cv(cv))
            }
            _ => {
                // not delayable: compile now (calls, literals, ...)
                let pending = std::mem::take(d);
                self.emit_delayed(pending);
                if Self::is_chain(e) {
                    self.chain_depth += 1;
                    let r = self.compile_expr(e);
                    self.chain_depth -= 1;
                    r
                } else {
                    self.compile_expr(e)
                }
            }
        }
    }

    /// `??` left operand: BP_VAR_IS fetch.
    pub(crate) fn compile_var_is(&mut self, e: &Expr) -> CResult<Operand> {
        match &e.kind {
            ExprKind::Var(n) if n == b"_SESSION" => {
                let lit = self.lit_str(n);
                Ok(self.emit_tmp_ext(Opcode::FetchIs, lit, Operand::Unused, FETCH_GLOBAL))
            }
            ExprKind::Var(n) if n != b"this" && n != b"GLOBALS" => {
                Ok(Operand::Cv(self.lookup_cv(n)))
            }
            ExprKind::VarVar(inner) => {
                let n = self.compile_expr(inner)?;
                Ok(self.emit_tmp(Opcode::FetchIs, n, Operand::Unused))
            }
            ExprKind::Dim(..)
            | ExprKind::Prop(..)
            | ExprKind::NullsafeProp(..)
            | ExprKind::StaticProp(..) => self.compile_chain_read(e, true),
            ExprKind::Parenthesized(i) => self.compile_var_is(i),
            _ => self.compile_expr(e),
        }
    }

    pub(crate) fn compile_member_name(&mut self, name: &MemberName) -> CResult<Operand> {
        match name {
            MemberName::Ident(s) => Ok(self.lit_str(s)),
            MemberName::Expr(e) => self.compile_const_prop_name(e),
        }
    }

    /// `compile_method_call` / `compile_static_call`: unlike a
    /// property name, a constant method name is not converted to string.
    fn compile_method_name(&mut self, name: &MemberName, line: u32) -> CResult<Operand> {
        match name {
            MemberName::Ident(s) => Ok(self.lit_str(s)),
            MemberName::Expr(e) => {
                let n = self.compile_expr(e)?;
                if let Operand::Const(i) = n
                    && !matches!(self.cur().literals.get(i as usize), Some(Zval::Str(_)))
                {
                    return err("Method name must be a string", line);
                }
                Ok(n)
            }
        }
    }

    /// A constant property name is converted to string while compiling
    /// (`convert_to_string` on `FETCH_OBJ`'s `IS_CONST` name), so the
    /// "Array to string conversion" warning precedes any runtime output.
    fn compile_const_prop_name(&mut self, e: &Expr) -> CResult<Operand> {
        let Some(v) = Self::literal_value(e) else {
            return self.compile_expr(e);
        };
        let s = self.const_as_prop_name(&v, e.line);
        Ok(self.lit_str(&s))
    }

    fn const_as_prop_name(&mut self, v: &Zval, line: u32) -> Vec<u8> {
        match v {
            Zval::Str(s) => s.as_bytes().to_vec(),
            Zval::Undef | Zval::Null | Zval::Bool(false) => Vec::new(),
            Zval::Bool(true) => b"1".to_vec(),
            Zval::Long(l) => crate::vm::ops::long_to_bytes(*l),
            Zval::Double(d) => {
                if d.is_nan() {
                    self.compile_warning(
                        crate::vm::E::WARNING,
                        "unexpected NAN value was coerced to string",
                        line,
                    );
                }
                crate::vm::fmt::format_double_prec(*d, 14).into_bytes()
            }
            Zval::Arr(_) => {
                self.compile_warning(crate::vm::E::WARNING, "Array to string conversion", line);
                b"Array".to_vec()
            }
            _ => b"Array".to_vec(),
        }
    }

    pub(crate) fn compile_static_prop_name(&mut self, name: &Expr) -> CResult<Operand> {
        match &name.kind {
            ExprKind::Var(n) => Ok(self.lit_str(n)),
            ExprKind::Str(s) => Ok(self.lit_str(s)),
            ExprKind::VarVar(inner) => self.compile_expr(inner),
            _ => self.compile_const_prop_name(name),
        }
    }

    /// Class reference operand + fetch kind ext (`compile_class_ref`).
    /// Class operand of a static fetch that continues the surrounding
    /// nullsafe chain. A nested `compile_chain_root` must not patch the
    /// JMP_NULL until the static fetch itself has been emitted.
    fn compile_class_ref_in_chain(&mut self, class: &Expr) -> CResult<(Operand, u32)> {
        self.chain_depth += 1;
        let r = self.compile_class_ref(class);
        self.chain_depth -= 1;
        r
    }

    pub(crate) fn compile_class_ref(&mut self, class: &Expr) -> CResult<(Operand, u32)> {
        // PHP's parser has no parenthesis node, so `('Foo')::x` is the same
        // class ref as `'Foo'::x`
        let class = Self::unparen(class);
        match &class.kind {
            ExprKind::Name(n) => {
                if n.kind == NameKind::Unqualified && !n.text.contains(&b'\\') {
                    let lc = n.text.to_ascii_lowercase();
                    match lc.as_slice() {
                        b"self" => {
                            self.check_class_scope("self", class.line)?;
                            return Ok((Operand::Unused, fetch_class::SELF));
                        }
                        b"parent" => {
                            self.check_class_scope("parent", class.line)?;
                            return Ok((Operand::Unused, fetch_class::PARENT));
                        }
                        b"static" => {
                            self.check_class_scope("static", class.line)?;
                            return Ok((Operand::Unused, fetch_class::STATIC));
                        }
                        _ => {}
                    }
                }
                let r = self.resolve_class_ref(n, class.line)?;
                Ok((self.lit(Zval::Str(r)), fetch_class::DEFAULT))
            }
            ExprKind::Str(s) => Ok((self.lit_str(s), fetch_class::DEFAULT)),
            _ => {
                let v = self.compile_expr(class)?;
                // compile_class_ref: a class operand folded to a
                // non-string constant is a compile-time error
                if let Operand::Const(i) = v
                    && !matches!(self.cur().literals.get(i as usize), Some(Zval::Str(_)))
                {
                    return err("Illegal class name", class.line);
                }
                Ok((v, fetch_class::DEFAULT))
            }
        }
    }

    pub(crate) fn check_class_scope(&self, which: &str, line: u32) -> CResult<()> {
        // is_scope_known: a file/eval body inherits the including scope
        // and a closure can be rebound, so those resolve self/parent/static at
        // run time instead of failing the compilation
        let in_closure = matches!(self.cur_kind(), FnKind::Closure | FnKind::Arrow);
        if in_closure || self.cur_kind() == FnKind::Main {
            return Ok(());
        }
        // inside a closure/function in a class, or a class body; an attribute
        // list of the class being declared has its scope too
        let class_ctx = match &self.attr_scope {
            Some(c) => std::slice::from_ref(c),
            None => self.class_ctx.as_slice(),
        };
        if class_ctx.is_empty() {
            return err(
                format!("Cannot use \"{which}\" when no class scope is active"),
                line,
            );
        } else if which == "parent"
            && let Some(c) = class_ctx.last()
            && !c.has_parent
            && !c.is_trait
        {
            return err(
                "Cannot use \"parent\" when current class scope has no parent",
                line,
            );
        }
        Ok(())
    }

    fn compile_class_const(
        &mut self,
        class: &Expr,
        name: &MemberName,
        line: u32,
    ) -> CResult<Operand> {
        if let MemberName::Ident(n) = name
            && n.eq_ignore_ascii_case(b"class")
        {
            return self.compile_class_name_fetch(class, line);
        }
        let (c, ext) = self.compile_class_ref_in_chain(class)?;
        if let Operand::Const(i) = c {
            // a constant string class name is resolved at run time; only a
            // non-string constant is the compile-time "dynamic class name"
            if !matches!(self.cur().literals.get(i as usize), Some(Zval::Str(_)))
                && ext == fetch_class::DEFAULT
                && !matches!(
                    Self::unparen(class).kind,
                    ExprKind::Name(_) | ExprKind::Str(_)
                )
            {
                return err("Cannot use dynamic class name in constant expression", line).or(Ok::<
                    Operand,
                    super::CompileError,
                >(
                    Operand::Unused,
                ));
            }
        }
        // the name is compiled as an ordinary expression; FETCH_CLASS_CONSTANT
        // rejects a non-string at runtime (compile_class_const)
        let n = match name {
            MemberName::Ident(s) => self.lit_str(s),
            MemberName::Expr(e) => self.compile_expr(e)?,
        };
        let t = self.new_tmp();
        self.emit_ext(Opcode::FetchClassConstant, c, n, t, ext);
        Ok(t)
    }

    fn compile_class_name_fetch(&mut self, class: &Expr, line: u32) -> CResult<Operand> {
        let class = Self::unparen(class);
        match &class.kind {
            ExprKind::Name(n) => {
                if n.kind == NameKind::Unqualified && !n.text.contains(&b'\\') {
                    let lc = n.text.to_ascii_lowercase();
                    match lc.as_slice() {
                        b"self" | b"static" | b"parent" => {
                            let kind = match lc.as_slice() {
                                b"self" => fetch_class::SELF,
                                b"parent" => fetch_class::PARENT,
                                _ => fetch_class::STATIC,
                            };
                            self.check_class_scope(std::str::from_utf8(&lc).unwrap(), line)?;
                            // self::class in a plain class body is a compile-time literal
                            if kind == fetch_class::SELF
                                && let Some(c) = self.class_ctx.last()
                                && !c.is_trait
                                && !matches!(self.cur_kind(), FnKind::Closure | FnKind::Arrow)
                            {
                                let name = c.name.clone();
                                return Ok(self.lit(Zval::Str(name)));
                            }
                            let t = self.new_tmp();
                            self.emit_ext(
                                Opcode::FetchClassName,
                                Operand::Unused,
                                Operand::Unused,
                                t,
                                kind,
                            );
                            return Ok(t);
                        }
                        _ => {}
                    }
                }
                let r = self.resolve_class_ref(n, line)?;
                Ok(self.lit(Zval::Str(r)))
            }
            ExprKind::Str(s) => Ok(self.lit_str(s)),
            _ => {
                // a numeric literal is a ZVAL node, so it reaches
                // try_compile_const_expr_resolve_class_name (Illegal);
                // every other folded constant hits compile_class_name
                if matches!(class.kind, ExprKind::Int(_) | ExprKind::Float(_)) {
                    return err("Illegal class name", line);
                }
                let v = self.compile_expr(class)?;
                if let Operand::Const(i) = v {
                    let name = self
                        .cur()
                        .literals
                        .get(i as usize)
                        .map(|z| z.value_name())
                        .unwrap_or_else(|| "value".into());
                    return err(format!("Cannot use \"::class\" on {name}"), line);
                }
                let t = self.new_tmp();
                self.emit(Opcode::FetchClassName, v, Operand::Unused, t);
                Ok(t)
            }
        }
    }

    // ---- write targets -----------------------------------------------------------------

    /// Container for a dim write: Cv, Tmp (temporary/call result), or Path.
    pub(crate) fn delayed_dim_container(
        &mut self,
        base: &Expr,
        d: &mut Vec<Op>,
    ) -> CResult<Operand> {
        let line = base.line;
        match &base.kind {
            ExprKind::Var(n) if n == b"this" => {
                // ArrayAccess on $this
                Ok(self.emit_tmp(Opcode::FetchThis, Operand::Unused, Operand::Unused))
            }
            ExprKind::Var(n) if n == b"GLOBALS" => err(
                "$GLOBALS can only be modified using the $GLOBALS[$name] = $value syntax",
                line,
            ),
            ExprKind::Var(n) if n == b"_SESSION" => {
                self.delayed_path(base, d)?;
                Ok(Operand::Path)
            }
            ExprKind::Var(n) => Ok(Operand::Cv(self.var_write(n))),
            ExprKind::VarVar(_)
            | ExprKind::Dim(..)
            | ExprKind::Prop(..)
            | ExprKind::StaticProp(..) => {
                self.delayed_path(base, d)?;
                Ok(Operand::Path)
            }
            ExprKind::NullsafeProp(..) | ExprKind::NullsafeMethodCall(..) => {
                err("Can't use nullsafe operator in write context", line)
            }
            ExprKind::Parenthesized(i) if Self::is_variable(i) => self.delayed_dim_container(i, d),
            _ if Self::is_call(base) => {
                if Self::contains_nullsafe(base) {
                    return err("Can't use nullsafe operator in write context", line);
                }
                // `separate_if_call_and_write`: only a specially compiled
                // builtin leaves a TMP; a DO_FCALL result stays a VAR
                if self.call_is_special(base, false) {
                    return err(
                        "Cannot use result of built-in function in write context",
                        line,
                    );
                }
                let pending = std::mem::take(d);
                self.emit_delayed(pending);
                self.compile_expr(base)
            }
            ExprKind::ClassConst(..) | ExprKind::Const(_) | ExprKind::Name(_) => {
                err("Cannot use temporary expression in write context", line)
            }
            _ => err("Cannot use temporary expression in write context", line),
        }
    }

    /// Container for a property write: Unused ($this), Cv, Tmp or Path.
    pub(crate) fn delayed_obj_container(
        &mut self,
        base: &Expr,
        d: &mut Vec<Op>,
    ) -> CResult<Operand> {
        let line = base.line;
        match &base.kind {
            ExprKind::Var(n) if n == b"this" => Ok(Operand::Unused),
            ExprKind::Var(n) if n == b"_SESSION" => {
                self.delayed_path(base, d)?;
                Ok(Operand::Path)
            }
            ExprKind::Var(n) => Ok(Operand::Cv(self.var_write(n))),
            ExprKind::VarVar(_)
            | ExprKind::Dim(..)
            | ExprKind::Prop(..)
            | ExprKind::StaticProp(..) => {
                self.delayed_path(base, d)?;
                Ok(Operand::Path)
            }
            ExprKind::NullsafeProp(..) | ExprKind::NullsafeMethodCall(..) => {
                err("Can't use nullsafe operator in write context", line)
            }
            ExprKind::Parenthesized(i) => self.delayed_obj_container(i, d),
            ExprKind::ClassConst(..) | ExprKind::Const(_) | ExprKind::Name(_) => {
                err("Cannot use temporary expression in write context", line)
            }
            _ => {
                if Self::contains_nullsafe(base) {
                    return err("Can't use nullsafe operator in write context", line);
                }
                let pending = std::mem::take(d);
                self.emit_delayed(pending);
                self.compile_expr(base)
            }
        }
    }

    /// Append path ops (PathBegin/PathDim/PathObj) that resolve `e` as a
    /// writable location.
    fn delayed_path(&mut self, e: &Expr, d: &mut Vec<Op>) -> CResult<()> {
        let line = e.line;
        match &e.kind {
            ExprKind::Var(n) if n == b"this" => {
                let t = self.emit_tmp(Opcode::FetchThis, Operand::Unused, Operand::Unused);
                d.push(self.mk_op(
                    Opcode::PathBegin,
                    t,
                    Operand::Unused,
                    Operand::Unused,
                    path_base::VAR,
                ));
            }
            ExprKind::Var(n) if n == b"_SESSION" => {
                let lit = self.lit_str(n);
                d.push(self.mk_op(
                    Opcode::PathBegin,
                    lit,
                    Operand::Unused,
                    Operand::Unused,
                    path_base::GLOBAL,
                ));
            }
            ExprKind::Var(n) => {
                let cv = self.lookup_cv(n);
                d.push(self.mk_op(
                    Opcode::PathBegin,
                    Operand::Cv(cv),
                    Operand::Unused,
                    Operand::Unused,
                    path_base::VAR,
                ));
            }
            ExprKind::VarVar(inner) => {
                let n = self.compile_expr(inner)?;
                d.push(self.mk_op(
                    Opcode::PathBegin,
                    n,
                    Operand::Unused,
                    Operand::Unused,
                    path_base::VAR_VAR,
                ));
            }
            ExprKind::Dim(base, idx) => {
                if Self::is_globals_var(base) {
                    let Some(idx) = idx else {
                        return err("Cannot append to $GLOBALS", line);
                    };
                    let n = self.compile_expr(idx)?;
                    d.push(self.mk_op(
                        Opcode::PathBegin,
                        n,
                        Operand::Unused,
                        Operand::Unused,
                        path_base::GLOBAL,
                    ));
                    return Ok(());
                }
                let c = self.delayed_dim_container(base, d)?;
                if c != Operand::Path {
                    d.push(self.mk_op(
                        Opcode::PathBegin,
                        c,
                        Operand::Unused,
                        Operand::Unused,
                        path_base::VAR,
                    ));
                }
                let k = match idx {
                    Some(i) => self.compile_expr(i)?,
                    None => Operand::Unused,
                };
                let mut op = self.mk_op(Opcode::PathDim, Operand::Path, k, Operand::Unused, 0);
                op.line = line;
                d.push(op);
            }
            ExprKind::Prop(base, name) => {
                let c = self.delayed_obj_container(base, d)?;
                match c {
                    Operand::Path => {}
                    Operand::Unused => d.push(self.mk_op(
                        Opcode::PathBegin,
                        Operand::Unused,
                        Operand::Unused,
                        Operand::Unused,
                        path_base::THIS,
                    )),
                    c => d.push(self.mk_op(
                        Opcode::PathBegin,
                        c,
                        Operand::Unused,
                        Operand::Unused,
                        path_base::VAR,
                    )),
                }
                let n = self.compile_member_name(name)?;
                let mut op = self.mk_op(Opcode::PathObj, Operand::Path, n, Operand::Unused, 0);
                op.line = line;
                d.push(op);
            }
            ExprKind::StaticProp(class, name) => {
                let (c, ext) = self.compile_class_ref(class)?;
                let n = self.compile_static_prop_name(name)?;
                d.push(self.mk_op(
                    Opcode::PathBegin,
                    c,
                    n,
                    Operand::Unused,
                    path_base::STATIC_PROP | (ext << 8),
                ));
            }
            ExprKind::NullsafeProp(..) => {
                return err("Can't use nullsafe operator in write context", line);
            }
            ExprKind::Parenthesized(i) => return self.delayed_path(i, d),
            _ => {
                let pending = std::mem::take(d);
                self.emit_delayed(pending);
                let v = self.compile_expr(e)?;
                d.push(self.mk_op(
                    Opcode::PathBegin,
                    v,
                    Operand::Unused,
                    Operand::Unused,
                    path_base::VAR,
                ));
            }
        }
        Ok(())
    }

    /// Compile a write target's sub-expressions; fetch ops go to `d`.
    pub(crate) fn compile_write_target(&mut self, e: &Expr, d: &mut Vec<Op>) -> CResult<WTarget> {
        let line = e.line;
        match &e.kind {
            ExprKind::Var(n) => {
                if n == b"this" {
                    return err("Cannot re-assign $this", line);
                }
                if n == b"GLOBALS" {
                    return err(
                        "$GLOBALS can only be modified using the $GLOBALS[$name] = $value syntax",
                        line,
                    );
                }
                if n == b"_SESSION" {
                    // auto-global: the write goes to the global symbol table
                    let lit = self.lit_str(n);
                    return Ok(WTarget::Global(lit));
                }
                Ok(WTarget::Cv(self.var_write(n)))
            }
            ExprKind::VarVar(inner) => {
                let n = self.compile_expr(inner)?;
                Ok(WTarget::VarVar(n))
            }
            ExprKind::Dim(base, idx) => {
                if Self::is_globals_var(base) {
                    let Some(idx) = idx else {
                        return err("Cannot append to $GLOBALS", line);
                    };
                    let n = self.compile_expr(idx)?;
                    return Ok(WTarget::Global(n));
                }
                let c = self.delayed_dim_container(base, d)?;
                let k = match idx {
                    Some(i) => self.compile_expr(i)?,
                    None => Operand::Unused,
                };
                Ok(WTarget::Dim(c, k))
            }
            ExprKind::Prop(base, name) => {
                let c = self.delayed_obj_container(base, d)?;
                let n = self.compile_member_name(name)?;
                Ok(WTarget::Obj(c, n))
            }
            ExprKind::StaticProp(class, name) => {
                let (c, ext) = self.compile_class_ref(class)?;
                let n = self.compile_static_prop_name(name)?;
                Ok(WTarget::StaticProp(c, n, ext))
            }
            ExprKind::NullsafeProp(..) => err("Can't use nullsafe operator in write context", line),
            ExprKind::Parenthesized(i) => self.compile_write_target(i, d),
            _ if Self::is_call(e) || matches!(e.kind, ExprKind::Pipe(..)) => {
                err(write_ctx_call_msg(e), line)
            }
            ExprKind::Array(..) => err("Cannot assign to array", line),
            _ => err("Cannot use temporary expression in write context", line),
        }
    }

    /// Turn a write target into a full path (for by-ref fetches).
    fn target_to_path(&mut self, t: WTarget, d: &mut Vec<Op>) -> Operand {
        match t {
            WTarget::Cv(cv) => Operand::Cv(cv),
            WTarget::Dim(c, k) => {
                if c != Operand::Path {
                    d.push(self.mk_op(
                        Opcode::PathBegin,
                        c,
                        Operand::Unused,
                        Operand::Unused,
                        path_base::VAR,
                    ));
                }
                d.push(self.mk_op(Opcode::PathDim, Operand::Path, k, Operand::Unused, 0));
                Operand::Path
            }
            WTarget::Obj(c, n) => {
                match c {
                    Operand::Path => {}
                    Operand::Unused => d.push(self.mk_op(
                        Opcode::PathBegin,
                        Operand::Unused,
                        Operand::Unused,
                        Operand::Unused,
                        path_base::THIS,
                    )),
                    c => d.push(self.mk_op(
                        Opcode::PathBegin,
                        c,
                        Operand::Unused,
                        Operand::Unused,
                        path_base::VAR,
                    )),
                }
                d.push(self.mk_op(Opcode::PathObj, Operand::Path, n, Operand::Unused, 0));
                Operand::Path
            }
            WTarget::StaticProp(c, n, ext) => {
                d.push(self.mk_op(
                    Opcode::PathBegin,
                    c,
                    n,
                    Operand::Unused,
                    path_base::STATIC_PROP | (ext << 8),
                ));
                Operand::Path
            }
            WTarget::VarVar(n) => {
                d.push(self.mk_op(
                    Opcode::PathBegin,
                    n,
                    Operand::Unused,
                    Operand::Unused,
                    path_base::VAR_VAR,
                ));
                Operand::Path
            }
            WTarget::Global(n) => {
                d.push(self.mk_op(
                    Opcode::PathBegin,
                    n,
                    Operand::Unused,
                    Operand::Unused,
                    path_base::GLOBAL,
                ));
                Operand::Path
            }
        }
    }

    /// Fetch a variable for reference: result is a TMP holding a `Ref`
    /// (or a call's by-ref return value).
    pub(crate) fn compile_fetch_ref(&mut self, e: &Expr) -> CResult<Operand> {
        if Self::is_call(e) {
            return self.compile_expr(e);
        }
        // `$this` has no variable slot: PHP emits FETCH_THIS for BP_VAR_W too,
        // and only assignment targets are rejected (is_this_fetch)
        if matches!(&e.kind, ExprKind::Var(n) if n == b"this") {
            let t = self.emit_tmp(Opcode::FetchThis, Operand::Unused, Operand::Unused);
            return Ok(self.emit_tmp(Opcode::MakeRef, t, Operand::Unused));
        }
        let mut d = Vec::new();
        let t = self.compile_write_target(e, &mut d)?;
        let p = self.target_to_path(t, &mut d);
        self.emit_delayed(d);
        Ok(self.emit_tmp(Opcode::MakeRef, p, Operand::Unused))
    }

    // ---- assignment -----------------------------------------------------------------------

    fn emit_assign(&mut self, t: WTarget, v: Operand, d: Vec<Op>, discard: bool) -> Operand {
        self.emit_delayed(d);
        // a statement's assignment has no result (`IS_UNUSED`): the value is
        // moved into the slot, so freeing a result cannot buffer it as a root
        let r = if discard {
            Operand::Unused
        } else {
            self.new_tmp()
        };
        match t {
            WTarget::Cv(cv) => {
                self.emit(Opcode::Assign, Operand::Cv(cv), v, r);
            }
            WTarget::Dim(c, k) => {
                self.emit(Opcode::AssignDim, c, k, r);
                self.emit(Opcode::OpData, v, Operand::Unused, Operand::Unused);
            }
            WTarget::Obj(c, n) => {
                self.emit(Opcode::AssignObj, c, n, r);
                self.emit(Opcode::OpData, v, Operand::Unused, Operand::Unused);
            }
            WTarget::StaticProp(c, n, ext) => {
                self.emit_ext(Opcode::AssignStaticProp, c, n, r, ext);
                self.emit(Opcode::OpData, v, Operand::Unused, Operand::Unused);
            }
            WTarget::VarVar(n) => {
                self.emit_ext(
                    Opcode::PathBegin,
                    n,
                    Operand::Unused,
                    Operand::Unused,
                    path_base::VAR_VAR,
                );
                self.emit(Opcode::Assign, Operand::Path, v, r);
            }
            WTarget::Global(n) => {
                self.emit_ext(
                    Opcode::PathBegin,
                    n,
                    Operand::Unused,
                    Operand::Unused,
                    path_base::GLOBAL,
                );
                self.emit(Opcode::Assign, Operand::Path, v, r);
            }
        }
        r
    }

    fn compile_assign(
        &mut self,
        target: &Expr,
        value: &Expr,
        line: u32,
        discard: bool,
    ) -> CResult<Operand> {
        let target = Self::unparen_target(target);
        if let ExprKind::Array(syntax, items) = &target.kind {
            // list() destructuring
            if items.iter().all(|i| i.is_none()) {
                return err("Cannot use empty list", line);
            }
            // `propagate_list_refs`: a by-ref element anywhere makes the
            // whole right-hand side a write-mode fetch (`BP_VAR_W`) followed by
            // `MAKE_REF`, so the source variable or property itself becomes a
            // reference (compile.c:3523)
            let takes_ref = Self::list_has_refs(items);
            let v = if takes_ref {
                // `is_variable_or_call` only gates the error; a literal
                // target is still compiled as a write fetch
                if !Self::is_variable(value) && !Self::is_call(value) {
                    return err("Cannot assign reference to non referenceable value", line);
                }
                // `assert_not_short_circuited(expr_ast)`
                if Self::contains_nullsafe(value) {
                    return err("Cannot take reference of a nullsafe chain", line);
                }
                // `compile_var(..., BP_VAR_W, 1)` + `MAKE_REF`; a call
                // result stays a VAR, and `MAKE_REF` copies it as-is
                match self.compile_fetch_ref(value)? {
                    o @ Operand::Tmp(_) => o,
                    o => self.emit_tmp(Opcode::MakeRef, o, Operand::Unused),
                }
            } else if self.list_assigns_to_self(items, value) {
                let v = self.compile_expr(value)?;
                let t = self.new_tmp();
                self.emit(Opcode::QmAssign, v, Operand::Unused, t);
                t
            } else {
                // `expr_ast->kind == AST_VAR`: a plain CV is copied first
                // so `list($a, $b) = $a` reads the old value; any other
                // expression keeps whatever operand it produced
                let v = self.compile_expr(value)?;
                if matches!(value.kind, ExprKind::Var(_))
                    && matches!(v, Operand::Const(_) | Operand::Cv(_))
                {
                    let t = self.new_tmp();
                    self.emit(Opcode::QmAssign, v, Operand::Unused, t);
                    t
                } else {
                    v
                }
            };
            self.compile_list_assign(items, v, line, *syntax)?;
            // `compile_list_assign(result = NULL)` discards the source
            return Ok(v);
        }
        let mut d = Vec::new();
        let t = self.compile_write_target(target, &mut d)?;
        // `compile_expr_with_potential_assign_to_self`: `$a[0] = $a`
        // evaluates the right `$a` (a copy) before the write separates the
        // array, so the element is a copy rather than the array itself.
        let v = if matches!(target.kind, ExprKind::Dim(..)) && Self::assigns_to_self(target, value)
        {
            let v = self.compile_expr(value)?;
            let t = self.new_tmp();
            self.emit(Opcode::QmAssign, v, Operand::Unused, t);
            t
        } else {
            self.compile_expr(value)?
        };
        // compile_assign (AST_VAR) resets CG(lineno) to the
        // target's line before emitting ASSIGN, so a multi-line value (e.g. a
        // closure) does not leak its end line into the following ops.
        self.line = target.line;
        Ok(self.emit_assign(t, v, d, discard))
    }

    /// `is_assign_to_self`: the write target's base variable and the
    /// assigned expression are the same plain variable.
    fn assigns_to_self(mut target: &Expr, value: &Expr) -> bool {
        let ExprKind::Var(src) = &value.kind else {
            return false;
        };
        if src == b"this" {
            return false;
        }
        while let ExprKind::Dim(b, _) | ExprKind::Prop(b, _) = &target.kind {
            target = b;
        }
        matches!(&target.kind, ExprKind::Var(n) if n == src)
    }

    fn unparen_target(e: &Expr) -> &Expr {
        e
    }

    fn list_assigns_to_self(&self, items: &[Option<ArrayItem>], value: &Expr) -> bool {
        let ExprKind::Var(src) = &value.kind else {
            return false;
        };
        fn has(items: &[Option<ArrayItem>], name: &[u8]) -> bool {
            items.iter().flatten().any(|it| match &it.value.kind {
                ExprKind::Var(n) => n == name,
                ExprKind::Array(_, inner) => has(inner, name),
                ExprKind::Dim(b, _) | ExprKind::Prop(b, _) => {
                    matches!(&b.kind, ExprKind::Var(n) if n == name)
                }
                _ => false,
            })
        }
        has(items, src)
    }

    /// Assign the value in operand `src` to target expression `e`.
    pub(crate) fn compile_assign_from_operand(&mut self, e: &Expr, src: Operand) -> CResult<()> {
        if let ExprKind::Array(syntax, items) = &e.kind {
            return self.compile_list_assign(items, src, e.line, *syntax);
        }
        let mut d = Vec::new();
        let t = self.compile_write_target(e, &mut d)?;
        let r = self.emit_assign(t, src, d, true);
        self.free_result(r);
        Ok(())
    }

    pub(crate) fn compile_assign_ref_from_tmp(&mut self, e: &Expr, src: Operand) -> CResult<()> {
        let mut d = Vec::new();
        let t = self.compile_write_target(e, &mut d)?;
        let p = self.target_to_path(t, &mut d);
        self.emit_delayed(d);
        self.emit(Opcode::AssignRef, p, src, Operand::Unused);
        Ok(())
    }

    /// `propagate_list_refs`: a nested list containing a by-ref element
    /// makes the element that holds it a by-ref fetch too, so the reference
    /// reaches inside the nested array.
    pub(crate) fn list_has_refs(items: &[Option<ArrayItem>]) -> bool {
        items.iter().flatten().any(|it| {
            it.by_ref
                || matches!(&it.value.kind, ExprKind::Array(_, inner) if Self::list_has_refs(inner))
        })
    }

    /// `[$a, 'k' => $b, [$c]] = $src` (`compile_list_assign`).
    pub(crate) fn compile_list_assign(
        &mut self,
        items: &[Option<ArrayItem>],
        src: Operand,
        line: u32,
        style: ArraySyntax,
    ) -> CResult<()> {
        // `list_is_keyed`: only the first element decides the keyedness
        let keyed = items
            .iter()
            .flatten()
            .next()
            .is_some_and(|i| i.key.is_some());
        let mut has_elems = false;
        let mut idx = 0i64;
        // error reports at CG(lineno), which compiling the previous
        // element's key/value left behind
        let mut elem_line = None;
        for it in items {
            let Some(it) = it else {
                if keyed {
                    return err(
                        "Cannot use empty array entries in keyed array assignment",
                        elem_line.unwrap_or(line),
                    );
                }
                idx += 1;
                continue;
            };
            if it.unpack {
                return err("Spread operator is not supported in assignments", line);
            }
            has_elems = true;
            let key = if keyed {
                let Some(k) = &it.key else {
                    return err(
                        "Cannot mix keyed and unkeyed array entries in assignments",
                        elem_line.unwrap_or(line),
                    );
                };
                self.compile_expr(k)?
            } else {
                if it.key.is_some() {
                    return err(
                        "Cannot mix keyed and unkeyed array entries in assignments",
                        elem_line.unwrap_or(line),
                    );
                }
                let k = self.lit(Zval::Long(idx));
                idx += 1;
                k
            };
            elem_line = Some(it.value.line);
            self.verify_list_assign_target(&it.value, style, line)?;
            let elem = self.new_tmp();
            // `compile_list_assign`: `elem_ast->attr` selects the by-ref
            // fetch — `FETCH_DIM_W` when the container is a CV and
            // `FETCH_LIST_W` otherwise — and is followed by `MAKE_REF`.
            // `propagate_list_refs` has already set that flag on an
            // element whose nested list holds a by-ref leaf.
            let nested_ref =
                matches!(&it.value.kind, ExprKind::Array(_, inner) if Self::list_has_refs(inner));
            let by_ref = it.by_ref || nested_ref;
            if !by_ref {
                self.emit_ext(Opcode::FetchListR, src, key, elem, 0);
            } else if matches!(src, Operand::Cv(_)) {
                // `FETCH_LIST_W` on a CV keeps the slot reference: the VM's
                // by-ref list fetch handles it directly.
                self.emit_ext(Opcode::FetchListR, src, key, elem, 1);
                self.emit(Opcode::MakeRef, elem, Operand::Unused, elem);
            } else {
                self.emit_ext(Opcode::FetchListR, src, key, elem, 1);
                self.emit(Opcode::MakeRef, elem, Operand::Unused, elem);
            }
            match &it.value.kind {
                ExprKind::Array(inner_style, inner) => {
                    // the recursive call uses each inner element's own attr,
                    // which `propagate_list_refs` already filled in
                    self.compile_list_assign(inner, elem, it.value.line, *inner_style)?;
                    self.emit(Opcode::Free, elem, Operand::Unused, Operand::Unused);
                }
                _ => {
                    if by_ref {
                        self.compile_assign_ref_from_tmp(&it.value, elem)?;
                    } else {
                        self.compile_assign_from_operand(&it.value, elem)?;
                        // A local assignment consumes the fetched temporary,
                        // even when the destination is a reference. Keep the
                        // separate release for other write paths.
                        if !self.cur().ops.last().is_some_and(|op| {
                            op.code == Opcode::Assign
                                && matches!(op.op1, Operand::Cv(_))
                                && op.op2 == elem
                                && op.result.is_unused()
                        }) {
                            self.emit(Opcode::Free, elem, Operand::Unused, Operand::Unused);
                        }
                    }
                }
            }
        }
        if !has_elems {
            return err("Cannot use empty list", line);
        }
        Ok(())
    }

    /// `verify_list_assign_target`: a nested list target must repeat the
    /// enclosing syntax, and every other element must be writable.
    fn verify_list_assign_target(
        &self,
        target: &Expr,
        style: ArraySyntax,
        line: u32,
    ) -> CResult<()> {
        if let ExprKind::Array(inner, _) = &target.kind {
            if *inner == ArraySyntax::Long {
                return err("Cannot assign to array(), use [] instead", line);
            }
            if *inner != style {
                return err("Cannot mix [] and list()", line);
            }
        } else if !Self::can_write_to_variable(target) {
            return err("Assignments can only happen to writable values", line);
        }
        Ok(())
    }

    /// `can_write_to_variable`: unwrap dim/prop chains and accept a
    /// variable or call base, unless the chain short-circuits.
    fn can_write_to_variable(e: &Expr) -> bool {
        if Self::contains_nullsafe(e) {
            return false;
        }
        let mut a = e;
        while let ExprKind::Dim(b, _) | ExprKind::Prop(b, _) = &a.kind {
            a = b;
        }
        // `is_call` also counts `|>`, whose result is a function value
        Self::is_variable(a) || Self::is_call(a) || matches!(a.kind, ExprKind::Pipe(..))
    }

    fn compile_assign_ref(&mut self, target: &Expr, source: &Expr, line: u32) -> CResult<Operand> {
        if let ExprKind::Array(..) = &target.kind {
            return err("Cannot assign reference to non referenceable value", line);
        }
        // `compile_assign_ref`: `$var =& $GLOBALS`
        if Self::is_globals_var(source) {
            return err("Cannot acquire reference to $GLOBALS", line);
        }
        if !Self::is_variable(source) && !Self::is_call(source) {
            if matches!(source.kind, ExprKind::New(..)) {
                return err("Cannot assign reference to non referenceable value", line);
            }
            return err("Cannot assign reference to non referenceable value", line);
        }
        if Self::contains_nullsafe(source) {
            return err("Cannot take reference of a nullsafe chain", line);
        }
        // `compile_assign_ref`: a specially compiled builtin result is a TMP
        if self.call_is_special(source, false) {
            return err(
                "Cannot use result of built-in function in write context",
                line,
            );
        }
        let mut d = Vec::new();
        let t = self.compile_write_target(target, &mut d)?;
        let src = if Self::is_call(source) {
            // the call's own result: a by-ref return arrives as a reference
            self.compile_expr(source)?
        } else {
            match &source.kind {
                ExprKind::Var(n) if n != b"this" && n != b"GLOBALS" && n != b"_SESSION" => {
                    Operand::Cv(self.var_write(n))
                }
                ExprKind::Var(n) if n == b"this" => {
                    self.emit_tmp(Opcode::FetchThis, Operand::Unused, Operand::Unused)
                }
                _ => self.compile_fetch_ref(source)?,
            }
        };
        let p = self.target_to_path(t, &mut d);
        self.emit_delayed(d);
        let r = self.new_tmp();
        let ext = if Self::is_call(source) { 1 } else { 0 };
        self.emit_ext(Opcode::AssignRef, p, src, r, ext);
        Ok(r)
    }

    fn compile_compound_assign(
        &mut self,
        op: BinOp,
        target: &Expr,
        value: &Expr,
        line: u32,
    ) -> CResult<Operand> {
        if let ExprKind::Array(..) = &target.kind {
            return err("Cannot use assign-op operators with list", line);
        }
        let mut d = Vec::new();
        let t = self.compile_write_target(target, &mut d)?;
        let v = self.compile_expr(value)?;
        self.emit_delayed(d);
        let r = self.new_tmp();
        let ext = binop_to_ext(op);
        match t {
            WTarget::Cv(cv) => {
                self.emit_ext(Opcode::AssignOp, Operand::Cv(cv), v, r, ext);
            }
            WTarget::Dim(c, k) => {
                self.emit_ext(Opcode::AssignDimOp, c, k, r, ext);
                self.emit(Opcode::OpData, v, Operand::Unused, Operand::Unused);
            }
            WTarget::Obj(c, n) => {
                self.emit_ext(Opcode::AssignObjOp, c, n, r, ext);
                self.emit(Opcode::OpData, v, Operand::Unused, Operand::Unused);
            }
            WTarget::StaticProp(c, n, cext) => {
                self.emit_ext(Opcode::AssignStaticPropOp, c, n, r, ext | (cext << 8));
                self.emit(Opcode::OpData, v, Operand::Unused, Operand::Unused);
            }
            WTarget::VarVar(n) => {
                self.emit_ext(
                    Opcode::PathBegin,
                    n,
                    Operand::Unused,
                    Operand::Unused,
                    path_base::VAR_VAR,
                );
                self.emit_ext(Opcode::AssignOp, Operand::Path, v, r, ext);
            }
            WTarget::Global(n) => {
                self.emit_ext(
                    Opcode::PathBegin,
                    n,
                    Operand::Unused,
                    Operand::Unused,
                    path_base::GLOBAL,
                );
                self.emit_ext(Opcode::AssignOp, Operand::Path, v, r, ext);
            }
        }
        Ok(r)
    }

    fn compile_assign_coalesce(
        &mut self,
        target: &Expr,
        value: &Expr,
        line: u32,
    ) -> CResult<Operand> {
        if let ExprKind::Array(..) = &target.kind {
            return err("Cannot use list() as standalone expression", line)
                .or_else(|_| err::<Operand>("Cannot assign to array", line));
        }
        if Self::contains_nullsafe(target) {
            return err("Can't use nullsafe operator in write context", line);
        }
        // memoize sub-expressions: evaluated once for the IS fetch and reused
        let saved = self.memo.take();
        self.memo = Some(super::Memo {
            compile: true,
            map: Vec::new(),
        });
        let r = self.new_tmp();
        let is = self.compile_var_is(target);
        let memo = self.memo.take();
        let is = match is {
            Ok(v) => v,
            Err(e) => {
                self.memo = saved;
                return Err(e);
            }
        };
        let j = self.emit(Opcode::Coalesce, is, Operand::Unused, r);
        self.memo = saved;
        let v = self.compile_expr(value)?;
        let saved = self.memo.take();
        let mut m = memo.unwrap();
        m.compile = false;
        // copies kept for the write path; both paths are done with them
        // after the assignment, and the short-circuit must drop them too
        // (a `new Dtor` key would otherwise live until shutdown)
        let memo_frees: Vec<u32> = m
            .map
            .iter()
            .filter_map(|(_, o)| match o {
                Operand::Tmp(t) => Some(*t),
                _ => None,
            })
            .collect();
        self.memo = Some(m);
        let mut d = Vec::new();
        let t = self.compile_write_target(target, &mut d);
        self.memo = saved;
        let t = t?;
        let a = self.emit_assign(t, v, d, false);
        self.emit(Opcode::QmAssign, a, Operand::Unused, r);
        // the short-circuit jumps here, so it drops the memo copies too
        let frees_at = self.next_op();
        for t in memo_frees {
            self.emit(
                Opcode::Free,
                Operand::Tmp(t),
                Operand::Unused,
                Operand::Unused,
            );
        }
        self.patch_jmp(j, frees_at);
        Ok(r)
    }

    fn compile_incdec(&mut self, t: &Expr, kind: u32, line: u32) -> CResult<Operand> {
        if Self::contains_nullsafe(t) {
            return err("Can't use nullsafe operator in write context", line);
        }
        let (cv_code, obj_code, sp_code) = match kind {
            INC_PRE => (Opcode::PreInc, Opcode::PreIncObj, Opcode::PreIncStaticProp),
            DEC_PRE => (Opcode::PreDec, Opcode::PreDecObj, Opcode::PreDecStaticProp),
            INC_POST => (
                Opcode::PostInc,
                Opcode::PostIncObj,
                Opcode::PostIncStaticProp,
            ),
            _ => (
                Opcode::PostDec,
                Opcode::PostDecObj,
                Opcode::PostDecStaticProp,
            ),
        };
        // `++$this` fetches the object and increments that value. It is not
        // an assignment, so it is a TypeError at runtime, not a compile error.
        if matches!(&t.kind, ExprKind::Var(n) if n == b"this") {
            let this = self.emit_tmp(Opcode::FetchThis, Operand::Unused, Operand::Unused);
            let r = self.new_tmp();
            self.emit(cv_code, this, Operand::Unused, r);
            return Ok(r);
        }
        let mut d = Vec::new();
        let target = self.compile_write_target(t, &mut d)?;
        self.emit_delayed(d);
        let r = self.new_tmp();
        match target {
            WTarget::Cv(cv) => {
                self.emit(cv_code, Operand::Cv(cv), Operand::Unused, r);
            }
            WTarget::Dim(c, k) => {
                self.emit_ext(Opcode::IncDecDim, c, k, r, kind);
            }
            WTarget::Obj(c, n) => {
                self.emit(obj_code, c, n, r);
            }
            WTarget::StaticProp(c, n, ext) => {
                self.emit_ext(sp_code, c, n, r, ext);
            }
            WTarget::VarVar(n) => {
                self.emit_ext(
                    Opcode::PathBegin,
                    n,
                    Operand::Unused,
                    Operand::Unused,
                    path_base::VAR_VAR,
                );
                self.emit(cv_code, Operand::Path, Operand::Unused, r);
            }
            WTarget::Global(n) => {
                self.emit_ext(
                    Opcode::PathBegin,
                    n,
                    Operand::Unused,
                    Operand::Unused,
                    path_base::GLOBAL,
                );
                self.emit(cv_code, Operand::Path, Operand::Unused, r);
            }
        }
        Ok(r)
    }

    // ---- isset / empty -----------------------------------------------------------------

    fn compile_isset_or_empty(&mut self, e: &Expr, is_empty: bool) -> CResult<Operand> {
        let ext = if is_empty { ISEMPTY } else { 0 };
        let line = e.line;
        let e = Self::unparen(e);
        match &e.kind {
            ExprKind::Var(n) if n == b"this" => Ok(self.emit_tmp_ext(
                Opcode::IssetIsEmptyThis,
                Operand::Unused,
                Operand::Unused,
                ext,
            )),
            ExprKind::Var(n) if n == b"GLOBALS" || n == b"_SESSION" => {
                let n = self.lit_str(n);
                Ok(self.emit_tmp_ext(
                    Opcode::IssetIsEmptyVar,
                    n,
                    Operand::Unused,
                    ext | (FETCH_GLOBAL << 1),
                ))
            }
            ExprKind::Var(n) => {
                let cv = self.lookup_cv(n);
                Ok(self.emit_tmp_ext(
                    Opcode::IssetIsEmptyCv,
                    Operand::Cv(cv),
                    Operand::Unused,
                    ext,
                ))
            }
            ExprKind::VarVar(inner) => {
                let n = self.compile_expr(inner)?;
                Ok(self.emit_tmp_ext(Opcode::IssetIsEmptyVar, n, Operand::Unused, ext))
            }
            ExprKind::Dim(base, idx) => {
                let Some(idx) = idx else {
                    return err("Cannot use [] for reading", line);
                };
                if Self::is_globals_var(base) {
                    let n = self.compile_expr(idx)?;
                    return Ok(self.emit_tmp_ext(
                        Opcode::IssetIsEmptyVar,
                        n,
                        Operand::Unused,
                        ext | (FETCH_GLOBAL << 1),
                    ));
                }
                let sc = if is_empty { SC_EMPTY } else { SC_ISSET };
                self.compile_chain_root(e, |c| {
                    let mut d = Vec::new();
                    let b = c.delayed_read_sc(base, sc, &mut d)?;
                    let i = c.compile_expr(idx)?;
                    c.emit_delayed(d);
                    Ok(c.emit_tmp_ext(Opcode::IssetIsEmptyDimObj, b, i, ext))
                })
            }
            ExprKind::Prop(base, name) | ExprKind::NullsafeProp(base, name) => {
                let nullsafe = matches!(e.kind, ExprKind::NullsafeProp(..));
                let sc = if is_empty { SC_EMPTY } else { SC_ISSET };
                self.compile_chain_root(e, |c| {
                    let mut d = Vec::new();
                    let b = if Self::is_this(base) {
                        Operand::Unused
                    } else {
                        c.delayed_read_sc(base, sc, &mut d)?
                    };
                    if nullsafe {
                        c.emit_nullsafe_guard(&mut d, b, sc, line);
                    }
                    let n = c.compile_member_name(name)?;
                    c.emit_delayed(d);
                    Ok(c.emit_tmp_ext(Opcode::IssetIsEmptyPropObj, b, n, ext))
                })
            }
            ExprKind::StaticProp(class, name) => {
                let (c, cext) = self.compile_class_ref(class)?;
                let n = self.compile_static_prop_name(name)?;
                Ok(self.emit_tmp_ext(Opcode::IssetIsEmptyStaticProp, c, n, ext | (cext << 8)))
            }
            _ => {
                if !is_empty {
                    return err(
                        "Cannot use isset() on the result of an expression (you can use \"null !== expression\" instead)",
                        line,
                    );
                }
                let v = self.compile_expr(e)?;
                Ok(self.emit_tmp(Opcode::BoolNot, v, Operand::Unused))
            }
        }
    }

    /// Like delayed_read in IS mode, but nullsafe jumps produce the isset/empty result.
    fn delayed_read_sc(&mut self, e: &Expr, sc: u32, d: &mut Vec<Op>) -> CResult<Operand> {
        let start = self.short_circuit.len();
        let r = self.delayed_read(e, true, d)?;
        // A surrounding chain can have its own pending null guards.
        for i in start..self.short_circuit.len() {
            let j = self.short_circuit[i];
            self.cur().ops[j].ext = sc;
        }
        Ok(r)
    }

    pub(crate) fn emit_tmp_ext(
        &mut self,
        code: Opcode,
        op1: Operand,
        op2: Operand,
        ext: u32,
    ) -> Operand {
        let t = self.new_tmp();
        self.emit_ext(code, op1, op2, t, ext);
        t
    }

    // ---- calls -----------------------------------------------------------------------------

    /// INIT_* for a function-call callee.
    fn compile_call_init(&mut self, callee: &Expr, _line: u32) -> CResult<()> {
        match &callee.kind {
            ExprKind::Name(n) => {
                let (primary, fallback) = self.resolve_function_name(n);
                let p = self.lit(Zval::Str(primary));
                match fallback {
                    Some(f) => {
                        let f = self.lit(Zval::Str(f));
                        self.emit(Opcode::InitNsFcallByName, f, p, Operand::Unused);
                    }
                    None => {
                        self.emit(Opcode::InitFcallByName, Operand::Unused, p, Operand::Unused);
                    }
                }
            }
            _ => {
                let f = self.compile_expr(callee)?;
                self.emit(Opcode::InitDynamicCall, Operand::Unused, f, Operand::Unused);
            }
        }
        Ok(())
    }

    /// A function already early-bound in this compilation, so its signature is
    /// known while its call is compiled.
    fn declared_func_for(&self, name: &Name) -> Option<&FuncRef> {
        let (primary, fallback) = self.resolve_function_name(name);
        if fallback.is_some() {
            return None;
        }
        self.hoisted_fns
            .iter()
            .find(|f| f.name.as_bytes().eq_ignore_ascii_case(primary.as_bytes()))
    }

    /// `compile_args`: a variable passed to a by-value parameter is
    /// compiled in read context, so an empty `[]` in it is fatal.
    fn check_arg_read_context(&self, args: &[Arg], proto: &Func) -> CResult<()> {
        for (i, a) in args.iter().enumerate() {
            if a.name.is_some() || a.unpack {
                return Ok(());
            }
            let Some(p) = proto
                .params
                .get(i)
                .or_else(|| proto.params.last().filter(|p| p.variadic))
            else {
                // past the declared parameters: FETCH_DIM_FUNC_ARG at runtime
                continue;
            };
            if !p.by_ref && Self::has_empty_dim(Self::unparen(&a.value)) {
                return err("Cannot use [] for reading", a.value.line);
            }
        }
        Ok(())
    }

    fn has_empty_dim(e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Dim(_, None) => true,
            ExprKind::Dim(b, Some(_)) | ExprKind::Prop(b, _) | ExprKind::NullsafeProp(b, _) => {
                Self::has_empty_dim(b)
            }
            _ => false,
        }
    }

    fn compile_call(&mut self, callee: &Expr, args: Option<&[Arg]>, line: u32) -> CResult<Operand> {
        if let ExprKind::Name(n) = &callee.kind {
            // Dedicated opcodes require a statically resolved internal function.
            // Resolve aliases first; namespace fallback calls remain dynamic.
            if let Some([arg]) = args
                && arg.name.is_none()
                && !arg.unpack
            {
                let (primary, fallback) = self.resolve_function_name(n);
                if fallback.is_none() {
                    let target = primary.to_ascii_lowercase();
                    let intrinsic = match target.as_bytes() {
                        b"count" => Some((Opcode::Count, 0)),
                        b"sizeof" => Some((Opcode::Count, 1)),
                        b"strlen" => Some((Opcode::Strlen, 0)),
                        b"is_resource" => Some((Opcode::TypeCheck, crate::types::mask::RESOURCE)),
                        _ => FastBuiltin::from_name(&target)
                            .and_then(FastBuiltin::typecheck_mask)
                            .map(|m| (Opcode::TypeCheck, m)),
                    };
                    if let Some((opcode, extra)) = intrinsic
                        && self.env.function_is_builtin(&target)
                    {
                        if opcode == Opcode::Strlen
                            && let ExprKind::Str(bytes) = &Self::unparen(&arg.value).kind
                        {
                            return Ok(self.lit(Zval::Long(bytes.len() as i64)));
                        }
                        let value = self.compile_expr(&arg.value)?;
                        // Keep the operand's line, as PHP does: an
                        // undefined CV in a multiline call warns there.
                        let result = self.new_tmp();
                        self.emit_ext(opcode, value, Operand::Unused, result, extra);
                        return Ok(result);
                    }
                }
            }
            if let Some([key, array]) = args
                && !key.unpack
                && !array.unpack
                && key.name.is_none()
                && array.name.is_none()
            {
                let (primary, fallback) = self.resolve_function_name(n);
                if fallback.is_none()
                    && primary.as_bytes().eq_ignore_ascii_case(b"array_key_exists")
                    && self.env.function_is_builtin(b"array_key_exists")
                {
                    let key = self.compile_expr(&key.value)?;
                    let array = self.compile_expr(&array.value)?;
                    return Ok(self.emit_tmp(Opcode::ArrayKeyExists, key, array));
                }
            }
            let lc = n.text.to_ascii_lowercase();
            let plain = n.kind != NameKind::Relative && !n.text.contains(&b'\\');
            let in_global_ns = self.ns.is_none() || n.kind == NameKind::FullyQualified;
            if let Some(args) = args {
                let (primary, fallback) = self.resolve_function_name(n);
                if fallback
                    .as_ref()
                    .unwrap_or(&primary)
                    .eq_ignore_ascii_case(b"assert")
                    && (fallback.is_some() || self.env.function_is_builtin(b"assert"))
                {
                    return self.compile_assert(callee, args, line);
                }
            }
            if plain
                && in_global_ns
                && args.is_some()
                && let Some(r) = self.try_compile_special_call(&lc, args.unwrap(), line)?
            {
                return Ok(r);
            }
        }
        self.compile_call_init(callee, line)?;
        match args {
            None => Ok(self.emit_tmp(Opcode::CallableConvert, Operand::Unused, Operand::Unused)),
            Some(args) => {
                if let ExprKind::Name(n) = &callee.kind
                    && let Some(proto) = self.declared_func_for(n)
                {
                    self.check_arg_read_context(args, proto)?;
                }
                self.compile_args(args)?;
                self.line = line;
                Ok(self.emit_tmp(Opcode::DoFcall, Operand::Unused, Operand::Unused))
            }
        }
    }

    /// Calls PHP compiles to dedicated opcodes / with compile-time checks.
    fn try_compile_special_call(
        &mut self,
        lc: &[u8],
        args: &[Arg],
        line: u32,
    ) -> CResult<Option<Operand>> {
        let simple = args.iter().all(|a| a.name.is_none() && !a.unpack);
        if !simple || !self.env.function_is_builtin(lc) {
            return Ok(None);
        }
        match lc {
            b"func_get_args" if args.is_empty() => {
                if self.cur_kind() == FnKind::Main {
                    return Ok(None);
                }
                Ok(Some(self.emit_tmp(
                    Opcode::FuncGetArgs,
                    Operand::Unused,
                    Operand::Unused,
                )))
            }
            b"func_num_args" if args.is_empty() => {
                if self.cur_kind() == FnKind::Main {
                    return Ok(None);
                }
                Ok(Some(self.emit_tmp(
                    Opcode::FuncNumArgs,
                    Operand::Unused,
                    Operand::Unused,
                )))
            }
            b"call_user_func" | b"call_user_func_array" if !args.is_empty() => {
                // the special compile needs the callee in CG(function_table)
                // (compile.c:5215): disable_functions removed it
                if !self.env.function_exists(lc) {
                    return Ok(None);
                }
                let spread = lc == b"call_user_func_array";
                // try_compile_special_func declines unpack/named args
                if args.iter().any(|a| a.unpack || a.name.is_some()) {
                    return Ok(None);
                }
                // compile_func_cuf(a) fails on the argument count alone
                if spread && args.len() != 2 {
                    return Ok(None);
                }
                // try_compile_ct_bound_init_user_func: the literal name
                // of an already declared function becomes INIT_FCALL; any
                // other callable is resolved at runtime by INIT_USER_CALL, in
                // the caller's frame rather than an internal cuf call
                let declared = match &args[0].value.kind {
                    ExprKind::Str(name) => {
                        let target = name.to_ascii_lowercase();
                        (self.env.function_exists(&target)
                            || self.declared_fns.iter().any(|(f, _)| *f == target))
                        .then_some(target)
                    }
                    _ => None,
                };
                match declared {
                    Some(target) => {
                        let fname = self.lit_str(&target);
                        self.emit(
                            Opcode::InitFcallByName,
                            Operand::Unused,
                            fname,
                            Operand::Unused,
                        );
                    }
                    None => {
                        let fname = self.lit_str(lc);
                        self.line = args[0].value.line;
                        let cb = self.compile_expr(&args[0].value)?;
                        self.emit(Opcode::InitUserCall, cb, fname, Operand::Unused);
                    }
                }
                // cufa's args array is spread into the call (SEND_ARRAY)
                if spread {
                    let arr = self.compile_expr(&args[1].value)?;
                    self.emit(Opcode::SendArray, arr, Operand::Unused, Operand::Unused);
                } else {
                    // SEND_USER (compile_func_cuf): every argument is
                    // a plain expression, and a by-ref parameter warns and is
                    // wrapped instead of raising SEND_VAL_EX's Error
                    for (i, a) in args[1..].iter().enumerate() {
                        self.line = a.value.line;
                        let v = self.compile_expr(&a.value)?;
                        self.emit_ext(
                            Opcode::SendVal,
                            v,
                            Operand::Unused,
                            Operand::Unused,
                            (i as u32 + 1) | SEND_USER,
                        );
                    }
                }
                self.line = line;
                Ok(Some(self.emit_tmp(
                    Opcode::DoFcall,
                    Operand::Unused,
                    Operand::Unused,
                )))
            }
            b"sprintf" if !args.is_empty() => self.try_compile_sprintf(args, line),
            b"compact" | b"extract" | b"get_defined_vars" => {
                let _ = line;
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    /// `compile_func_sprintf`: a constant `%s`/`%d`/`%%`-only format with
    /// one argument per placeholder becomes a rope, so the string conversions
    /// happen in the caller's frame and no sprintf frame shows up in a trace.
    fn try_compile_sprintf(&mut self, args: &[Arg], line: u32) -> CResult<Option<Operand>> {
        let ExprKind::Str(fmt) = &args[0].value.kind else {
            return Ok(None);
        };
        if !Self::rope_format(fmt, args.len() - 1) {
            return Ok(None);
        }
        if fmt.is_empty() {
            let e = self.lit_str(b"");
            return Ok(Some(e));
        }
        // the format is checked against the real function: an alias may name
        // another function entirely (compile_call resolves the name)
        if self
            .use_fn
            .get(b"sprintf".as_slice())
            .is_some_and(|full| full.as_bytes() != b"sprintf")
            || !self.env.function_exists(b"sprintf")
        {
            return Ok(None);
        }
        // value expressions first: conversion errors must be reported the way
        // the function call reports them
        let mut vals = Vec::with_capacity(args.len() - 1);
        for a in &args[1..] {
            vals.push(self.compile_expr(&a.value)?);
        }
        self.line = line;
        let r = self.new_tmp();
        let mut first = true;
        let mut vals = vals.into_iter();
        let mut p = 0;
        let mut offset = 0;
        while let Some(i) = fmt[p..].iter().position(|&c| c == b'%') {
            let q = p + i + 1;
            // a literal '%' stays in the constant part before the placeholder
            let chunk_end = if fmt[q] == b'%' { q } else { p + i };
            if chunk_end != offset {
                let lit = self.lit_str(&fmt[offset..chunk_end]);
                if first {
                    self.emit(Opcode::RopeInit, lit, Operand::Unused, r);
                    first = false;
                } else {
                    self.emit(Opcode::RopeAdd, r, lit, r);
                }
            }
            if fmt[q] != b'%' {
                let v = vals.next().unwrap_or(Operand::Unused);
                let e = if fmt[q] == b'd' {
                    let t = self.new_tmp();
                    self.emit_ext(Opcode::Cast, v, Operand::Unused, t, CAST_LONG);
                    t
                } else {
                    let t = self.new_tmp();
                    self.emit_ext(Opcode::Cast, v, Operand::Unused, t, CAST_STRING);
                    t
                };
                if first {
                    self.emit(Opcode::RopeInit, e, Operand::Unused, r);
                    first = false;
                } else {
                    self.emit(Opcode::RopeAdd, r, e, r);
                }
            }
            p = q + 1;
            offset = p;
        }
        if offset != fmt.len() {
            let lit = self.lit_str(&fmt[offset..]);
            if first {
                self.emit(Opcode::RopeInit, lit, Operand::Unused, r);
            } else {
                self.emit(Opcode::RopeAdd, r, lit, r);
            }
        }
        Ok(Some(r))
    }

    /// `compile_func_sprintf`'s rope pattern: a short constant format
    /// using only %s/%d/%% with one value per placeholder.
    fn rope_format(fmt: &[u8], nvals: usize) -> bool {
        if fmt.len() >= 256 {
            return false;
        }
        let mut placeholders = 0;
        let mut p = 0;
        while let Some(i) = fmt[p..].iter().position(|&c| c == b'%') {
            // a trailing '%' makes sprintf fail at runtime
            let Some(&kind) = fmt.get(p + i + 1) else {
                return false;
            };
            match kind {
                b's' | b'd' => placeholders += 1,
                b'%' => {}
                _ => return false,
            }
            p += i + 2;
        }
        placeholders == nvals
    }

    fn compile_assert(&mut self, callee: &Expr, args: &[Arg], line: u32) -> CResult<Operand> {
        let check = self.emit(
            Opcode::AssertCheck,
            Operand::Unused,
            Operand::Unused,
            Operand::Unused,
        );
        self.compile_call_init(callee, line)?;
        self.compile_args(args)?;
        if args.len() == 1 {
            let msg = crate::compile::export::export_assert(&args[0]);
            let m = self.lit(Zval::Str(ZStr::new(msg)));
            if args[0].name.is_some() {
                let dn = self.lit_str(b"description");
                self.emit_ext(Opcode::SendVal, m, dn, Operand::Unused, 2);
            } else {
                self.emit_ext(Opcode::SendVal, m, Operand::Unused, Operand::Unused, 2);
            }
        }
        self.line = line;
        let r = self.emit_tmp(Opcode::DoFcall, Operand::Unused, Operand::Unused);
        // assertions disabled: result is true
        let j = self.emit_jmp(Opcode::Jmp, Operand::Unused);
        let skip = self.next_op();
        self.patch_jmp(check, skip);
        let t = self.lit(Zval::Bool(true));
        self.emit(Opcode::QmAssign, t, Operand::Unused, r);
        self.patch_to_here(j);
        Ok(r)
    }

    /// SEND_* ops for an argument list (`compile_args`).
    pub(crate) fn compile_args(&mut self, args: &[Arg]) -> CResult<()> {
        let mut uses_named = false;
        let mut uses_unpack = false;
        let mut pos = 0u32;
        for a in args {
            let line = a.value.line;
            self.line = line;
            if a.unpack {
                if uses_named {
                    return err("Cannot use argument unpacking after named arguments", line);
                }
                uses_unpack = true;
                let v = self.compile_expr(&a.value)?;
                self.emit(Opcode::SendUnpack, v, Operand::Unused, Operand::Unused);
                continue;
            }
            let name_op = match &a.name {
                Some(n) => {
                    uses_named = true;
                    self.lit_str(n)
                }
                None => {
                    if uses_named {
                        return err("Cannot use positional argument after named argument", line);
                    }
                    if uses_unpack {
                        return err(
                            "Cannot use positional argument after argument unpacking",
                            line,
                        );
                    }
                    Operand::Unused
                }
            };
            pos += 1;
            let argno = if a.name.is_some() { 0 } else { pos };
            let v = Self::unparen(&a.value);
            if matches!(v.kind, ExprKind::AssignRef(..)) {
                let val = self.compile_expr(v)?;
                self.emit_ext(Opcode::SendVarEx, val, name_op, Operand::Unused, argno);
            } else if Self::is_variable(v) && !Self::contains_nullsafe(v) {
                // compile.c:3852: $this is FETCH_THIS + SEND_VAR_EX, not a
                // FUNC_ARG write target ("Cannot re-assign $this"). SEND_VAR_EX
                // wraps the IS_VAR in a reference for a by-ref parameter, with
                // no Notice, which is what WP_Upgrader::init() relies on.
                if Self::is_this(v) {
                    let val = self.emit_tmp(Opcode::FetchThis, Operand::Unused, Operand::Unused);
                    self.emit_ext(
                        Opcode::SendVarEx,
                        val,
                        name_op,
                        Operand::Unused,
                        argno | SEND_THIS,
                    );
                    continue;
                }
                match &v.kind {
                    ExprKind::Var(n) if n != b"this" && n != b"GLOBALS" && n != b"_SESSION" => {
                        let cv = self.var_read(n, line);
                        self.emit_ext(
                            Opcode::SendVarEx,
                            Operand::Cv(cv),
                            name_op,
                            Operand::Unused,
                            argno,
                        );
                    }
                    _ => {
                        // FUNC_ARG fetch: by-ref decided by the callee at runtime
                        let temp_write = self.write_has_temporary_base(v);
                        let mut d = Vec::new();
                        let t = match self.compile_write_target(v, &mut d) {
                            Ok(t) => t,
                            Err(_) => {
                                let val = self.compile_expr(v)?;
                                self.emit_ext(
                                    Opcode::SendVal,
                                    val,
                                    name_op,
                                    Operand::Unused,
                                    argno
                                        | SEND_VAL_EX
                                        | if temp_write { SEND_TEMP_WRITE } else { 0 },
                                );
                                continue;
                            }
                        };
                        let p = self.target_to_path(t, &mut d);
                        self.emit_delayed(d);
                        self.emit_ext(
                            Opcode::SendVarEx,
                            p,
                            name_op,
                            Operand::Unused,
                            argno | if temp_write { SEND_TEMP_WRITE } else { 0 },
                        );
                    }
                }
            } else if Self::is_call(v) && !matches!(&v.kind, ExprKind::Call(_, None)) {
                let special = self.call_is_special(v, true);
                let val = self.compile_expr(v)?;
                if special {
                    // a special/frameless call leaves a TMP: SEND_VAL_EX
                    self.emit_ext(
                        Opcode::SendVal,
                        val,
                        name_op,
                        Operand::Unused,
                        argno | SEND_VAL_EX,
                    );
                } else {
                    self.emit_ext(
                        Opcode::SendVarEx,
                        val,
                        name_op,
                        Operand::Unused,
                        argno | SEND_FROM_CALL,
                    );
                }
            } else {
                let val = self.compile_expr(v)?;
                if Self::is_tmp_var(v) || Self::list_assign_makes_var(v) {
                    // SEND_VAR_NO_REF: the Notice is a runtime decision
                    // (compile.c:3866). A by-ref list assignment compiles
                    // to a MAKE_REF, an IS_VAR operand; a plain one stays IS_TMP.
                    self.emit_ext(Opcode::SendVarEx, val, name_op, Operand::Unused, argno);
                } else {
                    self.emit_ext(
                        Opcode::SendVal,
                        val,
                        name_op,
                        Operand::Unused,
                        argno | SEND_VAL_EX,
                    );
                }
            }
        }
        Ok(())
    }

    /// Does PHP compile this call to a TMP/CONST operand rather than the
    /// IS_VAR of a DO_FCALL? `try_compile_special_func` and the frameless
    /// icall handlers both leave a TMP, so a by-ref parameter raises the
    /// Error instead of SEND_VAR_NO_REF's Notice (compile.c:3889, 5224).
    ///
    /// `in_r` is PHP's compile type: `chr`/`ord` are only special in BP_VAR_R
    /// (compile.c:5025); a write/FUNC_ARG context keeps the IS_VAR call.
    fn call_is_special(&self, e: &Expr, in_r: bool) -> bool {
        let ExprKind::Call(callee, Some(args)) = &e.kind else {
            return false;
        };
        let ExprKind::Name(name) = &Self::unparen(callee).kind else {
            return false;
        };
        if args.iter().any(|a| a.name.is_some() || a.unpack) {
            return false;
        }
        let (primary, fallback) = self.resolve_function_name(name);
        if fallback.is_some() {
            // unqualified in a namespace: INIT_NS_FCALL_BY_NAME, an IS_VAR
            return false;
        }
        let lc = primary.as_bytes().to_ascii_lowercase();
        if self.declared_fns.iter().any(|(f, _)| *f == lc) || !self.env.function_is_builtin(&lc) {
            return false;
        }
        let n = args.len();
        let a0 = args.first().map(|a| &Self::unparen(&a.value).kind);
        match lc.as_slice() {
            b"strlen" | b"is_null" | b"is_bool" | b"is_long" | b"is_int" | b"is_integer"
            | b"is_float" | b"is_double" | b"is_string" | b"is_array" | b"is_object"
            | b"is_resource" | b"is_scalar" | b"boolval" | b"intval" | b"floatval"
            | b"doubleval" | b"strval" | b"gettype" => n == 1,
            b"defined" => {
                n == 1
                    && matches!(
                        a0,
                        Some(ExprKind::Str(_) | ExprKind::Int(_) | ExprKind::Float(_))
                    )
            }
            b"chr" => {
                in_r && n == 1 && matches!(a0, Some(ExprKind::Int(c)) if (0..=255).contains(c))
            }
            b"ord" => in_r && n == 1 && matches!(a0, Some(ExprKind::Str(s)) if s.len() == 1),
            b"count" | b"sizeof" => n == 1,
            b"get_class" => n <= 1,
            b"get_called_class" => n == 0,
            b"func_num_args" | b"func_get_args" => n == 0 && self.cur_kind() != FnKind::Main,
            b"array_key_exists" => n == 2,
            b"sprintf" => matches!(a0, Some(ExprKind::Str(f)) if Self::rope_format(f, n - 1)),
            // frameless icalls (FRAMELESS_FUNCTION registrations)
            b"dechex" | b"is_numeric" => n == 1,
            b"min" | b"max" | b"str_contains" | b"str_starts_with" | b"preg_match"
            | b"property_exists" => n == 2,
            b"trim" | b"implode" | b"dirname" => (1..=2).contains(&n),
            b"class_exists" | b"in_array" => (2..=3).contains(&n),
            b"strstr" | b"strpos" | b"substr" | b"strtr" => (2..=3).contains(&n),
            b"str_replace" | b"preg_replace" => n == 3,
            _ => false,
        }
    }

    fn write_has_temporary_base(&self, e: &Expr) -> bool {
        let base = match &Self::unparen(e).kind {
            ExprKind::Dim(base, _) | ExprKind::Prop(base, _) => base,
            _ => return false,
        };
        match &Self::unparen(base).kind {
            ExprKind::Dim(..) | ExprKind::Prop(..) => self.write_has_temporary_base(base),
            ExprKind::Var(..) | ExprKind::VarVar(..) | ExprKind::StaticProp(..) => false,
            // `new`/include leave IS_VAR; a plain call does too, but a
            // special/frameless call is a TMP (FETCH_DIM_FUNC_ARG rejects it)
            _ if Self::is_tmp_var(base) => false,
            _ if Self::is_call(base) => self.call_is_special(base, false),
            _ => true,
        }
    }

    fn compile_method_call_from(
        &mut self,
        obj: Operand,
        name: &MemberName,
        args: Option<&[Arg]>,
        line: u32,
    ) -> CResult<Operand> {
        let n = self.compile_method_name(name, line)?;
        self.line = line;
        self.emit(Opcode::InitMethodCall, obj, n, Operand::Unused);
        match args {
            None => Ok(self.emit_tmp(Opcode::CallableConvert, Operand::Unused, Operand::Unused)),
            Some(args) => {
                self.compile_args(args)?;
                self.line = line;
                Ok(self.emit_tmp(Opcode::DoFcall, Operand::Unused, Operand::Unused))
            }
        }
    }

    /// `compile_parent_property_hook_call`: `parent::$prop::get()/set()`
    /// is only valid for the property/hook currently being compiled.
    fn check_parent_hook_call(
        &mut self,
        prop: &ZStr,
        kind: u32,
        args: Option<&[Arg]>,
        line: u32,
    ) -> CResult<()> {
        if self.class_ctx.is_empty() {
            return err("Cannot use \"parent\" when no class scope is active", line);
        }
        if args.is_none() {
            return err("Cannot create Closure for parent property hook call", line);
        }
        let hook = if kind == 1 { "set" } else { "get" };
        let p = String::from_utf8_lossy(prop.as_bytes()).into_owned();
        let (Some(active_prop), Some(active_hook)) =
            (self.cur().active_prop.clone(), self.cur().active_hook)
        else {
            return err(
                format!("Must not use parent::${p}::{hook}() outside a property hook"),
                line,
            );
        };
        if active_prop.as_bytes() != prop.as_bytes() {
            return err(
                format!(
                    "Must not use parent::${p}::{hook}() in a different property (${})",
                    active_prop.to_string_lossy()
                ),
                line,
            );
        }
        if active_hook != kind {
            let other = if active_hook == 1 { "set" } else { "get" };
            return err(
                format!(
                    "Must not use parent::${p}::{hook}() in a different property hook ({other})"
                ),
                line,
            );
        }
        Ok(())
    }

    /// `parent::$prop::get()` / `parent::$prop::set()` inside a property hook
    /// (`compile_parent_property_hook_call`): (property name, hook kind).
    fn parent_hook_call(class: &Expr, name: &MemberName) -> Option<(ZStr, u32)> {
        let ExprKind::StaticProp(parent, prop) = &class.kind else {
            return None;
        };
        let ExprKind::Name(p) = &parent.kind else {
            return None;
        };
        if p.kind != NameKind::Unqualified || !p.text.eq_ignore_ascii_case(b"parent") {
            return None;
        }
        // the property node is a literal zval (`$prop`, or `${0}` which
        // `zval_get_string` turns into "0")
        let prop: Vec<u8> = match &prop.kind {
            ExprKind::Var(n) => n.clone(),
            ExprKind::VarVar(inner) => match &inner.kind {
                ExprKind::Str(s) => s.clone(),
                ExprKind::Int(i) => i.to_string().into_bytes(),
                ExprKind::Float(f) => crate::vm::fmt::format_double_prec(*f, 14).into_bytes(),
                _ => return None,
            },
            _ => return None,
        };
        let MemberName::Ident(hook) = name else {
            return None;
        };
        match hook.to_ascii_lowercase().as_slice() {
            b"get" => Some((ZStr::from(prop), 0)),
            b"set" => Some((ZStr::from(prop), 1)),
            _ => None,
        }
    }

    fn compile_static_call(
        &mut self,
        class: &Expr,
        name: &MemberName,
        args: Option<&[Arg]>,
        line: u32,
    ) -> CResult<Operand> {
        let (c, ext) = match Self::parent_hook_call(class, name) {
            // `compile_parent_property_hook_call` checks run before the call
            Some((prop, kind)) => {
                self.check_parent_hook_call(&prop, kind, args, line)?;
                (self.lit_str(&prop), kind | PARENT_HOOK)
            }
            None => self.compile_class_ref_in_chain(class)?,
        };
        let n = self.compile_method_name(name, line)?;
        self.line = line;
        self.emit_ext(Opcode::InitStaticMethodCall, c, n, Operand::Unused, ext);
        match args {
            None => Ok(self.emit_tmp(Opcode::CallableConvert, Operand::Unused, Operand::Unused)),
            Some(args) => {
                self.compile_args(args)?;
                self.line = line;
                Ok(self.emit_tmp(Opcode::DoFcall, Operand::Unused, Operand::Unused))
            }
        }
    }

    fn compile_new(&mut self, class: &Expr, args: Option<&[Arg]>, line: u32) -> CResult<Operand> {
        // `new int` is an ordinary "Class \"int\" not found", not a reserved-name
        // compile error (`compile_new` does not assert the class name).
        let (c, ext) = self.compile_class_ref(class)?;
        self.compile_new_with_class(c, ext, args, line)
    }

    fn compile_new_with_class(
        &mut self,
        c: Operand,
        ext: u32,
        args: Option<&[Arg]>,
        line: u32,
    ) -> CResult<Operand> {
        // `compile_call_common`: `new Foo(...)`
        let Some(args) = args else {
            return err("Cannot create Closure for new expression", line);
        };
        let r = self.new_tmp();
        self.line = line;
        let new_at = self.emit_ext(Opcode::New, c, Operand::Unused, r, ext);
        self.compile_args(args)?;
        self.line = line;
        let call = self.emit(
            Opcode::DoFcall,
            Operand::Unused,
            Operand::Unused,
            Operand::Unused,
        );
        self.cur().ops[call].ext = super::stmt::RESULT_UNUSED;
        // no constructor: skip argument evaluation
        self.patch_to_here(new_at);
        Ok(r)
    }

    // ---- yield / match ------------------------------------------------------------------------

    fn check_yield_allowed(&mut self, line: u32) -> CResult<()> {
        match self.cur_kind() {
            FnKind::Main => err(
                "The \"yield\" expression can only be used inside a function",
                line,
            ),
            _ => Ok(()),
        }
    }

    fn compile_yield(
        &mut self,
        value: Option<&Expr>,
        key: Option<&Expr>,
        line: u32,
    ) -> CResult<Operand> {
        self.check_yield_allowed(line)?;
        let k = match key {
            Some(k) => self.compile_expr(k)?,
            None => Operand::Unused,
        };
        let by_ref = self.cur().returns_ref;
        let v = match value {
            None => Operand::Unused,
            Some(v) => {
                // `compile_yield`: `assert_not_short_circuited`
                if by_ref && Self::is_variable(v) && Self::contains_nullsafe(v) {
                    return err("Cannot take reference of a nullsafe chain", v.line);
                }
                if by_ref && Self::is_variable(v) {
                    self.compile_fetch_ref(v)?
                } else {
                    self.compile_expr(v)?
                }
            }
        };
        self.line = line;
        let t = self.new_tmp();
        self.emit_ext(Opcode::Yield, v, k, t, by_ref as u32);
        Ok(t)
    }

    fn compile_match(
        &mut self,
        subject: &Expr,
        arms: &[php_ast::MatchArm],
        _line: u32,
    ) -> CResult<Operand> {
        let subject_line = subject.line;
        let subject_operand = self.compile_expr(subject)?;
        // Borrow CVs and constants. Only an evaluated temporary owns a
        // value across the arm bodies. In particular an arm may overwrite
        // the last reference to a CV and run its destructor immediately.
        let owned_subject = matches!(subject_operand, Operand::Tmp(_));
        let defaults = arms.iter().filter(|a| a.conds.is_none()).count();
        if defaults > 1 {
            let second = arms.iter().filter(|a| a.conds.is_none()).nth(1).unwrap();
            return err(
                "Match expressions may only contain one default arm",
                second.body.line,
            );
        }
        let r = self.new_tmp();
        // Every CaseStrict result is consumed immediately by its JmpNz. Keep
        // one logical temporary for those short-lived booleans; it is never
        // read after the jump and is distinct from both the subject and the
        // match result.
        let case_result = self.new_tmp();
        let first_case = self.next_op();
        let mut literal_chain = matches!(subject_operand, Operand::Cv(_));
        let mut arm_jumps: Vec<Vec<usize>> = Vec::new();
        for a in arms {
            let mut js = Vec::new();
            if let Some(conds) = &a.conds {
                for c in conds {
                    self.line = c.line;
                    let before = self.next_op();
                    let v = if matches!(c.kind, ExprKind::Binary(BinOp::Concat, ..))
                        && let Some(value) =
                            Self::literal_value_in(c, Some(self.filename.as_bytes()))
                    {
                        self.lit(value)
                    } else {
                        self.compile_expr(c)?
                    };
                    // Decide after folding, without evaluating a label twice.
                    // Even a constant result may have emitted side effects.
                    literal_chain &= self.next_op() == before
                        && matches!(v, Operand::Const(i) if matches!(
                            self.cur().literals[i as usize], Zval::Long(_) | Zval::Str(_)));
                    self.line = subject_line;
                    self.emit(Opcode::CaseStrict, subject_operand, v, case_result);
                    js.push(self.emit_jmp(Opcode::JmpNz, case_result));
                }
            }
            arm_jumps.push(js);
        }
        // A literal match reads an undefined CV once, even when the
        // warning handler assigns it. Dynamic labels require live reads.
        if literal_chain && self.next_op() - first_case >= 4 {
            self.patch_to_here(first_case);
        }
        let default_jmp = if defaults == 0 {
            self.line = subject_line;
            self.emit(
                Opcode::MatchError,
                subject_operand,
                Operand::Unused,
                Operand::Unused,
            );
            None
        } else {
            Some(self.emit_jmp(Opcode::Jmp, Operand::Unused))
        };
        let mut end_jumps = Vec::new();
        for (a, js) in arms.iter().zip(arm_jumps) {
            if a.conds.is_none()
                && let Some(d) = default_jmp
            {
                self.patch_to_here(d);
            }
            for j in js {
                self.patch_to_here(j);
            }
            let v = self.compile_expr(&a.body)?;
            self.emit(Opcode::QmAssign, v, Operand::Unused, r);
            end_jumps.push(self.emit_jmp(Opcode::Jmp, Operand::Unused));
        }
        for j in end_jumps {
            self.patch_to_here(j);
        }
        if owned_subject {
            self.emit(
                Opcode::Free,
                subject_operand,
                Operand::Unused,
                Operand::Unused,
            );
        }
        Ok(r)
    }
}
