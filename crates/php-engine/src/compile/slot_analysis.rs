//! A clear bit proves that every definition of a physical slot is scalar.
//! Include exceptional exits, backedges and earlier occupants of reused TMPs.

use super::expr::{CAST_BOOL, CAST_DOUBLE, CAST_LONG, CAST_NULL};
use crate::kernel::vec::mask_low;
use crate::opcode::{Op, OpArray, Opcode, Operand, path_base};
use crate::zval::Zval;

fn bit(operand: Operand) -> u128 {
    match operand {
        Operand::Cv(i) | Operand::Tmp(i) if i < u128::BITS => 1 << i,
        _ => 0,
    }
}

fn may_own(oa: &OpArray, mask: u128, operand: Operand) -> bool {
    match operand {
        Operand::Const(i) => !matches!(
            oa.literals.get(i as usize),
            Some(Zval::Undef | Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_))
        ),
        Operand::Cv(i) | Operand::Tmp(i) => i >= u128::BITS || mask & bit(operand) != 0,
        Operand::Path | Operand::Unused => true,
    }
}

fn accesses_symbols(oa: &OpArray, op: &Op) -> bool {
    use Opcode::*;
    match op.code {
        IncludeOrEval | FetchR | FetchIs | IssetIsEmptyVar | UnsetVar | BindGlobal | BindStatic
        | BindLexical | InitDynamicCall | InitUserCall => true,
        PathBegin => matches!(op.ext & 0xff, path_base::VAR_VAR | path_base::GLOBAL),
        InitFcallByName | InitNsFcallByName => {
            let special = |name| {
                let Operand::Const(i) = name else { return true };
                let Some(Zval::Str(name)) = oa.literals.get(i as usize) else {
                    return true;
                };
                [
                    b"extract".as_slice(),
                    b"compact",
                    b"get_defined_vars",
                    b"parse_str",
                    b"call_user_func",
                    b"call_user_func_array",
                ]
                .iter()
                .any(|s| name.as_bytes().eq_ignore_ascii_case(s))
            };
            special(op.op2) || (op.code == InitNsFcallByName && special(op.op1))
        }
        _ => false,
    }
}

/// Account for writes outside the result operand, including aliases formed
/// before a call and both destinations of a foreach fetch.
fn bindings(op: &Op) -> u128 {
    use Opcode::*;
    match op.code {
        AssignRef | BindLexical => bit(op.op1) | bit(op.op2),
        // Exception dispatch parks the exception in the finally address slot.
        FastRet => bit(op.op1),
        FeFetchR | FeFetchRw | FusedFeFetchAdd => bit(op.op2),
        MakeRef
        | SendRef
        | SendVar
        | SendVarEx
        | SendUnpack
        | SendArray
        | ReturnByRef
        | PathBegin
        | FeResetRw
        | FetchDimFuncArg
        | FetchObjFuncArg
        | FetchStaticPropFuncArg
        | AssignDim
        | AssignDimOp
        | AssignObj
        | AssignObjOp
        | IncDecDim
        | PreIncObj
        | PreDecObj
        | PostIncObj
        | PostDecObj
        | UnsetDim
        | UnsetObj
        | BindStatic
        | BindGlobal
        | RopeAdd => bit(op.op1),
        InitArray | AddArrayElement | FetchListR | Yield if op.ext & 1 != 0 => bit(op.op1),
        _ => 0,
    }
}

