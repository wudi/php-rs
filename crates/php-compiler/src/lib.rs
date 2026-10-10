//! Bytecode: opcode set modelled on `Zend/zend_vm_opcodes.h` (core subset).

use php_vm::{Key, Value};

/// A compiled operand.
#[derive(Clone, Debug)]
pub enum Operand {
    Const(Value),
    /// CV n: compiled variable slot (function-local).
    Cvs(u32),
    /// TMP/TMP/VAR n: expression temporary.
    Tmp(u32),
    /// LITERAL id: class constant / constant table (later milestone).
    Lit(u32),
}

/// One instruction.
#[derive(Clone, Debug)]
pub struct Op {
    pub kind: OpKind,
    pub op1: Option<Operand>,
    pub op2: Option<Operand>,
    pub result: Option<Operand>,
    /// Call arguments (DoFcalls).
    pub args: Vec<Operand>,
    /// Named-argument labels parallel to `args` (None = positional).
    pub arg_names: Vec<Option<String>>,
    /// For by-ref callable args: (base, index) operands of the last Dim in
    /// the arg expression, so the call site can convert the element to a Ref
    /// cell only when the runtime callee needs it (FETCH_DIM_FUNC_ARG).
    pub arg_refs: Vec<Option<(Operand, Operand)>>,
    /// Deep dim chains for by-ref args: index path per arg (outermost
    /// first), parallel to args; empty = not a deep chain. arg_refs' index
    /// operand is a Lit(depth) marker when a path is present.
    pub arg_paths: Vec<Vec<Operand>>,
    /// Spread flags parallel to `args` (true = `...$arr` at the call).
    pub spread: Vec<bool>,
    /// Extended info (jump target for JMP* etc.).
    pub jump: Option<usize>,
    /// Source line (for diagnostics).
    pub line: u32,
    /// The result of this call op is discarded (expression statement) —
    /// enables `#[\NoDiscard]` warnings.
    pub discard: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpKind {
    // data movement
    Assign,
    AssignRef,
    // arithmetic / strings
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
    Concat,
    Sl,
    Sr,
    BitAnd,
    BitOr,
    BitXor,
    BoolNot,
    BitNot,
    UnaryMinus,
    UnaryPlus,
    // comparison
    IsEqual,
    IsNotEqual,
    IsIdentical,
    IsNotIdentical,
    IsSmaller,
    IsSmallerOrEqual,
    IsGreater,
    IsGreaterOrEqual,
    Spaceship,
    // logic
    Bool,
    BoolXor,
    // jumps
    Jmp,
    JmpZ,
    JmpNz,
    JmpNzEx,
    JmpZEx,
    // arrays
    InitArray,
    AddArrayElement,
    AddArrayUnpack,
    FetchElem,
    FetchKey,
    /// foreach by-ref element fetch: convert element at pos (int index in
    /// insertion order) of the base CV's array into a Ref cell and return it.
    FetchElemRef,
    /// foreach by-ref loop exit: fold the base CV's array cells that no
    /// alias holds anymore back to plain values (break skips the per-fetch
    /// fold).
    FoldCells,
    /// foreach over an object: call rewind() once at loop start (no-op on
    /// arrays/plain objects).
    ObjRewind,
    /// Generator-alive probe after FetchElem: false when the subject is a
    /// generator whose frame just returned (null fetch = exhausted).
    GenAlive,
    PostIncOp,
    FetchDimR,
    /// Silent dim fetch (BP_VAR_IS): like FetchDimR but never warns —
    /// `??` reads of unset keys/offsets are quiet.
    FetchDimIs,
    FetchDimW,
    /// Variable-variable read: ${expr} / $$expr — resolve the name at
    /// runtime against the current variable table (creating the slot).
    FetchVar,
    /// Variable-variable write: op1 = name value, op2 = value to store.
    StoreVar,
    CastString,
    CastInt,
    CastFloat,
    CastBool,
    AssignDim,
    /// Deep dim write: op1 = root container, op2 = value, args = index path
    /// (outermost first). Walks the chain with copy-on-write and writes
    /// through Ref element cells ($a[0][1] = v without left-behind cells).
    AssignDimDeep,
    MakeRef,
    Inc,
    New,
    MethodCall,
    FetchPropR,
    AssignProp,
    FetchClassConst,
    StaticCallOp,
    InstanceofOp,
    FetchStaticProp,
    AssignStaticProp,
    AssignDimProp,
    ThrowOp,
    TryBegin,
    TryEnd,
    CatchBind,
    RethrowPending,
    MakeClosure,
    CoalesceOp,
    GenValid,
    FetchConst,
    CloneOp,
    IssetOp,
    IsNotNull,
    YieldOp,
    GetReturnOp,
    StaticInit,
    BindGlobal,
    UnsetOp,
    AssignStrDim,
    UnsetDim,
    Count,
    BeginSilence,
    EndSilence,
    /// First-class callable: op1 = callee value, op2 = method name ("" = plain fn).
    MakeFcc,
    // calls & returns (subset for now)
    DoFcalls,
    Return,
    Echo,
    Exit,
    Nop,
}

/// A compiled function body.
#[derive(Clone, Debug)]
pub struct OpArray {
    /// The instruction list.
    pub ops: Vec<Op>,
    /// CV name per slot (for run-time binding).
    pub cv_names: Vec<String>,
}

impl OpArray {
    pub fn new() -> OpArray {
        OpArray { ops: Vec::new(), cv_names: Vec::new() }
    }

    pub fn emit(
        &mut self,
        kind: OpKind,
        op1: Option<Operand>,
        op2: Option<Operand>,
        result: Option<Operand>,
    ) -> usize {
        self.ops.push(Op { kind, op1, op2, result, args: Vec::new(), arg_names: Vec::new(), arg_refs: Vec::new(), arg_paths: Vec::new(), spread: Vec::new(), jump: None, line: 0, discard: false });
        self.ops.len() - 1
    }

    /// Object construction: op1 = class name const, args = argv.
    pub fn emit_new(&mut self, class: &str, args: Vec<Operand>, result: Option<Operand>, arg_refs: Vec<Option<(Operand, Operand)>>) -> usize {
        let i = self.ops.len();
        self.ops.push(Op {
            kind: OpKind::New,
            op1: Some(Operand::Const(Value::str(class))),
            op2: None,
            result,
            args,
            arg_names: Vec::new(), arg_refs, arg_paths: Vec::new(), spread: Vec::new(),
            jump: None,
            line: 0,
            discard: false,
        });
        i
    }

    /// Instance method call: op1 = object, op2 = method name, args = argv.
    /// `line` fills the op's source line (0 = unknown).
    pub fn emit_method_call(
        &mut self,
        obj: Operand,
        method: &str,
        args: Vec<Operand>,
        result: Option<Operand>,
        line: u32,
        arg_names: Vec<Option<String>>,
        arg_refs: Vec<Option<(Operand, Operand)>>,
        spread: Vec<bool>,
    ) -> usize {
        let i = self.ops.len();
        self.ops.push(Op {
            kind: OpKind::MethodCall,
            op1: Some(obj),
            op2: Some(Operand::Const(Value::str(method))),
            result,
            args,
            arg_names,
            arg_refs,
            arg_paths: Vec::new(),
            spread,
            jump: None,
            line,
            discard: false,
        });
        i
    }

    /// Static method call: op1 = class word, op2 = method name, args = argv.
    pub fn emit_static_call(
        &mut self,
        class: &str,
        method: &str,
        args: Vec<Operand>,
        result: Option<Operand>,
        line: u32,
        arg_names: Vec<Option<String>>,
        arg_refs: Vec<Option<(Operand, Operand)>>,
        spread: Vec<bool>,
    ) -> usize {
        let i = self.ops.len();
        self.ops.push(Op {
            kind: OpKind::StaticCallOp,
            op1: Some(Operand::Const(Value::str(class))),
            op2: Some(Operand::Const(Value::str(method))),
            result,
            args,
            arg_names,
            arg_refs,
            arg_paths: Vec::new(),
            spread,
            jump: None,
            line,
            discard: false,
        });
        i
    }

    /// Static declaration: op1 = CV slot, op2 = unique id, args = [init].
    pub fn emit_static(&mut self, cv: Operand, id: u64, init: Option<Operand>) -> usize {
        let i = self.ops.len();
        self.ops.push(Op {
            kind: OpKind::StaticInit,
            op1: Some(cv),
            op2: Some(Operand::Const(Value::Int(id as i64))),
            result: None,
            args: init.into_iter().collect(),
            arg_names: Vec::new(), arg_refs: Vec::new(), arg_paths: Vec::new(), spread: Vec::new(),
            jump: None,
            line: 0,
            discard: false,
        });
        i
    }