pub(crate) fn analyze(oa: &OpArray, main: bool) -> u128 {
    use Opcode::*;
    // File and eval frames can arrive with every named slot bound to a
    // caller's symbol table. Parameters hold raw values even if RECV throws.
    let cvs = mask_low(oa.vars.len());
    let mut mask = if main || !oa.auto_globals.is_empty() {
        cvs
    } else {
        0
    };
    // The HTTP wrapper can install a response array directly in the
    // nearest user frame without a bytecode write to this local.
    if let Some(i) = oa.var_index(b"http_response_header") {
        mask |= bit(Operand::Cv(i));
    }
    for op in oa.ops.iter() {
        if mask & cvs != cvs && accesses_symbols(oa, op) {
            mask |= cvs;
        }
        mask |= bindings(op);
    }

    // Join all definitions, irrespective of execution order. Each changing
    // pass adds at least one bit, so cycles need no iteration cutoff.
    loop {
        let before = mask;
        for op in oa.ops.iter() {
            let owns = |operand| may_own(oa, mask, operand);
            let result = match op.code {
                IsEqual
                | IsNotEqual
                | IsIdentical
                | IsNotIdentical
                | IsSmaller
                | IsSmallerOrEqual
                | Spaceship
                | Case
                | CaseStrict
                | Bool
                | BoolNot
                | BoolXor
                | JmpZEx
                | JmpNzEx
                | JmpNull
                | TypeCheck
                | IssetIsEmptyCv
                | IssetIsEmptyVar
                | IssetIsEmptyDimObj
                | IssetIsEmptyPropObj
                | IssetIsEmptyStaticProp
                | IssetIsEmptyThis
                | InstanceOf
                | ArrayKeyExists
                | Strlen
                | Count
                | FuncNumArgs
                | BeginSilence => false,
                Cast => !matches!(op.ext, CAST_BOOL | CAST_LONG | CAST_DOUBLE | CAST_NULL),
                QmAssign | CopyTmp | Coalesce | JmpSet | BwNot | PreInc | PostInc | PreDec
                | PostDec => owns(op.op1),
                // Arrays and strings have special operators. Extension objects
                // can also overload arithmetic, including shifts.
                Add
                | Sub
                | Mul
                | Div
                | Mod
                | Pow
                | Sl
                | Sr
                | BwAnd
                | BwOr
                | BwXor
                | FusedBitAndFetchDim
                | FusedBitAndFetchDimAdd => owns(op.op1) || owns(op.op2),
                Assign => {
                    // A typed reference can coerce the assignment expression
                    // to a string even when its RHS is a scalar.
                    if owns(op.op2) {
                        mask |= bit(op.op1);
                        true
                    } else {
                        owns(op.op1)
                    }
                }
                AssignOp => {
                    let numeric = [Add, Sub, Mul, Div, Mod, Pow, Sl, Sr, BwAnd, BwOr, BwXor]
                        .iter()
                        .any(|&code| code as u32 == op.ext);
                    let dirty = !numeric || owns(op.op1) || owns(op.op2);
                    if dirty {
                        mask |= bit(op.op1);
                    }
                    dirty
                }
                // Includes every RECV, both foreach resets (the iterator
                // may contain its singleton value), calls and unknown writes.
                _ => true,
            };
            if result {
                mask |= bit(op.result);
            }
        }
        if before == mask {
            return mask;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compile::{CompileEnv, CompiledFile, compile};
    use crate::opcode::OpArrayRef;
    use Operand::{Const, Cv, Tmp, Unused};

    struct Env;
    impl CompileEnv for Env {
        fn class_exists(&self, _: &[u8]) -> bool {
            false
        }
        fn function_exists(&self, _: &[u8]) -> bool {
            false
        }
        fn function_is_builtin(&self, _: &[u8]) -> bool {
            true
        }
    }

    fn file(src: &str) -> CompiledFile {
        let bytes = src.as_bytes();
        let ast = php_parser::parse(bytes).unwrap();
        compile(&Env, &ast, b"owners.php", bytes, false, false)
            .unwrap()
            .0
    }

    fn body(src: &str) -> OpArrayRef {
        file(&format!("<?php function f() {{ {src} }}")).functions[0]
            .op_array()
            .unwrap()
            .clone()
    }

    fn cv(oa: &OpArray, name: &str) -> u128 {
        1 << oa.var_index(name.as_bytes()).unwrap()
    }

    #[test]
    fn scalar_loops_casts_and_predicates_do_not_require_drops() {
        let oa = body(
            "$i=0; $n=5; $x=null; do { $x=(float)($i + 2); $n -= 1; ++$i; } while ($i < 3); return !$x || isset($n);",
        );
        assert!(oa.num_slots > 3);
        assert_eq!(oa.rc_slot_mask, 0);
        let code = file(
            "<?php function f($x) { $n=strlen($x); $m=count($x); $b=is_int($x); $i=(int)$x; return $n+$m+$i; }",
        );
        let oa = code.functions[0].op_array().unwrap();
        assert_eq!(oa.rc_slot_mask, 1);
    }

    #[test]
    fn caller_owns_raw_arguments_even_when_recv_throws() {
        let _request = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        assert_eq!(
            vm.run_direct(
                r#"
            class Arg { function __destruct() { echo 'd'; } }
            function typed(int $n, ?float $m = null, bool ...$rest) { return 1; }
            try { typed(new Arg, new Arg, new Arg); } catch (TypeError $e) { echo 'caught'; }
        "#
            ),
            0
        );
        assert_eq!(vm.take_output(), b"caughtddd");
        let func = vm.find_function(b"typed").unwrap();
        assert_eq!(func.op_array().unwrap().rc_slot_mask & 7, 7);
    }

    #[test]
    fn owners_propagate_across_backedges_and_reused_temporaries() {
        use Opcode::*;
        let mut oa = OpArray::default();
        oa.literals.push(Zval::str("s"));
        oa.literals.push(Zval::Long(3));
        for (code, a, b, dst) in [
            (Assign, Cv(0), Tmp(3), Tmp(4)),
            (CopyTmp, Tmp(2), Unused, Tmp(3)),
            (QmAssign, Cv(1), Unused, Tmp(2)),
            (Assign, Cv(1), Const(0), Unused),
            (QmAssign, Const(1), Unused, Tmp(2)),
            (Assign, Cv(5), Tmp(128), Unused),
        ] {
            oa.ops.push(Op::new(code, a, b, dst, 1));
        }
        assert_eq!(analyze(&oa, false), 0b111111);
        let wide = body(
            &(0..130)
                .map(|i| format!("$x{i}=1;"))
                .collect::<String>()
                .replace("$x127=1;", "$x127='a';"),
        );
        assert!(wide.num_slots > 128);
        assert_eq!(wide.rc_slot_mask, 1 << 127);
    }

    #[test]
    fn overloaded_operators_strings_arrays_and_iteration_keep_owners() {
        for expr in [
            "$a+$b", "$a-$b", "$a*$b", "$a/$b", "$a%$b", "$a**$b", "$a<<$b", "$a>>$b", "$a&$b",
            "$a|$b", "$a^$b", "~$a", "++$a", "$a++", "$a--", "--$a",
        ] {
            let oa = body(&format!("$a='a'; $b='b'; $r={expr}; return $r;"));
            assert_ne!(oa.rc_slot_mask & cv(&oa, "r"), 0, "{expr}");
        }
        let oa = body("$a=[1]; $b=[2]; $r=$a+$b; foreach (['s'] as $k=>$v) { echo $v; }");
        for name in ["a", "b", "r", "k", "v"] {
            assert_ne!(oa.rc_slot_mask & cv(&oa, name), 0);
        }
        let reset = oa
            .ops
            .iter()
            .find(|op| op.code == Opcode::FeResetR)
            .unwrap();
        assert_ne!(oa.rc_slot_mask & bit(reset.result), 0);
    }

    #[test]
    fn reference_and_write_paths_taint_their_bases() {
        for (stmt, name) in [
            ("$x=1; $y=&$x;", "x"),
            ("$x=1; $y=&$x;", "y"),
            ("$x=1; unknown($x);", "x"),
            ("$x=null; $x[]=1;", "x"),
            ("$x=1; $a=[&$x];", "x"),
            ("$x=1; $a=2; $x.=$a;", "x"),
            ("$x=1; foreach ($x as &$v) {}", "x"),
        ] {
            let oa = body(stmt);
            assert_ne!(oa.rc_slot_mask & cv(&oa, name), 0, "{stmt}");
        }
        assert!(
            body("$x=1; unknown($x);")
                .ops
                .iter()
                .any(|op| op.code == Opcode::SendVarEx)
        );
    }

    #[test]
    fn implicit_http_header_write_reaches_copies() {
        let oa = body("$http_response_header=null; $n=0; $copy=$http_response_header;");
        assert_eq!(
            oa.rc_slot_mask,
            cv(&oa, "http_response_header") | cv(&oa, "copy")
        );
    }

    #[test]
    fn bindings_and_unrecognized_results_are_conservative() {
        use Opcode::*;
        for code in [
            SendRef,
            SendVarEx,
            SendUnpack,
            MakeRef,
            PathBegin,
            FetchDimFuncArg,
            FetchObjFuncArg,
            ReturnByRef,
            FastRet,
            FeResetRw,
        ] {
            let mut oa = OpArray::default();
            oa.ops.push(Op::new(code, Cv(1), Unused, Unused, 1));
            assert_eq!(analyze(&oa, false), 2, "{code:?}");
        }
        for code in [
            Recv,
            RecvInit,
            RecvVariadic,
            FeResetR,
            FeResetRw,
            DoFcall,
            FetchObjR,
            FetchDimR,
            Concat,
            InitArray,
            New,
            VerifyReturnType,
            Catch,
            Yield,
        ] {
            let mut oa = OpArray::default();
            oa.ops.push(Op::new(code, Unused, Unused, Tmp(3), 1));
            assert_eq!(analyze(&oa, false), 8, "{code:?}");
        }
    }

    #[test]
    fn symbol_tables_and_lexical_bindings_cover_all_cvs() {
        for stmt in [
            "eval('');",
            "include 'i';",
            "require_once 'i';",
            "$$key=1;",
            "unset($$key);",
            "echo $$key;",
            "isset($$key);",
            "EXTRACT([]);",
            "compact('n');",
            "get_defined_vars();",
            "parse_str('n=1');",
            "static $s;",
            "global $g;",
            "$f=function() use (&$n) {};",
            "echo $_GET;",
            "$key();",
        ] {
            let oa = body(&format!("$n=1; $key=2; {stmt}"));
            let all = mask_low(oa.vars.len());
            assert_eq!(oa.rc_slot_mask & all, all, "{stmt}");
        }
        let main = file("<?php $n=1;");
        assert_eq!(main.main.rc_slot_mask & 1, 1);
    }
}