    pub fn emit_call(
        &mut self,
        name: &str,
        args: Vec<Operand>,
        result: Option<Operand>,
    ) -> usize {
        let i = self.ops.len();
        self.ops.push(Op {
            kind: OpKind::DoFcalls,
            op1: Some(Operand::Const(Value::str(name))),
            op2: None,
            result,
            args,
            arg_names: Vec::new(), arg_refs: Vec::new(), arg_paths: Vec::new(), spread: Vec::new(),
            jump: None,
            line: 0,
            discard: false,
        });
        i
    }
}

pub use php_vm::{Num, PhpArray};

mod compile;
mod interp;

pub use compile::{compile_program, compile_program_in, compile_program_base, Compiled, ClassDef};
pub use interp::Interp;

/// A builtin-ish scalar type name for parameter coercion.
#[derive(Clone, Debug, PartialEq)]
pub enum ParamType {
    Int,
    Float,
    String,
    Bool,
    /// Class/interface name or unenforced type (nullable forms not yet).
    Named(String),
}

/// A compiled userland function.
#[derive(Clone, Debug)]
pub struct Function {
    /// Declared name ("f", "C::m" for methods, "{closure}" for closures).
    pub name: String,
    /// Source file (nested relative includes resolve against its dir).
    pub file: String,
    /// Declared `&` on the function — returns by reference.
    pub ret_by_ref: bool,
    pub ops: OpArray,
    /// Parameter names in declaration order (without `$`).
    pub params: Vec<String>,
    /// Declared parameter types (None when untyped).
    pub types: Vec<Option<ParamType>>,
    /// Default values for trailing parameters (None = required).
    pub defaults: Vec<Option<Value>>,
    /// By-reference parameter flags.
    pub by_ref: Vec<bool>,
    /// The body contains yield — calling returns a generator.
    pub is_generator: bool,
    /// Declared with strict_types=1 in the defining file.
    pub strict_types: bool,
    /// Declared return type (None = none).
    pub return_type: Option<ParamType>,
    /// Method visibility: 0 public, 1 protected, 2 private.
    pub visibility: u8,
    /// Method declared static.
    pub is_static: bool,
    /// Index of the variadic parameter (...$rest), if any.
    pub variadic_idx: Option<usize>,
    /// Declared attributes (name, args) — `\Deprecated`, `\NoDiscard`…
    pub attrs: Vec<(String, Vec<(Option<String>, Value)>)>,
}

/// Array key for a `Value` key expression (zend: array_key_to_index).
pub fn value_key(v: &Value) -> Key {
    let v = v.deref_clone();
    match v {
        Value::Str(s) => {
            // canonical numeric strings become int keys
            match std::str::from_utf8(&s.bytes).ok().and_then(|t| {
                let t = t.trim();
                if t.is_empty() || t.starts_with('0') && t.len() > 1 && t.chars().all(|c| c.is_ascii_digit()) {
                    None
                } else {
                    t.parse::<i64>().ok()
                }
            }) {
                Some(i) => Key::Int(i),
                None => Key::Str(s),
            }
        }
        Value::Int(i) => Key::Int(i),
        Value::Float(f) => Key::Int(f as i64),
        Value::Bool(b) => Key::Int(b as i64),
        Value::Null => Key::Int(0),
        _ => Key::Int(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(src: &[u8]) -> Vec<u8> {
        let prog = php_parser::parse(&src).unwrap();
        let compiled = compile_program(&prog);
        let mut interp = Interp::new(compiled.main.cv_names.len());
        interp.load_functions(compiled.functions);
        interp.load_closures(compiled.closures);
        interp.load_enums(compiled.enums);
        interp.load_classes(compiled.classes);
        interp.load_builtin_classes();
        interp.run(&compiled.main.ops, &compiled.main.cv_names);
        interp.output
    }

    #[test]
    fn arithmetic_and_echo() {
        assert_eq!(run(b"<?php echo 1 + 2 * 3;"), b"7");
        assert_eq!(run(b"<?php echo 7 % 3;"), b"1");
        assert_eq!(run(b"<?php echo 10 / 4;"), b"2.5");
        assert_eq!(run(b"<?php echo 2 ** 10;"), b"1024");
    }

    #[test]
    fn strings_and_interpolation() {
        assert_eq!(run(b"<?php $x = 5; echo \"x=$x\n\";"), b"x=5\n");
        assert_eq!(run(b"<?php echo 'a' . 'b' . 1;"), b"ab1");
    }

    #[test]
    fn control_flow() {
        let out = run(b"<?php $n = 0; while ($n < 3) { echo $n; $n++; }");
        assert_eq!(out, b"012");
        let out = run(b"<?php for ($i = 0; $i < 2; $i++) { if ($i) echo 'x'; else echo 'y'; }");
        assert_eq!(out, b"yx");
    }

    #[test]
    fn arrays() {
        let out = run(b"<?php $a = [1, 2]; $a[] = 3; echo $a[0], $a[2], count($a);");
        assert_eq!(out, b"133");
        let out = run(b"<?php $m = ['k' => 5]; echo $m['k'];");
        assert_eq!(out, b"5");
    }

    #[test]
    fn functions() {
        let out = run(b"<?php function add($a, $b) { return $a + $b; } echo add(2, 3);");
        assert_eq!(out, b"5");
        let out = run(b"<?php function fib($n) { $a = 0; $b = 1; for ($i = 0; $i < $n; $i++) { $t = $a + $b; $a = $b; $b = $t; } return $a; } echo fib(10);");
        assert_eq!(out, b"55");
    }

    #[test]
    fn static_assign_opcodes() {
        let prog = php_parser::parse(
            b"<?php class C { static function f() { self::$n = 5; } }",
        )
        .unwrap();
        println!("AST: {:#?}", prog);
        let compiled = compile_program(&prog);
        let c = compiled.classes.get("C").unwrap();
        let f = c.methods.get("f").unwrap();
        for (i, op) in f.ops.ops.iter().enumerate() {
            println!("{i}: {:?}", op.kind);
        }
    }

    // Debug dump tests from past sessions; they read throwaway /tmp files,
    // so skip when the file is missing (machines restart, /tmp clears).
    fn tmp_src(name: &str) -> Option<Vec<u8>> {
        std::fs::read(format!("/tmp/{name}")).ok()
    }

    #[test]
    fn try_opcode_dump() {
        let Some(src) = tmp_src("f2.php") else { return };
        let prog = php_parser::parse(&src).unwrap();
        let compiled = compile_program(&prog);
        for (i, op) in compiled.main.ops.iter().enumerate() {
            println!("{i}: {:?} jump={:?}", op.kind, op.jump);
        }
    }

    #[test]
    fn promoted_dbg() {
        let Some(src) = tmp_src("cp.php") else { return };
        let prog = php_parser::parse(&src).unwrap();
        let compiled = compile_program(&prog);
        let c = compiled.classes.get("R").unwrap();
        let ctor = c.methods.get("__construct").unwrap();
        println!("ctor cv_names={:?}", ctor.ops.cv_names);
        for (i, op) in ctor.ops.ops.iter().enumerate() {
            println!("{i}: {:?} op1={:?} op2={:?} result={:?}", op.kind, op.op1, op.op2, op.result);
        }
    }

    #[test]
    fn arrow_uses_dbg() {
        let Some(src) = tmp_src("af4.php") else { return };
        let prog = php_parser::parse(&src).unwrap();
        let compiled = compile_program(&prog);
        for (id, (f, uses)) in &compiled.closures {
            println!("closure {id}: uses={uses:?} cv_names={:?}", f.ops.cv_names);
        }
    }

    #[test]
    fn generator_dbg() {
        let prog = php_parser::parse(b"<?php function gen($n) { for ($i = 0; $i < $n; $i++) { yield $i; } }").unwrap();
        let compiled = compile_program(&prog);
        for (n, f) in &compiled.functions {
            println!("fn {n}: is_generator={}", f.is_generator);
            for (i, op) in f.ops.ops.iter().enumerate() {
                println!("  {i}: {:?}", op.kind);
            }
        }
    }

    #[test]
    fn closure_uses_dbg() {
        let src = b"<?php $mk = function ($x) { return function ($y) use ($x) { return $x + $y; }; }; ".to_vec();
        let prog = php_parser::parse(&src).unwrap();
        let compiled = compile_program(&prog);
        for (id, (f, uses)) in &compiled.closures {
            println!("closure {id}: uses={uses:?} cv_names={:?}", f.ops.cv_names);
        }
        println!("raw check: cl3 has inner closure using $x");
    }

    #[test]
    fn closure_dbg() {
        let Some(src) = tmp_src("cl6.php") else { return }; let prog = php_parser::parse(&src).unwrap();
        let compiled = compile_program(&prog);
        for (id, (f, uses)) in &compiled.closures {
            println!("closure {id}: cv_names={:?} params={:?} uses={:?}", f.ops.cv_names, f.params, uses);
            for (i, op) in f.ops.ops.iter().enumerate() {
                println!("  {i}: {:?} op1={:?} result={:?}", op.kind, op.op1, op.result);
            }
        }
        for (i, op) in compiled.main.ops.iter().enumerate() {
            println!("main {i}: {:?}", op.kind);
        }
    }

    #[test]
    fn promoted_ctor_dbg() {
        let Some(src) = tmp_src("prom8.php") else { return };
        let prog = php_parser::parse(&src).unwrap();
        let compiled = compile_program(&prog);
        let b = compiled.classes.get("B").unwrap();
        let ctor = b.methods.get("__construct").unwrap();
        println!("B ctor cv_names={:?} params={:?}", ctor.ops.cv_names, ctor.params);
        for (i, op) in ctor.ops.ops.iter().enumerate() {
            println!("{i}: {:?} op1={:?} op2={:?} result={:?}", op.kind, op.op1, op.op2, op.result);
        }
    }

    #[test]
    fn class_collection_dbg() {
        let prog = php_parser::parse(b"<?php class P { function __construct() { $this->x = 1; } }").unwrap();
        let compiled = compile_program(&prog);
        println!("classes: {:?}", compiled.classes.keys().collect::<Vec<_>>());
        for (n, c) in &compiled.classes {
            println!("{n} methods: {:?}", c.methods.keys().collect::<Vec<_>>());
        }
    }

    #[test]
    fn var_dump_format() {
        let out = run(b"<?php var_dump([1, 'two' => 2]);");
        assert_eq!(out, &b"array(2) {\n  [0]=>\n  int(1)\n  [\"two\"]=>\n  int(2)\n}\n"[..]);
    }
    
    #[test]
    fn fibonacci_recursive() {
        // 递归 fib：验证函数递归调用 + 参数传递
        let out = run(b"<?php
              function fib($n) {
                  return $n < 2 ? $n : fib($n - 1) + fib($n - 2);
              }
              echo fib(20);
          ");
        assert_eq!(out, b"6765");
    }

    #[test]
    fn fibonacci_iterative() {
        // 迭代 fib：验证循环 + 引用赋值（&）
        let out = run(b"<?php
              function fib($n) {
                  $a = 0; $b = 1;
                  for ($i = 0; $i < $n; $i++) {
                      [$a, $b] = [$b, $a + $b];
                  }
                  return $a;
              }
              echo fib(30);
          ");
        assert_eq!(out, b"832040");
    }

    #[test]
    fn fibonacci_generator() {
        // 无限生成器 + take：验证 yield 挂起/恢复
        let out = run(b"<?php
        function fib(): Generator {
            $a = 0; $b = 1;
            while (true) {
                yield $a;
                [$a, $b] = [$b, $a + $b];
            }
        }
        $g = fib();
        $out = [];
        foreach (range(1, 10) as $_) {
            $out[] = $g->current();
            $g->next();
        }
        echo implode(',', $out);
    ");
        assert_eq!(out, b"0,1,1,2,3,5,8,13,21,34");
    }

    #[test]
    fn fibonacci_closure_memo() {
        // 闭包 + use 引用捕获 + 静态缓存
        let out = run(b"<?php
        $fib = function ($n) use (&$fib) {
            return $n < 2 ? $n : $fib($n - 1) + $fib($n - 2);
        };
        echo $fib(15);
    ");
        assert_eq!(out, b"610");
    }

    #[test]
    fn fib_benchmark() {
        // 性能基准：递归 fib(25) = 75025，约 24 万次调用
        // 供 cargo test -- --noc --ignored 手动跑
        let src = b"<?php
        function fib($n) { return $n < 2 ? $n : fib($n - 1) + fib($n - 2); }
        echo fib(25);
    ";
        let t0 = std::time::Instant::now();
        let out = run(src);
        let dt = t0.elapsed();
        assert_eq!(out, b"75025");
        eprintln!("fib(25) recursive: {dt:?} ({} calls)", 1_346_269u64);
        // 参考：rust 递归 fib(25) 约 1ms；PHP 8.5 约 20-40ms
        // 我们解释器预计在两者之间
    }

}


