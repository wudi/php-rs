//! Baseline JIT for pure functions over numbers, booleans and strings.
//!
//! A function is compiled when its whole body is a closed computation over
//! its untyped by-value parameters: integer/float/boolean arithmetic,
//! comparisons, string concatenation, indexed local arrays, assignment to its
//! own variables, branches, and calls to itself or to other compiled
//! functions. Every slot then holds an `int`, a `bool`, a `float`, a `string`
//! pointer or an array pointer (all-int or all-string elements), so a slot is a
//! plain `i64` and the tag is derived statically at each program point.
//!
//! A call to another function goes through a per-op-array table of callee
//! descriptors, resolved by name on the first compiled invocation (a function
//! may be declared after its caller). An unresolvable callee leaves its entry
//! empty and the call site deoptimises. Each site also carries the tags its
//! arguments have there, and the callee is compiled for exactly that
//! signature, so a string, bool or float crosses a compiled call as itself.
//! The callee is compiled before the caller's tags are finalised, so the
//! caller knows the tag its call returns (an int, bool, float or string) and
//! the result flows on with that tag. A callee that cannot be compiled yet, or
//! that may return null, leaves its site unresolved and the call deoptimises.
//!
//! Anything the compiled subset cannot represent deoptimises the whole call
//! back to the interpreter: an array argument, an overflow, an integer
//! division that is not exact (PHP makes it a float), a zero divisor (PHP
//! throws), a NaN in a boolean context (the cast warns), a null returned by a
//! call, a read of a missing array key (PHP warns), or the native depth cap.
//! That is sound because a compiled body is side-effect free until it returns
//! - it reads no globals, allocates only in the invocation's own arena and
//! calls only compiled pure functions - so the interpreter re-runs it to the
//! same effect.
//!
//! The static tag analysis is what keeps `true` and `1` apart: PHP's `===`,
//! `return` and `++` distinguish them even though both are one machine word.
//!
//! A loop back edge polls the interpreter's safepoint, so a long compiled loop
//! still answers a queued signal or the execution timer.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};

use cranelift::codegen::ir::{StackSlot, UserFuncName};
use cranelift::jit::{JITBuilder, JITModule};
use cranelift::module::{Linkage, Module, default_libcall_names};
use cranelift::prelude::*;

use crate::array::{Key, ZArray};
use crate::func::Func;
use crate::opcode::{OpArray, Opcode, Operand};
use crate::zval::{ZStr, Zval};

/// Native entry sentinels. A code address is at least 4-byte aligned, so it
/// never collides with either; 0 means no variant has been compiled yet.
pub(crate) const INELIGIBLE: usize = 1;

/// Most parameters a compiled function may take (the caller builds the
/// argument vector on its stack).
pub(crate) const MAX_ARGS: usize = 8;

/// Result of a compiled call: an int in `out`, "run this call in the
/// interpreter", "returned null", a bool (0/1) in `out`, the bits of an `f64`
/// in `out`, or a `*const ZStr` in `out`.
const ST_INT: u32 = 0;
// Native return statuses at or above this value trigger interpreter replay.
const ST_DEOPT: u32 = 7;
const DEOPT_DEPTH: u32 = 8;
const DEOPT_SAFEPOINT: u32 = 9;
const DEOPT_OPERAND: u32 = 10;
const DEOPT_ARITHMETIC: u32 = 11;
const DEOPT_ACCESS: u32 = 12;
const DEOPT_CALLEE: u32 = 13;
const DEOPT_CONVERSION: u32 = 14;
const DEOPT_CODES: [u32; 8] = [
    ST_DEOPT,
    DEOPT_DEPTH,
    DEOPT_SAFEPOINT,
    DEOPT_OPERAND,
    DEOPT_ARITHMETIC,
    DEOPT_ACCESS,
    DEOPT_CALLEE,
    DEOPT_CONVERSION,
];
const ST_NULL: u32 = 2;
const ST_BOOL: u32 = 3;
const ST_FLOAT: u32 = 4;
const ST_STR: u32 = 5;
/// a `*const Rc<ZArray>` in `out`, cloned before the arena is dropped
const ST_ARR: u32 = 6;

/// A call site whose result the body discards accepts any return tag.
const RET_ANY: u16 = u16::MAX;

/// Native recursion is capped well below the process stack; past the cap the
/// call deoptimises and the interpreter applies its own limit.
const MAX_DEPTH: i64 = 8000;

/// Consecutive deopts after which the call site stops entering the compiled
/// body. A deopt replays the call from the start in the interpreter, so a
/// function that always bails out late (a value that divides to a float, say)
/// would otherwise cost the JIT run *and* the interpreted run on every call.
/// A success resets the count, so a function that only deopts for some inputs
/// keeps its compiled body.
const DEOPT_LIMIT: u32 = 4;

/// Possible tags of a slot: the bit set says which values may be there.
/// `M_UNDEF` is part of the set so that "may be uninitialized" survives a
/// merge, which is what makes a read of an unset variable reject the function
/// instead of silently reading 0. A read whose set is not a single tag is
/// rejected too: a slot always holds one `i64`, and its tag is what tells the
/// code whether that word is an int or the bits of a double.
const M_UNDEF: u16 = 1;
const M_INT: u16 = 2;
const M_BOOL: u16 = 4;
const M_FLOAT: u16 = 8;
const M_STR: u16 = 16;
/// An array whose elements are all ints: an element read is an int, so it
/// needs no tag of its own. A store of anything else makes the function
/// ineligible rather than widening this tag.
const M_ARR: u16 = 32;
/// The same for an array whose elements are all strings: an element read is
/// the pointer to a `ZStr`, which the ops that take strings already handle.
const M_ARR_STR: u16 = 64;

/// An empty array literal: which tag it takes for its elements is decided by
/// the first store into it, so `write_tags` refines it there.
const M_ARR_ANY: u16 = 128;

/// Null has no word: the slot carries 0 and the tag says what it means. It is
/// not a parameter type, so it only reaches a slot from a literal or a cast.
const M_NULL: u16 = 256;

/// A node of the program's one arena class: a pointer to its property words.
/// Word 0 is null (`$node->l` of a leaf), so the tag covers "object or null"
/// and `=== null` is a word test. This tag only exists in whole-program mode,
/// where the entry point is compiled too and the nodes never reach a `Zval`.
const M_OBJ: u16 = 512;

/// A scalar node property that no store has reached yet: its word is 0, which
/// is the same word an int 0 has. The bit follows the value through copies so
/// that the uses where null and 0 differ (text, keys, arguments) reject the
/// body, while the uses where they agree (arithmetic, truthiness, `== null`)
/// read it as the scalar.
const M_NULLISH: u16 = 1024;

/// A number whose kind is only known at run time: PHP's `int / int` is an int
/// when the quotient is exact and a float otherwise. The word is the int, or
/// the bits of the double, exactly like the single-tag forms; the kind travels
/// in a companion slot, so the ops that accept `M_NUM` pass it to their helper
/// at run time. Everything else (arithmetic, calls, returns, keys) needs one
/// static tag and rejects the body, which then retries without this tag.
const M_NUM: u16 = 2048;

/// Marks a signature as belonging to whole-program mode (the entry point and
/// every function it calls). It sits past the last 4-bit parameter field, so
/// `tags_of` ignores it while the variant cache keeps it separate: an
/// interpreter call site can never share a node-mode variant.
const PROG_BIT: u64 = 1 << 60;

/// The tag of one element of an array with this tag, if the subset can hold
/// it. An empty array has no element tag yet.
fn elem_tag(t: u16) -> Option<u16> {
    match t {
        M_ARR => Some(M_INT),
        M_ARR_STR => Some(M_STR),
        _ => None,
    }
}

/// Whether this tag holds an array pointer (any element kind, or none yet).
fn is_array(t: u16) -> bool {
    elem_tag(t).is_some() || t == M_ARR_ANY
}

/// The array a stored-into slot holds, when there is exactly one such tag.
/// `M_UNDEF` is ignored: a store makes the array first (auto-vivification), so
/// a slot that may still be unset is a valid container; so is `M_ARR_ANY` next
/// to a definite element kind, which says the same thing about it.
fn array_tag(t: u16) -> Option<u16> {
    match t & !(M_UNDEF | M_ARR_ANY) {
        0 => Some(M_ARR_ANY),
        M_ARR => Some(M_ARR),
        M_ARR_STR => Some(M_ARR_STR),
        _ => None,
    }
}

/// Whether this is one value kind, which is what a slot's word can hold.
fn is_single(t: u16) -> bool {
    matches!(
        t,
        M_INT | M_BOOL | M_FLOAT | M_STR | M_ARR | M_ARR_STR | M_ARR_ANY | M_OBJ | M_NUM
    )
}

/// Ops that know how to use a null operand (see `zval_word`, `truthy`,
/// `binop` and the cast lowering).
fn null_ok(inst: &Inst) -> bool {
    match *inst {
        Inst::Copy { .. }
        | Inst::Assign { .. }
        | Inst::Return { .. }
        | Inst::Cast { .. }
        | Inst::JmpIf { .. }
        | Inst::JmpEx { .. }
        | Inst::JmpSet { .. }
        | Inst::Echo { .. }
        | Inst::RopeInit { .. }
        | Inst::RopeAdd { .. }
        | Inst::IssetEmpty { .. }
        | Inst::IssetDim { .. }
        | Inst::TypeCheck { .. }
        | Inst::Send { .. } => true,
        // arithmetic, concat and `<=>` use null as 0 / the empty string;
        // every other binary op and every unary op deopts to the interpreter
        Inst::Bin { op, .. } => matches!(
            op,
            Opcode::Add
                | Opcode::Sub
                | Opcode::Mul
                | Opcode::Div
                | Opcode::Mod
                | Opcode::Concat
                | Opcode::IsEqual
                | Opcode::IsNotEqual
                | Opcode::IsIdentical
                | Opcode::IsNotIdentical
                | Opcode::IsSmaller
                | Opcode::IsSmallerOrEqual
                | Opcode::Spaceship
                | Opcode::BoolXor
        ),
        Inst::Un {
            op: Opcode::Bool | Opcode::BoolNot,
            ..
        } => true,
        Inst::AssignOp { op, .. } => matches!(
            op,
            Opcode::Add | Opcode::Sub | Opcode::Mul | Opcode::Div | Opcode::Mod | Opcode::Concat
        ),
        _ => false,
    }
}

/// The slot a store auto-vivifies, which is written rather than read.
fn container_of(inst: &Inst) -> Option<u32> {
    match *inst {
        Inst::ArrPush { arr, .. } | Inst::ArrSet { arr, .. } | Inst::ArrSetOp { arr, .. } => {
            Some(arr)
        }
        _ => None,
    }
}

/// A compiled call target: its entry point and its own callee table. Tables
/// are allocated when a body is compiled and filled by name on first call, so
/// two mutually recursive functions can point at each other.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct JitDesc {
    entry: usize,
    table: *const JitDesc,
}

impl JitDesc {
    /// An entry no compiled call site may use: the lowering checks `entry >
    /// INELIGIBLE` and deoptimises otherwise.
    const EMPTY: JitDesc = JitDesc {
        entry: INELIGIBLE,
        table: std::ptr::null(),
    };
}

/// `extern "C" fn(args, out, depth, vm, polls, callees, arena) -> u32`
type JitFn = unsafe extern "C" fn(
    *const i64,
    *mut i64,
    u32,
    *mut crate::vm::Vm,
    *mut u32,
    *const JitDesc,
    *mut Arena,
) -> u32;

/// How much one native call may allocate before it gives up. The arena only
/// grows: a loop that discards a value every iteration (`$s = "x" . $i;`)
/// holds all of them here, where the interpreter would have freed each one, so
/// a runaway arena deoptimises and the interpreter replays the call, keeping
/// the program's memory use - and PHP's memory-limit behaviour - the same.
const ARENA_BUDGET: usize = 8 << 20;

/// The interpreter's post-opcode safepoint, polled from compiled loop back
/// edges every [`crate::timer::POLL_INTERVAL`] iterations. A queued signal or
/// a fired execution deadline has to be reported at an opcode, which only the
/// interpreter can do, so answering nonzero deoptimises the call and replays
/// it there. The same poll bounds the arena.
unsafe extern "C" fn safepoint(vm: *const crate::vm::Vm, arena: *const Arena) -> i32 {
    let vm = unsafe { &*vm };
    let over = unsafe { &*arena }.over;
    (over | crate::builtins::pcntl::interrupt_queued() | (vm.timer.armed() && vm.timer.expired()))
        as i32
}

/// The values one compiled invocation allocates. The native code moves raw
/// pointers between its slots, so nothing owns them individually: the caller
/// of [`invoke`] drops the arena after the call, which frees everything
/// exactly once - on return, and equally on a deopt, whose replay in the
/// interpreter must not see any lasting effect of the abandoned native run.
#[derive(Default)]
struct Arena {
    /// Strings live in fixed-size chunks, so one allocation serves many; a
    /// slot's pointer stays valid because a chunk never moves.
    strings: Vec<Box<[ZStr; STR_CHUNK]>>,
    /// how many of their entries are in use
    str_used: usize,
    arrays: Vec<Box<Rc<ZArray>>>,
    /// buffers of strings this arena freed, for the next concatenation to
    /// build in: a loop that makes and drops a string per iteration then pays
    /// one allocation per string, not two
    spare: Vec<Vec<u8>>,
    /// Node storage for whole-program mode: fixed-size zeroed chunks. These
    /// bytes are deliberately not counted in `bytes` (the 8 MB budget would
    /// deopt every real tree) nor in the interpreter's heap model; the arena
    /// is internal and freed whole when the compiled entry point returns.
    nodes: Vec<Box<[i64]>>,
    /// words used in the last node chunk, and words one node takes
    node_pos: usize,
    node_words: usize,
    node_count: usize,
    /// `$argc`, and `$argv[i]` parsed as a decimal int (`None` = not one)
    pub(crate) argc: i64,
    argv: Vec<Option<i64>>,
    /// bytes allocated in this arena, checked at each safepoint poll
    bytes: usize,
    /// the peak passed the budget: a rewind restores `bytes`, so the poll
    /// reads this flag instead of the current total
    over: bool,
    /// what compiled `echo`s produced, handed to the output on return.
    /// shortcut: an output handler sees one flush per compiled call, not one
    /// per `echo`; nothing user-visible can run between them, so only a
    /// handler that counts its own invocations could tell
    pub(crate) out: Vec<u8>,
}

/// Strings per arena chunk.
const STR_CHUNK: usize = 32;

impl Arena {
    /// Charge an allocation against the budget. A loop's back edge may hand
    /// the same bytes back, so the peak is what the safepoint answers.
    fn charge(&mut self, n: usize) {
        self.bytes += n;
        self.over |= self.bytes > ARENA_BUDGET;
    }

    fn alloc(&mut self, s: ZStr) -> *const ZStr {
        let n = std::mem::size_of::<ZStr>() + s.len();
        self.charge(n);
        if self.str_used == self.strings.len() * STR_CHUNK {
            self.strings
                .push(Box::new(std::array::from_fn(|_| ZStr::empty())));
        }
        let at = self.str_used;
        self.str_used += 1;
        let chunk = &mut self.strings[at / STR_CHUNK];
        chunk[at % STR_CHUNK] = s;
        &chunk[at % STR_CHUNK]
    }

    /// A buffer to build a string in: one freed since the last rewind when
    /// there is one, else a fresh allocation.
    fn buf(&mut self, need: usize) -> Vec<u8> {
        match self.spare.pop() {
            Some(mut v) => {
                v.clear();
                v
            }
            None => Vec::with_capacity(need),
        }
    }

    /// A buffer whose size is not known yet, from the same pool.
    fn spare_buf(&mut self) -> Vec<u8> {
        match self.spare.pop() {
            Some(mut v) => {
                v.clear();
                v
            }
            None => Vec::new(),
        }
    }

    /// Keep a freed string's buffer for the next one. Only a buffer nothing
    /// else holds and of modest size is kept: a shared `Rc` has other owners,
    /// and a big buffer would pin its bytes in the arena.
    fn recycle(&mut self, s: ZStr) {
        /// buffers the arena keeps for reuse
        const SPARE: usize = 16;
        /// largest buffer kept, in bytes
        const MAX: usize = 1 << 12;
        if self.spare.len() < SPARE
            && s.len() <= MAX
            && let Some(v) = s.try_into_vec()
            && v.capacity() <= MAX
        {
            self.spare.push(v);
        }
    }

    /// Free the strings from `n` on: their boxes are reused by the next
    /// iteration, and their `Rc`s drop here.
    fn truncate_strings(&mut self, n: usize) {
        if n >= self.str_used {
            return;
        }
        for i in n..self.str_used {
            let s = std::mem::replace(
                &mut self.strings[i / STR_CHUNK][i % STR_CHUNK],
                ZStr::empty(),
            );
            self.recycle(s);
        }
        // the chunks stay for the next iteration: at most one iteration's
        // worth, and `over` bounds the peak either way
        self.str_used = n;
    }

    /// One slot's reference to an array: the `Rc` lives in a box the arena
    /// owns, so copying it bumps the refcount (and a write then separates)
    /// while the slot stays a plain pointer.
    fn alloc_arr(&mut self, a: Rc<ZArray>) -> *const Rc<ZArray> {
        // the array's own header counts as well: a loop that makes a small
        // array per iteration must reach the budget, not just its box
        let n =
            std::mem::size_of::<Rc<ZArray>>() + std::mem::size_of::<ZArray>() + a.memory_usage();
        self.charge(n);
        let b = Box::new(a);
        let p = &*b as *const Rc<ZArray>;
        self.arrays.push(b);
        p
    }

    /// One zeroed node. `None` past the cap: a tree that large deopts and
    /// replays interpreted rather than trading a wrong answer for speed.
    fn alloc_node(&mut self) -> Option<*mut i64> {
        /// 512 KiB of node words per chunk; the pointer stays valid because a
        /// chunk is never moved or grown.
        const CHUNK: usize = 1 << 16;
        /// 16M nodes bounds this arena at 256 MB for a two-property class.
        const NODE_LIMIT: usize = 16 << 20;
        if self.node_words == 0 || self.node_count >= NODE_LIMIT {
            return None;
        }
        if self.nodes.is_empty() || self.node_pos + self.node_words > CHUNK {
            // the arena's nodes are outside the interpreter's heap model, like
            // Zend's persistent allocations
            let _p = crate::mem::pause();
            self.nodes.push(vec![0i64; CHUNK].into_boxed_slice());
            self.node_pos = 0;
        }
        let at = self.node_pos;
        let chunk = self.nodes.last_mut()?;
        let p = unsafe { chunk.as_mut_ptr().add(at) };
        self.node_pos += self.node_words;
        self.node_count += 1;
        Some(p)
    }
}

/// Record the arena's position at a loop entry (strings, arrays, bytes), so
/// the loop's back edge can free what one iteration allocated.
unsafe extern "C" fn rt_arena_mark(arena: *const Arena, out: *mut usize) {
    let a = unsafe { &*arena };
    unsafe {
        out.write(a.str_used);
        out.add(1).write(a.arrays.len());
        out.add(2).write(a.bytes);
    }
}

/// Free everything the loop allocated since its entry. The ownership analysis
/// (`rewind_sites`) proved that no slot which survives the back edge or leaves
/// the loop refers to one of these values; strings and arrays an interpreter
/// value already holds keep their bytes through their own `Rc`.
unsafe extern "C" fn rt_arena_rewind(arena: *mut Arena, mark: *const usize) {
    let a = unsafe { &mut *arena };
    let (s, r, b) = unsafe { (*mark, *mark.add(1), *mark.add(2)) };
    a.truncate_strings(s);
    a.arrays.truncate(r);
    // a mark recorded before an enclosing loop rewound is behind the arena's
    // accounting, which must not grow
    a.bytes = a.bytes.min(b);
}

/// An empty array for a literal or an `INIT_ARRAY`.
unsafe extern "C" fn rt_arr_new(arena: *mut Arena) -> *const Rc<ZArray> {
    unsafe { &mut *arena }.alloc_arr(Rc::new(ZArray::new()))
}

/// A second slot's reference to an array, as [`rt_copy`] does for a string.
unsafe extern "C" fn rt_arr_copy(arena: *mut Arena, p: *const Rc<ZArray>) -> *const Rc<ZArray> {
    let a = unsafe { &*p }.clone();
    unsafe { &mut *arena }.alloc_arr(a)
}

/// `$a[$k] = $v` / `$a[] = $v`. `make_mut` separates a shared array first,
/// which is what Zend's `SEPARATE_ARRAY` does, so an alias never sees the
/// write. Only int values reach here.
unsafe extern "C" fn rt_arr_set(
    arena: *mut Arena,
    p: *mut Rc<ZArray>,
    ktag: i32,
    key: i64,
    val: i64,
    vtag: i32,
) {
    let shared = Rc::strong_count(unsafe { &*p }) > 1;
    let a = Rc::make_mut(unsafe { &mut *p });
    if shared {
        unsafe { &mut *arena }.charge(a.memory_usage());
    }
    // a string element is the arena's own allocation: the array is kept in
    // that same arena, so it cannot outlive the value it points at
    let v = if vtag as u16 == M_STR {
        Zval::Str(unsafe { (*(val as *const ZStr)).clone() })
    } else if vtag as u16 == M_NULL {
        Zval::Null
    } else {
        Zval::Long(val)
    };
    match ktag as u16 {
        // a string key is the arena's string, normalized like any PHP key
        M_STR => {
            a.set(Key::from_zstr(unsafe { &*(key as *const ZStr) }), v);
        }
        0 => {
            a.push(v);
        }
        _ => {
            a.set(Key::Int(key), v);
        }
    }
}

/// A keyed read. `0` writes the value to `out`; a missing key returns `1` and
/// deoptimises, so the interpreter replays the read and its warning.
unsafe extern "C" fn rt_arr_get(p: *const Rc<ZArray>, key: i64, ktag: i32, out: *mut i64) -> i32 {
    let a = unsafe { &*p };
    let v = if ktag as u16 == M_STR {
        a.get(&Key::from_zstr(unsafe { &*(key as *const ZStr) }))
    } else {
        a.get_int(key)
    };
    match v {
        Some(Zval::Long(v)) => {
            unsafe { *out = *v };
            0
        }
        Some(Zval::Null) => {
            unsafe { *out = 0 };
            0
        }
        // the caller copies it (or only reads it) before the array can change
        Some(Zval::Str(s)) => {
            unsafe { *out = s as *const ZStr as i64 };
            0
        }
        _ => 1,
    }
}

/// `FE_FETCH_R`: take the value at the cursor, advance it, and return `1`; `0`
/// means the array is exhausted and `2` deoptimises (an element that is not a
/// long or a string, or any key kind when `out_key` is null). A null
/// `out_key` is a `foreach` that does not name the key, so the key kind does
/// not matter.
unsafe extern "C" fn rt_arr_next(
    p: *const Rc<ZArray>,
    pos: *mut i64,
    out: *mut i64,
    out_key: *mut i64,
) -> i32 {
    let a = unsafe { &*p };
    let i = a.valid_pos(unsafe { *pos } as usize);
    match a.entry_at(i) {
        None => 0,
        Some((k, v)) => {
            let word = match v {
                Zval::Long(v) => *v,
                Zval::Str(s) => s as *const ZStr as i64,
                _ => return 2,
            };
            match k {
                Key::Int(k) if !out_key.is_null() => unsafe { *out_key = *k },
                Key::Int(_) => {}
                _ if out_key.is_null() => {}
                _ => return 2,
            }
            unsafe {
                *out = word;
                *pos = i as i64 + 1;
            }
            1
        }
    }
}

/// `FETCH_CONSTANT`: read the VM's *current* value of a scalar constant. A
/// constant can be defined in PHP, so its value is read at runtime; `0` writes the word to `out`, `1` deopts when the constant is gone or
/// its type changed (the interpreter then replays the lookup with the exact
/// warning/error for that state). Strings live in the arena so their pointer
/// stays valid for the whole compiled call.
unsafe extern "C" fn rt_fetch_const(
    vm: *const crate::vm::Vm,
    arena: *mut Arena,
    name: *const ZStr,
    tag: i32,
    out: *mut i64,
) -> i32 {
    let vm = unsafe { &*vm };
    let name = unsafe { &*name };
    let Some(c) = vm.find_constant_entry(name.as_bytes()) else {
        return 1;
    };
    let word = match (&c.value, tag as u16) {
        (Zval::Long(x), M_INT) => *x,
        (Zval::Bool(b), M_BOOL) => *b as i64,
        (Zval::Double(f), M_FLOAT) => f.to_bits() as i64,
        (Zval::Str(s), M_STR) => {
            // an independent copy: the arena owns it for the call's lifetime
            let arena = unsafe { &mut *arena };
            arena.alloc(s.clone()) as i64
        }
        (Zval::Null, M_NULL) => 0,
        _ => return 1,
    };
    unsafe { *out = word };
    0
}

/// `global $name` bound into a compiled CV. The JIT slot holds a copy of the
/// value, not the `ZRef` alias the interpreter creates, so this is only sound
/// for a body that never writes that CV; `build()` enforces that. Like
/// `rt_fetch_const`, the value is re-read from the VM's current globals on
/// every call, so a call inside the body cannot leave it stale: no lowered op
/// writes the global table, and a call that could deopts and replays the whole
/// body. A tag mismatch deopts so the interpreter replays with the exact
/// current state.
unsafe extern "C" fn rt_bind_global(
    vm: *const crate::vm::Vm,
    arena: *mut Arena,
    name: *const ZStr,
    tag: i32,
    out: *mut i64,
) -> i32 {
    let vm = unsafe { &*vm };
    let name = unsafe { &*name };
    let Some(v) = vm.var_get(0, name.as_bytes()) else {
        return 1;
    };
    let v = v.deref();
    let word = match (&v, tag as u16) {
        (Zval::Long(x), M_INT) => *x,
        (Zval::Bool(b), M_BOOL) => *b as i64,
        (Zval::Double(f), M_FLOAT) => f.to_bits() as i64,
        (Zval::Str(s), M_STR) => {
            let arena = unsafe { &mut *arena };
            arena.alloc(s.clone()) as i64
        }
        (Zval::Null, M_NULL) => 0,
        (Zval::Arr(a), t) if t == M_ARR || t == M_ARR_STR || t == M_ARR_ANY => {
            // the compiled body assumes this element kind (DimGet reads it as
            // an int or a string word), so a later request whose global holds
            // a different shape must deopt too, not just a different tag
            let now = if a.is_empty() {
                M_ARR_ANY
            } else if a.values().all(|x| matches!(x, Zval::Long(_))) {
                M_ARR
            } else if a.values().all(|x| matches!(x, Zval::Str(_))) {
                M_ARR_STR
            } else {
                return 1;
            };
            if now != t {
                return 1;
            }
            let arena = unsafe { &mut *arena };
            arena.alloc_arr(a.clone()) as i64
        }
        _ => return 1,
    };
    unsafe { *out = word };
    0
}

/// `isset($arr[$k])` / `empty($arr[$k])` for an int/string key. A missing key
/// is a normal result (false / true), not a deopt: unlike a plain read there
/// is no warning to replay. Returns the boolean in `out`, `0` on success;
/// `1` deopts on a key the JIT cannot represent.
unsafe extern "C" fn rt_isset_dim(
    p: *const Rc<ZArray>,
    key: i64,
    ktag: i32,
    empty: i32,
    out: *mut i64,
) -> i32 {
    let a = unsafe { &*p };
    let k = match ktag as u16 {
        M_STR => Key::from_zstr(unsafe { &*(key as *const ZStr) }),
        // bool's word is already 0/1; null/float/resource keys carry
        // deprecations or warnings, so they deopt to the interpreter
        M_INT | M_BOOL => Key::Int(key),
        _ => return 1,
    };
    let yes = match a.get(&k) {
        None => empty != 0,
        Some(v) => {
            let v = v.deref();
            if empty != 0 {
                !crate::vm::ops::truthy(&v)
            } else {
                !v.is_null()
            }
        }
    };
    unsafe { *out = yes as i64 };
    0
}

/// `(int) $f` for a float inside the int range, where the conversion is the
/// same truncation PHP does. A float outside it (or NaN) makes PHP warn and
/// the value is platform-defined, so the cast deoptimises instead.
unsafe extern "C" fn rt_dtoi(f: f64, out: *mut i64) -> i32 {
    if !(f >= -9_223_372_036_854_775_808.0 && f < 9_223_372_036_854_775_808.0) {
        return 1;
    }
    unsafe { *out = f as i64 };
    0
}

/// `$slot .= rhs`: always a fresh string, exactly like [`rt_concat`]. A slot
/// that may share its string with another slot (a copy, an argument buffer, a
/// cast that returns the same pointer) cannot be grown in place, because the
/// refcount would not show that alias; `grow_sites()` rejects those slots and
/// they take this helper. Null deoptimises for the same reason as
/// [`rt_concat`].
unsafe extern "C" fn rt_append(
    vm: *mut crate::vm::Vm,
    arena: *mut Arena,
    p: *const ZStr,
    b: i64,
    tb: i32,
) -> *const ZStr {
    let vm = unsafe { &mut *vm };
    if tb as u16 == M_FLOAT && f64::from_bits(b as u64).is_nan() {
        return std::ptr::null();
    }
    let Some(y) = (unsafe { zval_word(b, tb) }) else {
        return std::ptr::null();
    };
    let Some(y) = vm.to_zstr(&y) else {
        return std::ptr::null();
    };
    let z = unsafe { &*p };
    let arena = unsafe { &mut *arena };
    let mut v = arena.buf(z.len() + y.len());
    v.extend_from_slice(z);
    v.extend_from_slice(&y);
    let s = if z.is_valid_utf8() && y.is_valid_utf8() {
        ZStr::new_valid_utf8(v)
    } else {
        ZStr::new(v)
    };
    arena.alloc(s)
}

/// A literal string's bytes belong to the op array, so the slot takes its own
/// copy (`zend_string_dup`) and a later `.=` may grow it in place.
unsafe extern "C" fn rt_str_copy(arena: *mut Arena, p: *const ZStr) -> *const ZStr {
    let z = unsafe { &*p };
    let arena = unsafe { &mut *arena };
    let mut v = arena.buf(z.len());
    v.extend_from_slice(z);
    let s = if z.is_valid_utf8() {
        ZStr::new_valid_utf8(v)
    } else {
        ZStr::new(v)
    };
    arena.alloc(s)
}

/// `$slot .= rhs` for a slot whose string nothing else holds: Zend's own
/// fast path, `!ZSTR_IS_INTERNED && Z_REFCOUNT == 1`, then
/// `zend_string_extend`. The refcount still sees every holder the compiled
/// subset shares with the interpreter (an array element, a return value), so
/// a shared buffer separates into a copy instead of being mutated under them.
unsafe extern "C" fn rt_append_grow(
    vm: *mut crate::vm::Vm,
    arena: *mut Arena,
    p: *mut ZStr,
    b: i64,
    tb: i32,
) -> *const ZStr {
    let vm = unsafe { &mut *vm };
    if tb as u16 == M_FLOAT && f64::from_bits(b as u64).is_nan() {
        return std::ptr::null();
    }
    // a string operand is its own text, and it is a different value than the
    // slot's own box (`$s .= $s` excludes itself): append its bytes without a
    // refcount round trip
    let scratch;
    let y: &ZStr = if tb as u16 == M_STR && b != p as i64 {
        unsafe { &*(b as *const ZStr) }
    } else {
        let Some(v) = (unsafe { zval_word(b, tb) }) else {
            return std::ptr::null();
        };
        match vm.to_zstr(&v) {
            Some(s) => {
                scratch = s;
                &scratch
            }
            None => return std::ptr::null(),
        }
    };
    let z = unsafe { &mut *p };
    if !z.is_interned() && z.rc_count() == 1 {
        let before = z.len();
        z.append(y);
        let grew = z.len() - before;
        unsafe { &mut *arena }.charge(grew);
        return p;
    }
    let arena = unsafe { &mut *arena };
    let mut v = arena.buf(z.len() + y.len());
    v.extend_from_slice(z);
    v.extend_from_slice(y);
    let s = if z.is_valid_utf8() && y.is_valid_utf8() {
        ZStr::new_valid_utf8(v)
    } else {
        ZStr::new(v)
    };
    arena.alloc(s)
}

/// `echo $v`: the value's text, appended to the invocation's output. Compiled
/// code may deopt and be replayed by the interpreter, and the buffer is
/// dropped with the arena, so the text only reaches the output once the call
/// has really returned. Returns nonzero when the value has no text form.
unsafe extern "C" fn rt_echo(vm: *mut crate::vm::Vm, arena: *mut Arena, v: i64, tag: i32) -> i32 {
    let arena = unsafe { &mut *arena };
    let Some(s) = (unsafe { word_text(&mut *vm, v, tag) }) else {
        return 1;
    };
    arena.charge(s.len());
    arena.out.extend_from_slice(&s);
    0
}

/// The text a scalar converts to, as `zval_get_string` would. `None` is a
/// conversion the subset does not perform: one that warns, or throws.
unsafe fn word_text(vm: &mut crate::vm::Vm, v: i64, tag: i32) -> Option<ZStr> {
    if tag as u16 == M_NULL {
        return Some(ZStr::new(Vec::new()));
    }
    match unsafe { zval_word(v, tag) }? {
        Zval::Str(s) => Some(s),
        z => vm.to_zstr(&z),
    }
}

/// `NEW`: one zeroed node in the arena.
unsafe extern "C" fn rt_obj_new(arena: *mut Arena) -> *mut i64 {
    match unsafe { &mut *arena }.alloc_node() {
        Some(p) => p,
        None => std::ptr::null_mut(),
    }
}

/// `$argc`.
unsafe extern "C" fn rt_argc(arena: *mut Arena) -> i64 {
    unsafe { &*arena }.argc
}

/// `$argv[i]` parsed as a decimal int; `1` when it is missing or is not one.
unsafe extern "C" fn rt_argv(arena: *mut Arena, i: i64, out: *mut i64) -> i32 {
    match usize::try_from(i)
        .ok()
        .and_then(|i| unsafe { &*arena }.argv.get(i))
    {
        Some(Some(v)) => {
            unsafe { *out = *v };
            0
        }
        _ => 1,
    }
}

/// A pure internal call. The word layout is the one the accepted tags give the
/// argument buffer; `INTRINSIC_DEOPT` sends the call back to the interpreter,
/// which performs the conversion or throw this helper does not.
unsafe extern "C" fn rt_intrinsic(
    vm: *mut crate::vm::Vm,
    arena: *mut Arena,
    id: i32,
    args: *const i64,
    out: *mut i64,
) -> i32 {
    let a = unsafe { std::slice::from_raw_parts(args, 2) };
    let v = match id {
        x if x == Intrinsic::Strlen as i32 => unsafe { (&*(a[0] as *const ZStr)).len() as i64 },
        x if x == Intrinsic::Count as i32 => unsafe { (*(a[0] as *const Rc<ZArray>)).len() as i64 },
        x if x == Intrinsic::Hrtime as i32 => {
            let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
            unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
            ts.tv_sec * 1_000_000_000 + ts.tv_nsec
        }
        x if x == Intrinsic::Intdiv as i32 => {
            let (n, d) = (a[0], a[1]);
            if d == 0 || (n == i64::MIN && d == -1) {
                return INTRINSIC_DEOPT as i32;
            }
            n / d
        }
        x if x == Intrinsic::Abs as i32 => {
            // abs(PHP_INT_MIN) is the float 9.22e18
            if a[0] == i64::MIN {
                return INTRINSIC_DEOPT as i32;
            }
            a[0].abs()
        }
        x if x == Intrinsic::Range as i32 => {
            // Long/Long with step 1 cannot warn or throw, so the builtin's own
            // implementation is safe to call; a range long enough to need the
            // memory limit is the interpreter's to build
            let (start, end) = (a[0], a[1]);
            let span = (end as i128 - start as i128).unsigned_abs();
            if span > RANGE_CAP {
                return INTRINSIC_DEOPT as i32;
            }
            let mut argv = [Zval::Long(start), Zval::Long(end)];
            let Zval::Arr(arr) = crate::builtins::array::range(unsafe { &mut *vm }, &mut argv)
            else {
                return INTRINSIC_DEOPT as i32;
            };
            unsafe { &mut *arena }.alloc_arr(arr) as *const Rc<ZArray> as i64
        }
        _ => return INTRINSIC_DEOPT as i32,
    };
    unsafe { *out = v };
    0
}

/// The longest `range()` a native body builds before the interpreter takes
/// over: the native arena is not counted against the PHP memory limit.
const RANGE_CAP: u128 = 1 << 20;

/// `int / int`: PHP's result kind depends on the values, so the helper writes
/// the value word and its tag (`M_INT` or `M_FLOAT`) into a pair. The
/// interpreter still throws on a zero divisor, so that case replays.
unsafe extern "C" fn rt_num_div(a: i64, b: i64, out: *mut i64) -> i32 {
    if b == 0 {
        return 1;
    }
    let (word, t) = if a == i64::MIN && b == -1 {
        // a quotient that does not fit an int is the double PHP returns
        ((-(a as f64)).to_bits() as i64, M_FLOAT)
    } else if a % b == 0 {
        (a / b, M_INT)
    } else {
        ((a as f64 / b as f64).to_bits() as i64, M_FLOAT)
    };
    unsafe {
        *out = word;
        *out.add(1) = t as i64;
    }
    0
}

/// The text `(string)$v` renders without work - an int's digits, a bool's
/// "1", nothing for false or null - appended to `buf`. Any other tag is
/// `None`: the general conversion needs the `Vm`.
fn word_into(buf: &mut Vec<u8>, v: i64, tag: u16) -> Option<()> {
    match tag {
        M_INT => buf.extend_from_slice(itoa::Buffer::new().format(v).as_bytes()),
        M_BOOL if v != 0 => buf.push(b'1'),
        M_BOOL | M_NULL => {}
        _ => return None,
    }
    Some(())
}

/// `ROPE_INIT`: the operand's text, for the rope the following `ROPE_ADD`s
/// extend. A string operand already is its own text, and compiled code never
/// rewrites one in place, so it is shared rather than copied.
unsafe extern "C" fn rt_rope(
    vm: *mut crate::vm::Vm,
    arena: *mut Arena,
    v: i64,
    tag: i32,
) -> *const ZStr {
    let t = tag as u16;
    if t == M_STR {
        return v as *const ZStr;
    }
    // Formatting straight into a pooled buffer skips the `String` the
    // general path allocates per conversion.
    let mut buf = unsafe { &mut *arena }.spare_buf();
    if word_into(&mut buf, v, t).is_none() {
        return match unsafe { word_text(&mut *vm, v, tag) } {
            Some(s) => unsafe { &mut *arena }.alloc(s),
            None => std::ptr::null(),
        };
    }
    let s = ZStr::new(buf);
    unsafe { &mut *arena }.alloc(s)
}

/// The scalar a slot word holds, for a runtime helper. `None` is a tag a slot
/// never carries at a helper call.
unsafe fn zval_word(word: i64, tag: i32) -> Option<Zval> {
    Some(match tag as u16 {
        M_INT => Zval::Long(word),
        M_BOOL => Zval::Bool(word != 0),
        M_FLOAT => Zval::Double(f64::from_bits(word as u64)),
        M_STR => Zval::Str(unsafe { (*(word as *const ZStr)).clone() }),
        M_NULL => Zval::Null,
        _ => return None,
    })
}

/// Join both operands' text the way `zval_get_string` and `.` do, writing it
/// to `v`. `None` deoptimises: a warning (a NaN conversion) stays with the
/// interpreter that replays the call.
unsafe fn concat_into(
    vm: &mut crate::vm::Vm,
    v: &mut Vec<u8>,
    a: i64,
    ta: i32,
    b: i64,
    tb: i32,
) -> Option<bool> {
    if (ta as u16 == M_FLOAT && f64::from_bits(a as u64).is_nan())
        || (tb as u16 == M_FLOAT && f64::from_bits(b as u64).is_nan())
    {
        return None;
    }
    // the operand kinds `zval_get_string` turns into text without work: a
    // string's own bytes, an int's digits on the stack, a bool's "1". Joining
    // them here avoids a temporary `ZVal` and `ZStr` per operand.
    let text = |t: u16| matches!(t, M_STR | M_INT | M_BOOL | M_NULL);
    let (ta, tb) = (ta as u16, tb as u16);
    if text(ta) && text(tb) {
        let (mut ab, mut bb) = (itoa::Buffer::new(), itoa::Buffer::new());
        let x: &[u8] = match ta {
            M_INT => ab.format(a).as_bytes(),
            M_STR => unsafe { (*(a as *const ZStr)).as_bytes() },
            M_BOOL if a != 0 => &b"1"[..],
            _ => &b""[..],
        };
        let y: &[u8] = match tb {
            M_INT => bb.format(b).as_bytes(),
            M_STR => unsafe { (*(b as *const ZStr)).as_bytes() },
            M_BOOL if b != 0 => &b"1"[..],
            _ => &b""[..],
        };
        let valid = (ta != M_STR || unsafe { (*(a as *const ZStr)).is_valid_utf8() })
            && (tb != M_STR || unsafe { (*(b as *const ZStr)).is_valid_utf8() });
        v.extend_from_slice(x);
        v.extend_from_slice(y);
        return Some(valid);
    }
    let (Some(x), Some(y)) = (unsafe { zval_word(a, ta as i32) }, unsafe {
        zval_word(b, tb as i32)
    }) else {
        return None;
    };
    let (Some(x), Some(y)) = (vm.to_zstr(&x), vm.to_zstr(&y)) else {
        return None;
    };
    v.extend_from_slice(&x);
    v.extend_from_slice(&y);
    // ZSTR_COPY_CONCAT_PROPERTIES_BOTH
    Some(x.is_valid_utf8() && y.is_valid_utf8())
}

/// `.` into a fresh string.
unsafe extern "C" fn rt_concat(
    vm: *mut crate::vm::Vm,
    arena: *mut Arena,
    a: i64,
    ta: i32,
    b: i64,
    tb: i32,
) -> *const ZStr {
    let vm = unsafe { &mut *vm };
    let arena = unsafe { &mut *arena };
    let mut v = arena.spare_buf();
    let Some(valid) = (unsafe { concat_into(vm, &mut v, a, ta, b, tb) }) else {
        return std::ptr::null();
    };
    let s = if valid {
        ZStr::new_valid_utf8(v)
    } else {
        ZStr::new(v)
    };
    arena.alloc(s)
}

/// `$slot = a . b`: the slot's own string, when nothing else holds it, is the
/// result's buffer. Its old bytes are dead - the assignment overwrites them -
/// and the ownership dataflow proved no other slot holds the pointer, so the
/// loop `$s = "x" . $i;` rewrites one string instead of allocating one per
/// iteration. `null` deoptimises, like [`concat_into`].
unsafe extern "C" fn rt_concat_into(
    vm: *mut crate::vm::Vm,
    arena: *mut Arena,
    old: *const ZStr,
    a: i64,
    ta: i32,
    b: i64,
    tb: i32,
) -> *const ZStr {
    let vm = unsafe { &mut *vm };
    if !old.is_null() {
        let z = unsafe { &mut *(old as *mut ZStr) };
        let before = z.len();
        if !z.is_interned()
            && z.rc_count() == 1
            && let Some(v) = z.rewrite()
        {
            let Some(valid) = (unsafe { concat_into(vm, v, a, ta, b, tb) }) else {
                return std::ptr::null();
            };
            let len = v.len();
            z.set_valid(valid);
            // only the growth is new: the buffer is reused, so charging the
            // whole string every iteration would reach the budget needlessly
            unsafe { &mut *arena }.charge(len.saturating_sub(before));
            return old;
        }
    }
    let arena = unsafe { &mut *arena };
    let mut v = arena.spare_buf();
    let Some(valid) = (unsafe { concat_into(vm, &mut v, a, ta, b, tb) }) else {
        return std::ptr::null();
    };
    let s = if valid {
        ZStr::new_valid_utf8(v)
    } else {
        ZStr::new(v)
    };
    arena.alloc(s)
}

/// `$slot = (string)$v`: the same takeover as [`rt_concat_into`], so a loop
/// converting a scalar rewrites one string instead of allocating one per
/// iteration. `null` deoptimises.
unsafe extern "C" fn rt_text_into(
    arena: *mut Arena,
    old: *const ZStr,
    v: i64,
    tag: i32,
) -> *const ZStr {
    if !old.is_null() {
        let z = unsafe { &mut *(old as *mut ZStr) };
        let before = z.len();
        if !z.is_interned()
            && z.rc_count() == 1
            && let Some(buf) = z.rewrite()
        {
            if word_into(buf, v, tag as u16).is_none() {
                return std::ptr::null();
            }
            let (len, valid) = (buf.len(), buf.is_empty());
            z.set_valid(valid);
            unsafe { &mut *arena }.charge(len.saturating_sub(before));
            return old;
        }
    }
    let arena = unsafe { &mut *arena };
    let mut buf = arena.spare_buf();
    if word_into(&mut buf, v, tag as u16).is_none() {
        return std::ptr::null();
    }
    let s = ZStr::new(buf);
    arena.alloc(s)
}

/// `zend_compare` on two scalars, as `<=>`.
unsafe extern "C" fn rt_compare(vm: *mut crate::vm::Vm, a: i64, ta: i32, b: i64, tb: i32) -> i32 {
    let vm = unsafe { &mut *vm };
    let (Some(x), Some(y)) = (unsafe { zval_word(a, ta) }, unsafe { zval_word(b, tb) }) else {
        return 0;
    };
    vm.compare(&x, &y)
}

/// `===` on two strings: `zend_string_equal_content`.
unsafe extern "C" fn rt_str_ident(a: *const ZStr, b: *const ZStr) -> i32 {
    let (a, b) = unsafe { (&*a, &*b) };
    (ZStr::ptr_eq(a, b) || a.as_bytes() == b.as_bytes()) as i32
}

/// `zend_is_true` on a string: empty and `"0"` are false.
unsafe extern "C" fn rt_str_truthy(a: *const ZStr) -> i32 {
    let a = unsafe { &*a };
    (!a.is_empty() && !(a.len() == 1 && a.as_bytes()[0] == b'0')) as i32
}

/// The runtime helpers a lowered body may call, with the values they need.
#[derive(Clone, Copy)]
struct Rt {
    concat: cranelift::codegen::ir::FuncRef,
    concat_into: cranelift::codegen::ir::FuncRef,
    text_into: cranelift::codegen::ir::FuncRef,
    mark: cranelift::codegen::ir::FuncRef,
    rewind: cranelift::codegen::ir::FuncRef,
    compare: cranelift::codegen::ir::FuncRef,
    ident: cranelift::codegen::ir::FuncRef,
    truthy: cranelift::codegen::ir::FuncRef,
    append: cranelift::codegen::ir::FuncRef,
    append_grow: cranelift::codegen::ir::FuncRef,
    str_copy: cranelift::codegen::ir::FuncRef,
    echo: cranelift::codegen::ir::FuncRef,
    rope: cranelift::codegen::ir::FuncRef,
    arr_new: cranelift::codegen::ir::FuncRef,
    arr_copy: cranelift::codegen::ir::FuncRef,
    arr_set: cranelift::codegen::ir::FuncRef,
    arr_get: cranelift::codegen::ir::FuncRef,
    str_get: cranelift::codegen::ir::FuncRef,
    arr_next: cranelift::codegen::ir::FuncRef,
    fetch_const: cranelift::codegen::ir::FuncRef,
    bind_global: cranelift::codegen::ir::FuncRef,
    isset_dim: cranelift::codegen::ir::FuncRef,
    dtoi: cranelift::codegen::ir::FuncRef,
    intrinsic: cranelift::codegen::ir::FuncRef,
    num_div: cranelift::codegen::ir::FuncRef,
    obj_new: cranelift::codegen::ir::FuncRef,
    argc: cranelift::codegen::ir::FuncRef,
    argv: cranelift::codegen::ir::FuncRef,
    vm: Value,
    arena: Value,
}

/// One compiled variant of a body: where to call it and what it returns.
#[derive(Clone, Copy, Debug)]
pub struct JitEntry {
    pub entry: usize,
    /// the callee table this variant's call sites read
    pub table: usize,
    pub ret: u16,
}

/// The parameter signature of a body whose parameters are all ints, which is
/// what a compiled call site passes (see `Inst::Send`).
pub(crate) const INT_SIG: u64 = 1 << (4 * MAX_ARGS);

/// Pack a parameter tag list into a signature: four bits per parameter, plus
/// a bit past the last one so that "no variant yet" (0) is distinct from the
/// signature of a body with no parameters.
pub(crate) fn sig_of(tags: &[u16]) -> u64 {
    let mut s = INT_SIG;
    for (i, t) in tags.iter().enumerate() {
        let code = match *t {
            M_BOOL => 1,
            M_FLOAT => 2,
            M_STR => 3,
            M_OBJ => 4,
            M_NULL => 5,
            M_ARR => 6,
            M_ARR_STR => 7,
            M_ARR_ANY => 8,
            _ => 0,
        };
        s |= code << (4 * i);
    }
    s
}

/// The parameter signature of a call, when every argument is a scalar the
/// compiled body can hold in a slot. Arrays and objects are heap references
/// whose operations are not lowered; null has its own static tag (`M_NULL`).
fn sig_for(args: &[Zval]) -> Option<u64> {
    if args.len() > MAX_ARGS {
        return None;
    }
    let mut tags = [M_INT; MAX_ARGS];
    for (t, a) in tags.iter_mut().zip(args) {
        *t = match a {
            Zval::Long(_) => M_INT,
            Zval::Bool(_) => M_BOOL,
            Zval::Double(_) => M_FLOAT,
            Zval::Str(_) => M_STR,
            Zval::Null => M_NULL,
            // the compiled subset can hold an array whose elements are all
            // longs or all strings; any other shape would read a word with
            // the wrong tag, so it stays in the interpreter
            // the compiled subset can hold an array whose elements are all
            // longs or all strings; any other shape would read a word with
            // the wrong tag, so it stays in the interpreter
            Zval::Arr(a) => {
                if a.is_empty() {
                    M_ARR_ANY
                } else if a.values().all(|v| matches!(v, Zval::Long(_))) {
                    M_ARR
                } else if a.values().all(|v| matches!(v, Zval::Str(_))) {
                    M_ARR_STR
                } else {
                    return None;
                }
            }
            _ => return None,
        };
    }
    Some(sig_of(&tags[..args.len()]))
}

/// The argument list a compiled call needs: one word per declared parameter.
/// An exact-arity call borrows its args unchanged; a call that omitted trailing
/// optional parameters gets their literal defaults appended. Only scalar
/// literal defaults are supported; a default needing runtime evaluation (a
/// constant lookup, a class constant, an array expression) or a non-scalar
/// value declines, so `RecvInit` evaluates it in the interpreter instead.
fn full_args<'a>(func: &Func, args: &'a [Zval]) -> Option<std::borrow::Cow<'a, [Zval]>> {
    use std::borrow::Cow;
    if args.len() == func.params.len() {
        return Some(Cow::Borrowed(args));
    }
    if args.len() < func.required as usize || args.len() > func.params.len() {
        return None;
    }
    let mut full = Vec::with_capacity(func.params.len());
    full.extend_from_slice(args);
    for p in &func.params[args.len()..] {
        match &p.default {
            Some(crate::constexpr::CExpr::Lit(v))
                if matches!(
                    v,
                    Zval::Long(_) | Zval::Bool(_) | Zval::Double(_) | Zval::Str(_) | Zval::Null
                ) =>
            {
                full.push(v.clone());
            }
            _ => return None,
        }
    }
    Some(Cow::Owned(full))
}

/// Whether a value with this static tag already satisfies a declared type, so
/// the frame path would store it unchanged (no coercion, no widening).
fn type_takes(ty: &crate::types::TypeDecl, tag: u16) -> bool {
    use crate::types::mask;
    if ty.is_mixed() {
        return true;
    }
    match tag {
        M_INT => ty.mask & mask::LONG != 0,
        // a `true`-or-`false` type would reject the other value
        M_BOOL => ty.mask & mask::BOOL == mask::BOOL,
        M_FLOAT => ty.mask & mask::DOUBLE != 0,
        M_STR => ty.mask & mask::STRING != 0,
        M_NULL => ty.allows_null(),
        M_ARR | M_ARR_STR | M_ARR_ANY => ty.mask & mask::ARRAY != 0,
        _ => false,
    }
}

/// Whether every declared parameter type takes the signature's tags as they
/// are (no coercion or widening that would make the compiled body see another
/// value than the interpreter frame would).
fn sig_ok(func: &Func, sig: u64) -> bool {
    let tags = tags_of(sig);
    func.params
        .iter()
        .enumerate()
        .all(|(i, p)| p.ty.as_ref().is_none_or(|ty| type_takes(ty, tags[i])))
}

/// One argument's slot word. A string is copied into the arena: the body owns
/// the value it was given, so an append in place cannot reach the caller's.
fn arg_word(arena: &mut Arena, v: &Zval) -> i64 {
    match v {
        Zval::Long(n) => *n,
        Zval::Bool(b) => *b as i64,
        Zval::Double(f) => f.to_bits() as i64,
        Zval::Str(s) => {
            let v = s.as_bytes().to_vec();
            let s = if s.is_valid_utf8() {
                ZStr::new_valid_utf8(v)
            } else {
                ZStr::new(v)
            };
            arena.alloc(s) as i64
        }
        // an array parameter keeps the caller's `Rc`: a write in the compiled
        // body separates it, as PHP's copy-on-write does
        Zval::Arr(a) => arena.alloc_arr(a.clone()) as i64,
        // null's word is 0; sig_for rejects every other tag before this point
        Zval::Null => 0,
        _ => 0,
    }
}

fn tags_of(sig: u64) -> [u16; MAX_ARGS] {
    std::array::from_fn(|i| match (sig >> (4 * i)) & 0xf {
        1 => M_BOOL,
        2 => M_FLOAT,
        3 => M_STR,
        4 => M_OBJ,
        5 => M_NULL,
        6 => M_ARR,
        7 => M_ARR_STR,
        8 => M_ARR_ANY,
        _ => M_INT,
    })
}

/// Callee name, argument mask, argument signature and assumed return tag.
type JitSite = (Box<[u8]>, u64, u64, u16);

#[derive(Clone, Copy)]
#[repr(usize)]
enum Fallback {
    CallContext,
    Arguments,
    MainContext,
    Ineligible,
    Busy,
    CompileRejected,
    DeoptLimit,
    Output,
    ControlFlow,
    Depth,
    Safepoint,
    Operand,
    Arithmetic,
    Access,
    Callee,
    Conversion,
    WarmingUp,
}

impl Fallback {
    const NAMES: [&'static str; 17] = [
        "call_context",
        "arguments",
        "main_context",
        "ineligible",
        "busy",
        "compile_rejected",
        "deopt_limit",
        "output",
        "control_flow",
        "depth",
        "safepoint",
        "operand",
        "arithmetic",
        "access",
        "callee",
        "conversion",
        "warming_up",
    ];

    fn native(status: u32) -> Self {
        match status {
            DEOPT_DEPTH => Self::Depth,
            DEOPT_SAFEPOINT => Self::Safepoint,
            DEOPT_OPERAND => Self::Operand,
            DEOPT_ARITHMETIC => Self::Arithmetic,
            DEOPT_ACCESS => Self::Access,
            DEOPT_CALLEE => Self::Callee,
            DEOPT_CONVERSION => Self::Conversion,
            _ => Self::ControlFlow,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum CompileFailure {
    Analysis,
    UnsupportedOpcode(Opcode),
    CallTable,
    Backend,
}

#[derive(Default)]
struct CompileStats {
    attempts: u64,
    emitted: u64,
    analysis_rejected: u64,
    unsupported_opcodes: std::collections::BTreeMap<String, u64>,
    call_table_rejected: u64,
    backend_failed: u64,
    ns: u64,
}

#[derive(Default)]
struct BoundaryStats {
    entered: u64,
    completed: u64,
    fallbacks: [u64; Fallback::NAMES.len()],
}

impl BoundaryStats {
    fn json(&self) -> serde_json::Value {
        let fallbacks: serde_json::Map<_, _> = Fallback::NAMES
            .into_iter()
            .zip(self.fallbacks)
            .filter(|(_, count)| *count != 0)
            .map(|(name, count)| (name.to_owned(), count.into()))
            .collect();
        serde_json::json!({
            "attempts": self.completed + self.fallbacks.iter().sum::<u64>(),
            "native_entries": self.entered,
            "native_completed": self.completed,
            "fallbacks": fallbacks,
        })
    }
}

#[derive(Default)]
struct Stats {
    compile: [CompileStats; 2],
    entry_lookups: u64,
    entry_cache_hits: u64,
    structural_cache_hits: u64,
    early_rejections: u64,
    early_warmups: u64,
    main: BoundaryStats,
    user: BoundaryStats,
}

impl Stats {
    fn report(&self) {
        use std::io::Write;
        let compile: Vec<_> = self
            .compile
            .iter()
            .map(|c| {
                serde_json::json!({
                    "attempts": c.attempts, "emitted": c.emitted, "ns": c.ns,
                    "analysis_rejected": c.analysis_rejected,
                    "unsupported_opcodes": c.unsupported_opcodes,
                    "call_table_rejected": c.call_table_rejected,
                    "backend_failed": c.backend_failed,
                })
            })
            .collect();
        let report = serde_json::json!({
            "main": self.main.json(), "user": self.user.json(),
            "compile_user": compile[0], "compile_program": compile[1],
            "entry_lookups": self.entry_lookups,
            "entry_cache_hits": self.entry_cache_hits,
            "structural_cache_hits": self.structural_cache_hits,
            "early_rejections": self.early_rejections,
            "early_warmups": self.early_warmups,
        });
        let _ = writeln!(std::io::stderr().lock(), "PHPRS_JIT_STATS {report}");
    }
}

struct Backend {
    module: JITModule,
    context: cranelift::codegen::Context,
    frontend: FunctionBuilderContext,
}

/// Native metadata is request-local and allocated on demand. Keeping it
/// outside OpArray preserves the interpreter's PHP heap accounting.
#[derive(Default)]
pub(crate) struct CodeCache {
    bodies: HashMap<*const OpArray, (Weak<OpArray>, Rc<CodeState>)>,
    backend: Option<Backend>,
    stats: Option<Box<Stats>>,
}

impl CodeCache {
    fn start_stats(&mut self) {
        static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if self.stats.is_none()
            && *ENABLED
                .get_or_init(|| std::env::var_os("PHPRS_JIT_STATS").is_some_and(|v| v == "1"))
        {
            let _allocations = crate::mem::pause();
            self.stats = Some(Box::default());
        }
    }

    fn boundary(&mut self, main: bool) -> Option<&mut BoundaryStats> {
        self.stats.as_mut().map(|stats| {
            if main {
                &mut stats.main
            } else {
                &mut stats.user
            }
        })
    }

    fn existing_state(&self, oa: &Rc<OpArray>) -> Option<&Rc<CodeState>> {
        self.bodies.get(&Rc::as_ptr(oa)).map(|(_, state)| state)
    }

    fn state(&mut self, oa: &Rc<OpArray>) -> Rc<CodeState> {
        let key = Rc::as_ptr(oa);
        if let Some((_, state)) = self.bodies.get(&key) {
            return state.clone();
        }
        // The weak pointer reserves the allocation address until this entry
        // is retired, so eval/re-include cannot reuse a stale native body.
        let _allocations = crate::mem::pause();
        if self.bodies.len() == self.bodies.capacity() {
            self.bodies.retain(|_, (oa, _)| oa.strong_count() != 0);
        }
        let state = Rc::new(CodeState::default());
        self.bodies.insert(key, (Rc::downgrade(oa), state.clone()));
        state
    }
}

impl Drop for CodeCache {
    fn drop(&mut self) {
        if let Some(stats) = &self.stats {
            let _allocations = crate::mem::pause();
            stats.report();
        }
        if let Some(Backend { module, .. }) = self.backend.take() {
            // Native entry pointers stay inside this VM. The synchronous
            // invocation has returned before the VM can be dropped.
            unsafe { module.free_memory() };
        }
    }
}

#[derive(Default)]
struct CodeState {
    // Native code can point at inline literals in this op array. Hold the
    // body alive without cloning individual PHP values or their buffers.
    owner: OnceCell<Rc<OpArray>>,
    jit: Cell<usize>,
    jit_sig: Cell<u64>,
    jit_variants: RefCell<Vec<(u64, JitEntry)>>,
    pub(crate) jit_deopts: Cell<u32>,
    jit_ret: Cell<u16>,
    jit_table: OnceCell<Box<[Cell<JitDesc>]>>,
    jit_names: RefCell<Vec<JitSite>>,
    jit_resolved: Cell<bool>,
    jit_busy: Cell<bool>,
    warmup_remaining: Cell<Option<u16>>,
    unsupported_user_opcode: Cell<bool>,
}

impl CodeState {
    /// In a web request a compiled body must repay compilation before the VM
    /// is destroyed. Give standalone loops an immediate entry, and require
    /// repeated calls for other bodies.
    fn ready_for_direct_call(&self, oa: &OpArray, web_request: bool) -> bool {
        if self.jit.get() != 0 {
            return true;
        }
        let remaining = self.warmup_remaining.get().unwrap_or_else(|| {
            if web_request {
                const WEB_INTERPRETED_CALLS: u16 = 511;
                let standalone_loop = !oa.ops.iter().any(|op| op.code == Opcode::DoFcall)
                    && oa.ops.iter().enumerate().any(|(i, op)| {
                        matches!(
                            op.code,
                            Opcode::Jmp
                                | Opcode::JmpZ
                                | Opcode::JmpNz
                                | Opcode::JmpZEx
                                | Opcode::JmpNzEx
                                | Opcode::JmpSet
                                | Opcode::Coalesce
                        ) && (op.jmp as usize) <= i
                    });
                return if standalone_loop {
                    0
                } else {
                    WEB_INTERPRETED_CALLS
                };
            }
            const MAX_LEAF_OPS: usize = 12;
            const INTERPRETED_CALLS: u16 = 7;
            if oa.ops.len() <= MAX_LEAF_OPS
                && oa.ops.iter().all(|op| {
                    matches!(
                        op.code,
                        Opcode::Nop
                            | Opcode::Recv
                            | Opcode::RecvInit
                            | Opcode::Return
                            | Opcode::QmAssign
                            | Opcode::Assign
                            | Opcode::Add
                            | Opcode::Sub
                            | Opcode::Mul
                    )
                })
            {
                INTERPRETED_CALLS
            } else {
                0
            }
        });
        self.warmup_remaining.set(Some(remaining.saturating_sub(1)));
        remaining == 0
    }

    fn consume_web_warmup(&self) -> bool {
        if self.jit.get() == 0
            && let Some(remaining @ 1..) = self.warmup_remaining.get()
        {
            self.warmup_remaining.set(Some(remaining - 1));
            return true;
        }
        false
    }

    fn entry_rejection(&self, whole_program: bool) -> Option<Fallback> {
        if self.jit_deopts.get() >= DEOPT_LIMIT {
            Some(Fallback::DeoptLimit)
        } else if self.jit.get() == INELIGIBLE {
            Some(Fallback::Ineligible)
        } else if !whole_program && self.unsupported_user_opcode.get() {
            Some(Fallback::CompileRejected)
        } else {
            None
        }
    }

    /// The compiled entry point, if this op array is (or can be) JITed.
    /// Resolving callees needs the function table, so this takes the VM.
    fn jit_entry(
        &self,
        oa: &Rc<OpArray>,
        func: &Func,
        vm: &mut crate::vm::Vm,
        sig: u64,
    ) -> Result<JitEntry, Fallback> {
        if let Some(stats) = &mut vm.jit_cache.stats {
            stats.entry_lookups += 1;
        }
        let whole_program = sig & PROG_BIT != 0;
        if let Some(reason) = self.entry_rejection(whole_program) {
            if matches!(reason, Fallback::CompileRejected)
                && let Some(stats) = &mut vm.jit_cache.stats
            {
                stats.structural_cache_hits += 1;
            }
            return Err(reason);
        }
        let mut cached = true;
        // the common case: the signature compiled last time
        let entry = if self.jit.get() > INELIGIBLE && self.jit_sig.get() == sig {
            JitEntry {
                entry: self.jit.get(),
                table: self.table_address(),
                ret: self.jit_ret.get(),
            }
        } else if let Some(&(_, entry)) = self.jit_variants.borrow().iter().find(|v| v.0 == sig) {
            entry
        } else {
            if !eligible(func, oa) {
                self.jit.set(INELIGIBLE);
                return Err(Fallback::Ineligible);
            }
            // a callee being compiled may name this function: it cannot
            // use it yet, so leave the site empty and retry the next call
            if self.jit_busy.get() {
                return Err(Fallback::Busy);
            }
            let _allocations = crate::mem::pause();
            self.jit_busy.set(true);
            cached = false;
            let timing = vm.jit_cache.stats.as_ref().map(|stats| {
                (
                    std::time::Instant::now(),
                    stats.compile.iter().map(|c| c.ns).sum::<u64>(),
                )
            });
            let result = compile(func, oa, self, sig, vm);
            if let Some((start, previous_ns)) = timing
                && let Some(stats) = &mut vm.jit_cache.stats
            {
                // Type analysis can recursively compile a callee. Charge its
                // time once, to that callee's own attempt.
                let child_ns = stats.compile.iter().map(|c| c.ns).sum::<u64>() - previous_ns;
                let c = &mut stats.compile[usize::from(whole_program)];
                c.ns += (start.elapsed().as_nanos() as u64).saturating_sub(child_ns);
                c.attempts += 1;
                match result {
                    Ok(_) => c.emitted += 1,
                    Err(CompileFailure::Analysis) => c.analysis_rejected += 1,
                    Err(CompileFailure::UnsupportedOpcode(opcode)) => {
                        c.analysis_rejected += 1;
                        *c.unsupported_opcodes
                            .entry(format!("{opcode:?}"))
                            .or_default() += 1;
                    }
                    Err(CompileFailure::CallTable) => c.call_table_rejected += 1,
                    Err(CompileFailure::Backend) => c.backend_failed += 1,
                }
            }
            if !whole_program && matches!(result, Err(CompileFailure::UnsupportedOpcode(_))) {
                // In ordinary mode these lowering decisions depend on the
                // opcode/immutable operands, never on the argument tags.
                self.unsupported_user_opcode.set(true);
                self.jit_busy.set(false);
                return Err(Fallback::CompileRejected);
            }
            let e = match result {
                Ok((entry, table, ret)) => JitEntry { entry, table, ret },
                Err(_) => JitEntry {
                    entry: INELIGIBLE,
                    table: 0,
                    ret: 0,
                },
            };
            self.jit_variants.borrow_mut().push((sig, e));
            // visible to a callee before its own sites are filled, so a
            // mutual recursion can point back at this function
            if e.entry > INELIGIBLE && self.jit.get() <= INELIGIBLE {
                self.jit.set(e.entry);
                self.jit_sig.set(sig);
                self.owner.get_or_init(|| oa.clone());
                self.jit_ret.set(e.ret);
            }
            if e.entry > INELIGIBLE && !self.jit_resolved.get() {
                self.resolve(vm);
            }
            self.jit_busy.set(false);
            e
        };
        if entry.entry > INELIGIBLE && !self.jit_resolved.get() && !self.jit_busy.get() {
            self.jit_busy.set(true);
            self.resolve(vm);
            self.jit_busy.set(false);
        }
        if entry.entry <= INELIGIBLE {
            return Err(Fallback::CompileRejected);
        }
        if cached && let Some(stats) = &mut vm.jit_cache.stats {
            stats.entry_cache_hits += 1;
        }
        Ok(entry)
    }

    fn table_address(&self) -> usize {
        self.jit_table
            .get()
            .map_or(0, |table| table.as_ptr() as usize)
    }

    /// Fill the callee table by name. Entries that cannot be resolved stay
    /// empty (their call sites deoptimise); `jit_resolved` is set unless a
    /// callee is merely not declared yet, in which case the next call retries.
    fn resolve(&self, vm: &mut crate::vm::Vm) {
        let _allocations = crate::mem::pause();
        let names = self.jit_names.borrow().clone();
        if names.is_empty() {
            self.jit_resolved.set(true);
            return;
        }
        let table = self.jit_table.get().expect("table for native call sites");
        let mut pending = false;
        for (k, (name, mask, sig, ret)) in names.iter().enumerate() {
            let desc = match resolve_callee(vm, name, *mask, *sig, *ret) {
                Some(desc) => desc,
                None => {
                    pending = true;
                    JitDesc::EMPTY
                }
            };
            table[k].set(desc);
        }
        self.jit_resolved.set(!pending);
    }
}

/// Prepended to a compiled literal `Foo::bar()` call's internal callee name
/// (compiled code has no calling scope, `$this`, LSB scope or `__callStatic`
/// fallback). Every name reaching `lookup_callable` is a source identifier or
/// `class::method`, so a leading control byte is unambiguous: only this arm
/// constructs it. It lets `lookup_callable` confirm Zend would resolve the
/// call directly to a plain public static method instead of through
/// visibility/magic dispatch.
const STATIC_CALL_MARK: u8 = 1;

/// The function or method a call site names. A method site's name is
/// "class::method" (both lowercased): the whole program has one class, so the
/// method is the one that class declares.
fn trace_reject(name: &[u8], why: &str) {
    if std::env::var_os("PHPRS_JIT_TRACE").is_some() {
        eprintln!("JIT callee {}: {}", String::from_utf8_lossy(name), why);
    }
}

fn lookup_callable(vm: &mut crate::vm::Vm, name: &[u8]) -> Option<Rc<Func>> {
    let (static_call, name) = match name.split_first() {
        Some((&STATIC_CALL_MARK, rest)) => (true, rest),
        _ => (false, name),
    };
    if let Some(i) = name.windows(2).position(|w| w == b"::") {
        let ce = vm.find_class_noload(&name[..i])?;
        let f = ce.find_method(&name[i + 2..]).cloned()?;
        if static_call {
            use crate::func::acc;
            // `zend_std_get_static_method` routes an inaccessible, non-static,
            // abstract or missing method through a visibility check, `$this`
            // forwarding, `__callStatic` or an error, and call-time attribute
            // diagnostics are emitted in the frame setup a compiled call
            // skips. Only a plain public static user method resolves to the
            // same Func without any of that context; everything else leaves
            // the site unresolved so the call deopts to the interpreter.
            let ok = !ce.is_trait()
                && !ce.is_interface()
                && !ce.is_enum()
                && !ce
                    .attrs
                    .iter()
                    .any(|a| a.name.eq_ignore_ascii_case(b"Deprecated"))
                && f.is_static()
                && !f.is_abstract()
                && f.visibility() == acc::PUBLIC
                && f.flags & (acc::DEPRECATED | acc::NODISCARD) == 0
                && !f.name.as_bytes().eq_ignore_ascii_case(b"__construct")
                && f.op_array().is_some();
            if !ok {
                return None;
            }
        }
        return Some(f);
    }
    vm.find_function(name)
}

/// Look up one call site's callee. `None` means "not declared yet" and keeps
/// the table unresolved so a later call retries; a callee that cannot ever be
/// called from compiled code yields an empty descriptor.
fn resolve_callee(
    vm: &mut crate::vm::Vm,
    name: &[u8],
    mask: u64,
    sig: u64,
    ret: u16,
) -> Option<JitDesc> {
    let f = lookup_callable(vm, name)?;
    let crate::func::FuncBody::User(oa) = &f.body else {
        trace_reject(name, "builtin");
        return Some(JitDesc::EMPTY);
    };
    // `#[\Deprecated]`/`#[\NoDiscard]` report at every call in `do_call`; a
    // compiled call skips that frame path, so the site must deopt instead.
    if f.flags & (crate::func::acc::DEPRECATED | crate::func::acc::NODISCARD) != 0 {
        return Some(JitDesc::EMPTY);
    }
    // the compiled call stores each argument at its parameter slot, so the
    // site has to pass exactly one value per parameter
    if f.params.len() > MAX_ARGS || mask != (1u64 << f.params.len()) - 1 {
        trace_reject(name, "args");
        return Some(JitDesc::EMPTY);
    }
    // a declared parameter type the argument tag does not satisfy would be
    // coerced by the frame path, so this call stays in the interpreter
    if !sig_ok(&f, sig) {
        trace_reject(name, "sig");
        return Some(JitDesc::EMPTY);
    }
    // the caller's tag analysis was built for this return tag; a variant that
    // returns anything else would hand back a value it would misread
    let state = vm.jit_cache.state(oa);
    let Ok(JitEntry {
        entry,
        table,
        ret: actual_ret,
    }) = state.jit_entry(oa, &f, vm, sig)
    else {
        return Some(JitDesc::EMPTY);
    };
    if ret != RET_ANY && actual_ret != ret {
        trace_reject(name, "ret");
        return Some(JitDesc::EMPTY);
    }
    Some(JitDesc {
        entry,
        table: table as *const JitDesc,
    })
}

/// Run a compiled function. `args` holds one already-validated `Long` per
/// parameter and `out` receives the result when the status is a value status
/// (`ST_INT`, `ST_BOOL`, `ST_NULL`, `ST_FLOAT`, `ST_STR`, `ST_ARR`); the
/// pointer statuses must be cloned before the arena is dropped.
#[inline]
unsafe fn invoke(
    entry: usize,
    args: *const i64,
    out: &mut i64,
    vm: *mut crate::vm::Vm,
    table: *const JitDesc,
    arena: &mut Arena,
) -> u32 {
    let f: JitFn = unsafe { std::mem::transmute(entry) };
    let mut polls = crate::timer::POLL_INTERVAL;
    unsafe { f(args, out as *mut i64, 0, vm, &mut polls, table, arena) }
}

/// One operand of a compiled op: a literal int/bool or a slot.
#[derive(Clone, Copy)]
enum Src {
    Const(i64, u16),
    Slot(u32),
}

impl Src {
    fn slot(self) -> Option<u32> {
        match self {
            Src::Slot(k) => Some(k),
            Src::Const(..) => None,
        }
    }
}

/// A pure internal function the compiled subset calls directly. A call lowers
/// to one runtime helper instead of the interpreter's frame setup and
/// dispatch. Only functions that cannot warn, throw, or touch observable state
/// for the accepted tags belong here: native execution may be replayed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Intrinsic {
    Strlen,
    Count,
    Hrtime,
    Intdiv,
    Abs,
    /// `range(int, int)`: the array lives in the arena like every other one
    /// the native body builds. Accepted only when its build cannot error, so a
    /// range that would is the interpreter's to produce.
    Range,
}

impl Intrinsic {
    /// The intrinsic a literal call-site name names. The caller has already
    /// confirmed the name resolves to the internal function, not a user one.
    fn from_name(name: &[u8]) -> Option<Self> {
        let name = name.strip_prefix(b"\\").unwrap_or(name);
        Some(match name.to_ascii_lowercase().as_slice() {
            b"strlen" => Self::Strlen,
            b"count" => Self::Count,
            b"hrtime" => Self::Hrtime,
            b"intdiv" => Self::Intdiv,
            b"abs" => Self::Abs,
            b"range" => Self::Range,
            _ => return None,
        })
    }

    fn arity(self) -> usize {
        match self {
            Self::Intdiv | Self::Range => 2,
            _ => 1,
        }
    }

    /// The tag of the value the helper writes.
    fn ret_tag(self) -> u16 {
        match self {
            Self::Range => M_ARR,
            _ => M_INT,
        }
    }

    /// Whether the tags at a site are the ones the helper is written for.
    /// Anything else stays in the interpreter, which does PHP's coercions and
    /// diagnostics.
    fn accepts(self, tags: &[u16]) -> bool {
        match self {
            Self::Strlen => tags == [M_STR],
            Self::Count => tags.len() == 1 && is_array(tags[0]),
            Self::Hrtime => tags == [M_BOOL],
            Self::Intdiv | Self::Abs => tags.iter().all(|t| *t == M_INT),
            Self::Range => tags == [M_INT, M_INT],
        }
    }

    /// The helper id the runtime dispatches on.
    fn id(self) -> i64 {
        self as i64
    }
}

/// `intdiv` and `abs` report a value the helper does not produce (a throw, or
/// a float result) so the interpreter replays the call.
const INTRINSIC_DEOPT: u32 = DEOPT_ARITHMETIC;

/// A lowered op. Building these is also the eligibility check: any shape the
/// interpreter supports but this enum does not makes `build` return `None`.
#[derive(Clone, Copy)]
enum Inst {
    Nop,
    Recv {
        arg: u32,
        dst: u32,
        /// the tag the signature says the argument carries
        tag: u16,
    },
    Copy {
        src: Src,
        dst: Option<u32>,
    },
    Assign {
        src: Src,
        dst: u32,
        res: Option<u32>,
    },
    AssignOp {
        op: Opcode,
        lhs: u32,
        rhs: Src,
        res: Option<u32>,
    },
    Bin {
        op: Opcode,
        a: Src,
        b: Src,
        dst: Option<u32>,
    },
    Un {
        op: Opcode,
        a: Src,
        dst: Option<u32>,
    },
    Inc {
        dec: bool,
        post: bool,
        slot: u32,
        res: Option<u32>,
    },
    /// `CAST_*`: `kind` is the cast the op carries
    Cast {
        kind: u8,
        a: Src,
        dst: Option<u32>,
    },
    Jmp {
        target: u32,
    },
    JmpIf {
        nz: bool,
        a: Src,
        target: u32,
    },
    JmpEx {
        nz: bool,
        a: Src,
        target: u32,
        res: Option<u32>,
    },
    JmpSet {
        a: Src,
        target: u32,
        res: Option<u32>,
    },
    Coalesce {
        a: Src,
        target: u32,
        res: Option<u32>,
    },
    Return {
        src: Option<Src>,
    },
    /// `INIT_ARRAY`: a fresh array holding its first element
    NewArr {
        dst: u32,
        key: Option<Src>,
        val: Src,
    },
    /// `ADD_ARRAY_ELEMENT`
    ArrPush {
        arr: u32,
        key: Option<Src>,
        val: Src,
    },
    /// `ASSIGN_DIM` and the value operand that follows it
    ArrSet {
        arr: u32,
        key: Option<Src>,
        val: Src,
        res: Option<u32>,
    },
    /// `ASSIGN_DIM_OP` and the value operand that follows it: `$a[$k] op= $v`
    ArrSetOp {
        arr: u32,
        key: Src,
        op: Opcode,
        val: Src,
        res: Option<u32>,
    },
    /// `FETCH_DIM_R` of an int element
    DimGet {
        arr: u32,
        key: Src,
        dst: u32,
    },
    /// `ISSET_ISEMPTY_CV`: `ext & 1` asks `empty()`, otherwise `isset()`.
    /// Codegen folds the answer from the slot's static tag.
    IssetEmpty {
        empty: bool,
        a: Src,
        dst: Option<u32>,
    },
    /// `FETCH_CONSTANT`: a runtime constant whose compile-time value is a
    /// scalar. The compiled variant persists across requests, so the value is
    /// not baked into the code: a runtime helper reads the VM's current table
    /// and deopts if the tag no longer matches this snapshot. Deprecated,
    /// undefined and array constants stay in the interpreter for exact
    /// diagnostics.
    FetchConst {
        name: i64,
        tag: u16,
        dst: u32,
    },
    /// `BIND_GLOBAL` for a read-only global (see `build`'s gate). The runtime
    /// helper re-reads the VM's current global table on every call and deopts
    /// on a tag mismatch, so a variant works across FPM requests.
    BindGlobal {
        name: i64,
        tag: u16,
        dst: u32,
    },
    /// `ISSET_ISEMPTY_DIM_OBJ` on an array: `isset($arr[$k])` / `empty(...)`.
    IssetDim {
        empty: bool,
        arr: u32,
        key: Src,
        dst: Option<u32>,
    },
    /// `TYPE_CHECK`: the dedicated `is_int()`, `is_string()`, ... opcode. The
    /// answer follows from the slot's static tag, so codegen folds it. A
    /// number of run-time kind rejects the body; the interpreter answers.
    TypeCheck {
        src: Src,
        /// the `types::mask` bits of the type being asked about
        mask: u32,
        dst: Option<u32>,
    },
    /// `ECHO`: the value's text joins the invocation's buffered output
    Echo {
        src: Src,
    },
    /// `ROPE_INIT`: the operand's text, as a string
    RopeInit {
        src: Src,
        dst: u32,
    },
    /// `ROPE_ADD`: the accumulator's text followed by the operand's
    RopeAdd {
        acc: u32,
        src: Src,
        dst: u32,
    },
    /// `FE_RESET_R`: the cursor slot starts at the first position
    FeReset {
        arr: Src,
        it: u32,
    },
    /// `FE_FETCH_R`: read the value at the cursor and advance, or jump to
    /// `end` when the array is exhausted
    FeFetch {
        arr: Src,
        it: u32,
        key: Option<u32>,
        val: u32,
        end: u32,
    },
    Send {
        argno: u32,
        src: Src,
        /// which argument buffer this call uses (one per nesting depth)
        buf: u32,
    },
    /// The receiver of a method call, passed in the last argument slot.
    /// Calling a method on null throws before the body runs, so the null
    /// word deopts to the interpreter instead of entering the callee.
    SendThis {
        src: Src,
        buf: u32,
    },
    Call {
        dst: Option<u32>,
        /// index into the callee table; `None` is a self-call
        callee: Option<u32>,
        buf: u32,
    },
    /// A pure internal call: `id`'s helper reads its arguments from the
    /// lowering's scratch buffer and writes an int (or reports a deopt).
    Intrinsic {
        id: Intrinsic,
        /// the sources sent, in argument order; `None` past the arity
        args: [Option<Src>; 2],
        dst: Option<u32>,
    },
    /// `NEW` of the program's node class: a zeroed run of `nprops` words in
    /// the arena. No constructor, no handle, no destructor.
    ObjNew {
        dst: u32,
    },
    /// `FETCH_OBJ_R`: the node's word at `slot` (0 = null).
    ObjGet {
        obj: Src,
        slot: u32,
        dst: u32,
    },
    /// `ASSIGN_OBJ` and the value operand that follows it.
    ObjSet {
        obj: Src,
        slot: u32,
        val: Src,
        res: Option<u32>,
    },
    /// `FETCH_DIM_R` of `$argv`: the argument parsed as a decimal int.
    ArgvN {
        index: i64,
        dst: u32,
    },
    /// `UNSET_CV`: the slot becomes undefined, which only whole-program mode
    /// may see, since its reads deopt on the null the slot then holds.
    Unset {
        slot: u32,
    },
}

/// A compilable op array.
struct Compiled {
    insts: Vec<Inst>,
    /// tags a slot may hold before each op (`None` = unreachable)
    masks: Vec<Option<Vec<u16>>>,
    nslots: usize,
    /// name, argument mask and argument-tag signature per non-self call site
    callees: Vec<JitSite>,
    /// the tag every `return` uses (0 = the function can return null)
    ret: u16,
    /// argument buffers the body needs, one per call nesting depth
    bufs: u32,
    /// the entry point's `$argc` slot, loaded from the arena on entry
    argc: Option<u32>,
    /// a method body's `$this`, loaded from the last argument slot
    this_slot: Option<u32>,
    /// the words a fresh node starts with (the class's property defaults)
    defaults: Vec<i64>,
    /// the analysis used `M_NUM` for an int division's result
    num: bool,
    /// instructions whose `.=` may grow the string in place
    grow: Vec<bool>,
    /// slots a `.=` or a rope may grow: a literal assigned to one is copied
    /// into the arena first, and any other slot keeps the literal's pointer
    own: Vec<bool>,
    /// per concat, the slot whose own string takes the result instead of a
    /// fresh allocation
    reuse: Vec<Option<u32>>,
    /// loop heads whose back edge may free the iteration's allocations
    rewind: Vec<bool>,
    /// per instruction, the (successor, loop head) pairs whose edge enters a
    /// rewindable loop and must record the head's arena mark first
    marks: Vec<Vec<(u32, u32)>>,
}

fn lit_long(oa: &OpArray, i: u32) -> Option<i64> {
    match oa.literals.get(i as usize) {
        Some(Zval::Long(v)) => Some(*v),
        _ => None,
    }
}

/// A `FETCH_CONSTANT` op whose runtime value is a plain scalar constant. The
/// compiler already folds the constants it can, so the ones left here are
/// `define()`d at runtime (WordPress defines most of its constants this way).
/// Their value may change between requests while a JIT variant stays cached, so
/// only the name and the static tag are baked in: a runtime helper re-reads the
/// table on every call and deopts if the value no longer has that tag.
/// Deprecated, undefined and non-scalar constants are left to the interpreter
/// so their warnings, errors and array semantics stay exact.
fn const_fetch(
    oa: &OpArray,
    op: &crate::opcode::Op,
    vm: Option<&crate::vm::Vm>,
) -> Option<(i64, u16)> {
    let vm = vm?;
    // a namespaced fallback (`Foo::BAR` resolving in the current namespace)
    // needs the full lookup, including its undefined-constant error text
    if op.op2 != Operand::Unused {
        return None;
    }
    let Operand::Const(c) = op.op1 else {
        return None;
    };
    let Some(Zval::Str(name)) = oa.literals.get(c as usize) else {
        return None;
    };
    let bytes = name.as_bytes();
    if crate::builtins::stubs::deprecated_const(bytes).is_some() {
        return None;
    }
    let entry = vm.find_constant_entry(bytes)?;
    if entry
        .attrs
        .iter()
        .any(|a| a.name.eq_ignore_ascii_case(b"Deprecated"))
    {
        return None;
    }
    let tag = match &entry.value {
        Zval::Long(_) => M_INT,
        Zval::Bool(_) => M_BOOL,
        Zval::Double(_) => M_FLOAT,
        Zval::Str(_) => M_STR,
        Zval::Null => M_NULL,
        _ => return None,
    };
    let p = name as *const ZStr as i64;
    Some((p, tag))
}

/// A `BIND_GLOBAL` op whose current value is a scalar or a homogeneous array.
/// Like `const_fetch`, only the name and static tag are baked in: the runtime
/// helper re-reads the VM's globals on every call and deopts on a tag change,
/// so diagnostics stay exact.
fn global_fetch(
    oa: &OpArray,
    op: &crate::opcode::Op,
    vm: Option<&crate::vm::Vm>,
) -> Option<(i64, u16)> {
    let vm = vm?;
    let Operand::Const(c) = op.op2 else {
        return None;
    };
    let Some(Zval::Str(name)) = oa.literals.get(c as usize) else {
        return None;
    };
    let v = vm.var_get(0, name.as_bytes())?.deref();
    let tag = match &v {
        Zval::Long(_) => M_INT,
        Zval::Bool(_) => M_BOOL,
        Zval::Double(_) => M_FLOAT,
        Zval::Str(_) => M_STR,
        Zval::Null => M_NULL,
        Zval::Arr(a) => {
            if a.is_empty() {
                M_ARR_ANY
            } else if a.values().all(|x| matches!(x, Zval::Long(_))) {
                M_ARR
            } else if a.values().all(|x| matches!(x, Zval::Str(_))) {
                M_ARR_STR
            } else {
                return None;
            }
        }
        _ => return None,
    };
    let p = name as *const ZStr as i64;
    Some((p, tag))
}

fn slot(oa: &OpArray, o: Operand) -> Option<u32> {
    match o {
        Operand::Cv(i) | Operand::Tmp(i) if (i as usize) < oa.num_slots as usize => Some(i),
        _ => None,
    }
}

fn opt_slot(oa: &OpArray, o: Operand) -> Option<Option<u32>> {
    match o {
        Operand::Unused => Some(None),
        _ => slot(oa, o).map(Some),
    }
}

fn src_opt(oa: &OpArray, o: Operand) -> Option<Option<Src>> {
    match o {
        Operand::Unused => Some(None),
        _ => src(oa, o).map(Some),
    }
}

/// A literal scalar or a homogeneous array as an operand; every other constant
/// is outside the compiled subset (a slot cannot hold null).
fn src(oa: &OpArray, o: Operand) -> Option<Src> {
    match o {
        Operand::Const(i) => match oa.literals.get(i as usize)? {
            Zval::Long(v) => Some(Src::Const(*v, M_INT)),
            Zval::Bool(b) => Some(Src::Const(*b as i64, M_BOOL)),
            Zval::Double(f) => Some(Src::Const(f.to_bits() as i64, M_FLOAT)),
            Zval::Str(s) => Some(Src::Const(s as *const ZStr as i64, M_STR)),
            Zval::Null => Some(Src::Const(0, M_NULL)),
            // an array literal is only usable while every element has one tag
            Zval::Arr(a) => {
                let tag = if a.is_empty() {
                    M_ARR_ANY
                } else if a.values().all(|v| matches!(v, Zval::Long(_))) {
                    M_ARR
                } else if a.values().all(|v| matches!(v, Zval::Str(_))) {
                    M_ARR_STR
                } else {
                    return None;
                };
                // Assignment/argument lowering copies the reference into
                // the arena before any mutation, preserving literal COW.
                Some(Src::Const(a as *const Rc<ZArray> as i64, tag))
            }
            _ => None,
        },
        Operand::Cv(_) | Operand::Tmp(_) => Some(Src::Slot(slot(oa, o)?)),
        _ => None,
    }
}

/// Operators `AssignOp` may carry (`ext` is the `Opcode` discriminant).
const ASSIGN_OPS: &[Opcode] = &[
    Opcode::Add,
    Opcode::Sub,
    Opcode::Mul,
    Opcode::Div,
    Opcode::Mod,
    Opcode::Sl,
    Opcode::Sr,
    Opcode::BwOr,
    Opcode::BwAnd,
    Opcode::BwXor,
    Opcode::Concat,
];

/// The class whole-program mode can hold in an arena: a plain, final-shaped
/// value type with no constructor, destructor, magic or typed property.
#[derive(Clone, Default)]
struct NodeClass {
    /// lowercased name, compared with `New`'s literal
    name: Vec<u8>,
    /// declared property name → node word index
    props: Vec<(ZStr, u32)>,
    /// the public, non-static methods a call site may name
    methods: Vec<(ZStr, Rc<Func>)>,
    /// each property's declared default, as the word a fresh node starts with
    defaults: Vec<i64>,
    /// the tag those words have, the seed of the property tag inference
    default_tags: Vec<u16>,
}

/// What the entry point needs to be compiled as native code: the arena node
/// class, and the two auto-global slots it reads.
#[derive(Clone, Default)]
struct Prog {
    class: NodeClass,
    /// `$argc` / `$argv` CV slots
    argc: Option<u32>,
    argv: Option<u32>,
    /// tag of each node property word (`M_OBJ` when unknown)
    prop_tags: Vec<u16>,
}

impl Prog {
    fn prop(&self, name: &[u8]) -> Option<u32> {
        self.class
            .props
            .iter()
            .find(|(n, _)| n.as_bytes().eq_ignore_ascii_case(name))
            .map(|(_, s)| *s)
    }
    fn method(&self, name: &[u8]) -> Option<&Rc<Func>> {
        self.class
            .methods
            .iter()
            .find(|(n, _)| n.as_bytes().eq_ignore_ascii_case(name))
            .map(|(_, f)| f)
    }
}

thread_local! {
    /// Set while a whole-program variant and its callees are being compiled,
    /// since a callee's `analyze` has no other way to learn the node class.
    static PROG: std::cell::RefCell<Option<Prog>> = const {
        std::cell::RefCell::new(None)
    };
}

fn prog() -> Option<Prog> {
    PROG.with(|p| p.borrow().clone())
}

/// The one class every `NEW` in the program names, if it can be represented.
/// The scan covers the entry body and every user function, because the
/// entry's own ops need not allocate anything (binarytrees' `main` never says
/// `new`). The class must be trivially constructible and destructible: the
/// arena never runs any of its code, so a class with any would diverge.
fn detect_class(oa: &OpArray, vm: &mut crate::vm::Vm) -> Option<NodeClass> {
    fn scan(oa: &OpArray, name: &mut Option<Vec<u8>>) -> Option<()> {
        for op in &oa.ops {
            if op.code != Opcode::New {
                continue;
            }
            let Operand::Const(c) = op.op1 else {
                return None;
            };
            let Zval::Str(s) = oa.literals.get(c as usize)? else {
                return None;
            };
            let lc = s.as_bytes().to_ascii_lowercase();
            match name {
                Some(n) if *n != lc => return None,
                Some(_) => {}
                None => *name = Some(lc),
            }
        }
        Some(())
    }
    let mut name: Option<Vec<u8>> = None;
    scan(oa, &mut name)?;
    for f in vm.functions.values() {
        if let crate::func::FuncBody::User(o) = &f.body {
            scan(o, &mut name)?;
        }
    }
    let Some(lc) = name else {
        // nothing is instantiated, so no node is ever allocated
        return Some(NodeClass::default());
    };
    let ce = vm.find_class_noload(&lc)?;
    if ce.parent.is_some() || ce.builtin.is_some() || ce.flags & crate::class::cflags::ENUM != 0 {
        return None;
    }
    let m = &ce.magic;
    if m.ctor.is_some()
        || m.dtor.is_some()
        || m.clone.is_some()
        || m.get.is_some()
        || m.set.is_some()
        || m.isset.is_some()
        || m.unset.is_some()
    {
        return None;
    }
    // a node word is 8 bytes and the arena allocates a fixed run of them
    if ce.slots.len() > 8 {
        return None;
    }
    // the default table is the authority once it exists (`PropInfo::default`
    // is consumed when it is built); before that, an absent expression means
    // the null default an untyped property gets
    let mut props = Vec::with_capacity(ce.slots.len());
    let mut defaults = Vec::with_capacity(ce.slots.len());
    let mut default_tags = Vec::with_capacity(ce.slots.len());
    for (i, p) in ce.slots.iter().enumerate() {
        use crate::func::acc;
        if p.is_static()
            || p.is_readonly()
            || p.is_virtual()
            || p.ty.is_some()
            || p.hooks[0].is_some()
            || p.hooks[1].is_some()
            || p.flags & acc::PPP_MASK != acc::PUBLIC
        {
            return None;
        }
        // A fresh node starts with the declared default. A default that is
        // not a scalar literal (a constant lookup, an array, an object) needs
        // code the arena never runs, so such a class stays interpreted.
        let (word, tag) = if ce.defaults_ready.get() {
            match ce.defaults.borrow().get(i) {
                Some(v) => default_word(v)?,
                None => (0, M_NULL),
            }
        } else {
            match &*p.default.borrow() {
                None => (0, M_NULL),
                Some(crate::constexpr::CExpr::Lit(v)) => default_word(v)?,
                Some(_) => return None,
            }
        };
        props.push((p.name.clone(), i as u32));
        defaults.push(word);
        default_tags.push(tag);
    }
    // a method call site names the method statically, so it must resolve in
    // this class; anything the compiled call could not represent (a non-public
    // or static method) simply stays unresolved and deopts on first call
    let methods = ce
        .methods
        .iter()
        .filter(|(_, f)| {
            !f.is_static() && !f.is_abstract() && f.visibility() == crate::func::acc::PUBLIC
        })
        .map(|(k, f)| (k.clone(), f.clone()))
        .collect();
    Some(NodeClass {
        name: lc,
        props,
        methods,
        defaults,
        default_tags,
    })
}

/// A property default's node word and tag. Strings share the class's interned
/// literal, which outlives every request-local native body.
fn default_word(v: &Zval) -> Option<(i64, u16)> {
    Some(match v {
        Zval::Null => (0, M_NULL),
        Zval::Long(n) => (*n, M_INT),
        Zval::Bool(b) => (*b as i64, M_BOOL),
        Zval::Double(f) => (f.to_bits() as i64, M_FLOAT),
        Zval::Str(s) => (s as *const ZStr as i64, M_STR),
        _ => return None,
    })
}

/// The entry point's `$argc`/`$argv` CV slots. Neither is a superglobal: the
/// CLI fills the globals of those names before the script starts, and the
/// main frame's CVs are those globals.
fn detect_globals(oa: &OpArray) -> (Option<u32>, Option<u32>) {
    let (mut argc, mut argv) = (None, None);
    for (i, v) in oa.vars.iter().enumerate() {
        match v.as_bytes() {
            b"argc" => argc = Some(i as u32),
            b"argv" => argv = Some(i as u32),
            _ => {}
        }
    }
    (argc, argv)
}

/// A command-line argument as the int its text prints, or `None` when the
/// text is not exactly that int (`"015"` prints as `"015"`, `"-0"` as
/// `"-0"`), where keeping the string is the only way to match PHP.
fn decimal(s: &[u8]) -> Option<i64> {
    let (neg, digits) = match s.split_first() {
        Some((b'-', rest)) => (true, rest),
        _ => (false, s),
    };
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    if digits.len() > 1 && digits[0] == b'0' || neg && digits == b"0" {
        return None;
    }
    std::str::from_utf8(s).ok()?.parse().ok()
}

/// The tag a property's word has, from the kinds its default and every store
/// put there. Scalars smaller than a word share the null word, so they keep
/// the null-ish marker that makes the ambiguous uses (text, keys, arguments)
/// deopt; a string is a pointer and null is the zero word, so it needs none.
fn prop_from_kinds(m: u16) -> Option<u16> {
    let nullish = if m & M_NULL != 0 { M_NULLISH } else { 0 };
    match m & !M_NULL {
        0 if nullish != 0 => Some(M_NULL),
        0 => None,
        M_OBJ => Some(M_OBJ),
        M_INT => Some(M_INT | nullish),
        M_BOOL => Some(M_BOOL | nullish),
        M_FLOAT => Some(M_FLOAT | nullish),
        M_STR => Some(M_STR),
        _ => None,
    }
}

/// The tag of each node property word, from the kinds the program stores into
/// it. A property no body stores into is null. The result is a hint: `run`
/// rejects any body whose store disagrees, so a wrong guess costs a compiled
/// run, never correctness.
fn infer_props(
    class: &NodeClass,
    func: &Func,
    oa: &OpArray,
    bodies: &[(Vec<u8>, Rc<Func>, Rc<OpArray>)],
) -> (Vec<u16>, Vec<usize>) {
    let nprops = class.props.len();
    if nprops == 0 {
        return (Vec::new(), Vec::new());
    }
    // A method compiles only after the methods it calls do: a callee that
    // cannot compile leaves its site unresolved for good (the table is
    // resolved once), so checkStr must wait for check.
    let mut visit = vec![false; bodies.len()];
    let mut order = Vec::with_capacity(bodies.len());
    loop {
        let before = order.len();
        for i in 0..bodies.len() {
            if visit[i] {
                continue;
            }
            let (_, f, body) = &bodies[i];
            let deps: Vec<Vec<u8>> = body
                .ops
                .iter()
                .filter(|op| op.code == Opcode::InitMethodCall)
                .filter(|op| match op.op2 {
                    Operand::Const(c) => {
                        !matches!(body.literals.get(c as usize), Some(Zval::Str(s))
                        if s.as_bytes().eq_ignore_ascii_case(f.name.as_bytes()))
                    }
                    _ => true,
                })
                .filter_map(|op| match op.op2 {
                    Operand::Const(c) => match body.literals.get(c as usize) {
                        Some(Zval::Str(s)) => {
                            let mut n = class.name.clone();
                            n.extend_from_slice(b"::");
                            n.extend_from_slice(&s.as_bytes().to_ascii_lowercase());
                            Some(n)
                        }
                        _ => None,
                    },
                    _ => None,
                })
                .collect();
            if deps.iter().any(|d| {
                bodies
                    .iter()
                    .position(|(k, ..)| k == d)
                    .is_some_and(|k| !visit[k])
            }) {
                continue;
            }
            visit[i] = true;
            order.push(i);
        }
        if order.len() == before {
            // a cycle: any order works, since the table is resolved after
            // all of the cycle's bodies are compiled
            order.extend((0..bodies.len()).filter(|i| !visit[*i]));
            break;
        }
    }

    // the declared defaults seed the kinds: a word no body stores into keeps
    // its default, and the tag has to say so
    let mut kinds = class.default_tags.clone();
    kinds.resize(nprops, 0);
    // the tag each body returns, by the name a call site uses for it
    // the tag a void or unused call result may actually carry: inference
    // starts at M_NULL, the tag a body with no value-returning path has
    let mut rets = vec![M_INT; bodies.len() + 1];
    let mut have_ret = vec![false; bodies.len() + 1];
    let mut all: Vec<(&Func, &OpArray)> = Vec::with_capacity(bodies.len() + 1);
    all.push((func, oa));
    all.extend(bodies.iter().map(|(_, f, o)| (&**f, &**o)));
    let idx = |name: &[u8]| bodies.iter().position(|(k, ..)| k == name).map(|i| i + 1);
    let order: Vec<usize> = order.into_iter().map(|i| i + 1).collect();
    for _round in 0..4 {
        let before = kinds.clone();
        let props: Vec<u16> = kinds
            .iter()
            .map(|m| prop_from_kinds(*m).unwrap_or(M_OBJ))
            .collect();
        let prog = Prog {
            class: class.clone(),
            prop_tags: props.clone(),
            ..Prog::default()
        };
        let mut changed = false;
        for &bi in order.iter().chain(std::iter::once(&0)) {
            let (f, body) = all[bi];
            let tags = [M_INT; MAX_ARGS];
            let Some((insts, callees, extra, _, _, this_slot)) =
                build(f, body, &tags, Some(&prog), None, &mut None)
            else {
                continue;
            };
            let n = insts.len();
            let succs: Vec<Vec<usize>> = insts
                .iter()
                .enumerate()
                .map(|(i, inst)| successors(inst, i, n))
                .collect();
            let mut init = vec![M_UNDEF; body.num_slots as usize + extra];
            for inst in &insts {
                if let Inst::Recv { dst, tag, .. } = *inst {
                    init[dst as usize] = tag;
                }
            }
            if let Some(k) = this_slot {
                init[k as usize] = M_OBJ;
            }
            let site_rets: Vec<u16> = callees
                .iter()
                .map(|c| idx(&c.0).map_or(M_NULL, |k| rets[k]))
                .collect();
            let self_calls = insts
                .iter()
                .any(|i| matches!(i, Inst::Call { callee: None, .. }));
            let found = if self_calls {
                [M_INT, M_BOOL, M_FLOAT, M_STR, M_NULL, M_OBJ]
                    .into_iter()
                    .find_map(|t| {
                        run(
                            &insts, &succs, &init, t, &site_rets, true, &props, false, false,
                        )
                        .filter(|(_, r)| r.is_none() || *r == Some(t))
                    })
            } else {
                run(
                    &insts, &succs, &init, M_INT, &site_rets, true, &props, false, false,
                )
            };
            // a body this subset cannot compile never runs compiled, so what
            // it stores cannot reach a compiled read
            let Some((masks, ret)) = found else {
                continue;
            };
            for (i, inst) in insts.iter().enumerate() {
                let Inst::ObjSet { slot, val, .. } = *inst else {
                    continue;
                };
                let Some(m) = &masks[i] else { continue };
                let Some(t) = tag_single(m, val) else {
                    continue;
                };
                let bit = if t == M_NULL { M_NULL } else { t };
                kinds[slot as usize] |= bit;
            }
            let r = ret.unwrap_or(M_NULL);
            if !have_ret[bi] || rets[bi] != r {
                rets[bi] = r;
                have_ret[bi] = true;
                changed = true;
            }
        }
        if !changed && kinds == before {
            break;
        }
    }
    let props = kinds
        .iter()
        .map(|m| prop_from_kinds(*m).unwrap_or(M_OBJ))
        .collect();
    (props, order)
}

/// Run `$this->execute(0)` for the entry point as whole-program native code,
/// if the body can be compiled. `false` leaves the interpreted path in charge:
/// everything a native run does is arena-local and its output is buffered, so
/// a caller that gets `false` can simply execute the frame again.
pub(crate) fn run_main(
    vm: &mut crate::vm::Vm,
    func: &Func,
    oa: &Rc<OpArray>,
    isolated: bool,
) -> bool {
    vm.jit_cache.start_stats();
    let result = if isolated {
        try_main(vm, func, oa)
    } else {
        Err(Fallback::MainContext)
    };
    record_boundary(vm, true, &result);
    result.is_ok()
}

fn try_main(vm: &mut crate::vm::Vm, func: &Func, oa: &Rc<OpArray>) -> Result<(), Fallback> {
    let analysis_allocations = crate::mem::pause();
    let (argc_slot, argv_slot) = detect_globals(oa);
    // the entry point of a node-class program may read and write nodes; the
    // class-context gate only applies when no such class was detected
    let class = detect_class(oa, vm);
    if !eligible_in(func, oa, class.is_some()) {
        return Err(Fallback::Ineligible);
    }
    let Some(class) = class else {
        return Err(Fallback::MainContext);
    };
    // the values the entry point reads, as the request left them
    let Some(frame) = vm.frames.last() else {
        return Err(Fallback::MainContext);
    };
    let argc = match argc_slot {
        Some(k) => match frame.slots.get(k as usize).map(|v| v.deref()) {
            Some(Zval::Long(n)) => n,
            _ => return Err(Fallback::MainContext),
        },
        None => 0,
    };
    let argv = match argv_slot {
        Some(k) => {
            let Some(Zval::Arr(a)) = frame.slots.get(k as usize).map(|v| v.deref()) else {
                return Err(Fallback::MainContext);
            };
            a.values()
                .map(|v| match v.deref() {
                    Zval::Str(s) => decimal(s.as_bytes()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        }
        None => Vec::new(),
    };
    // every body a compiled call can reach, named the way its call site names
    // it: a plain function by its lowercase name, a method by "class::method"
    let mut bodies: Vec<(Vec<u8>, Rc<Func>, Rc<OpArray>)> = Vec::new();
    for (k, f) in vm.functions.iter() {
        if let crate::func::FuncBody::User(o) = &f.body {
            bodies.push((k.as_bytes().to_vec(), f.clone(), o.clone()));
        }
    }
    for (k, f) in &class.methods {
        if let crate::func::FuncBody::User(o) = &f.body {
            let mut name = class.name.clone();
            name.extend_from_slice(b"::");
            name.extend_from_slice(k.as_bytes());
            bodies.push((name, f.clone(), o.clone()));
        }
    }
    let (prop_tags, order) = infer_props(&class, func, oa, &bodies);
    let node_words = class.props.len();
    PROG.with(|p| {
        *p.borrow_mut() = Some(Prog {
            class: class.clone(),
            argc: argc_slot,
            argv: argv_slot,
            prop_tags: prop_tags.clone(),
        })
    });
    // Compile the methods in dependency order before the entry point: a
    // method's call table is resolved once, so every callee must have its
    // variant before its caller's table is filled.
    for &i in &order {
        let Some((_, f, o)) = bodies.get(i - 1) else {
            continue;
        };
        let _ = vm
            .jit_cache
            .state(o)
            .jit_entry(o, f, vm, INT_SIG | PROG_BIT);
    }
    let state = vm.jit_cache.state(oa);
    let entry = state.jit_entry(oa, func, vm, INT_SIG | PROG_BIT);
    PROG.with(|p| *p.borrow_mut() = None);
    drop(analysis_allocations);
    // the script's `return` value is handed back as a `Zval`, which a node
    // cannot become; such a body stays in the interpreter
    let entry = entry?;
    if entry.ret & M_OBJ != 0 {
        return Err(Fallback::MainContext);
    }
    let arena = Arena {
        node_words,
        argc,
        argv,
        ..Arena::default()
    };
    let v = run_entry(vm, &state, entry, &[0; MAX_ARGS], arena, true)?;
    // The main frame remains in place after execution.
    vm.main_finished = true;
    vm.nested_ret = v;
    Ok(())
}

pub(crate) fn run_user(
    vm: &mut crate::vm::Vm,
    call: &crate::vm::Call,
    oa: &Rc<OpArray>,
    nested: bool,
) -> Option<Zval> {
    vm.jit_cache.start_stats();
    let result = try_user(vm, call, oa, nested);
    record_boundary(vm, false, &result);
    result.ok()
}

fn try_user(
    vm: &mut crate::vm::Vm,
    call: &crate::vm::Call,
    oa: &Rc<OpArray>,
    nested: bool,
) -> Result<Zval, Fallback> {
    if nested
        || call.is_ctor
        || vm.exc_handler_call
        || vm.error_handler_call
        || call.named.is_some()
        || call.closure.is_some()
    {
        return Err(Fallback::CallContext);
    }
    let func = &call.func;
    let web_request = matches!(vm.sapi_name, "cli-server" | "fpm-fcgi");
    // A previously established rejection of the body applies before we
    // allocate default arguments or inspect array contents to build a tag.
    let existing = if web_request {
        let state = vm.jit_cache.existing_state(oa);
        if let Some(reason) = state.and_then(|state| state.entry_rejection(false)) {
            if let Some(stats) = &mut vm.jit_cache.stats {
                stats.early_rejections += 1;
                if matches!(reason, Fallback::CompileRejected) {
                    stats.structural_cache_hits += 1;
                }
            }
            return Err(reason);
        }
        // The first eligible call already established that this body needs
        // warmup. Count later arity-compatible calls cheaply and validate
        // the complete signature once native entry becomes possible.
        if (func.required as usize..=func.params.len()).contains(&call.args.len())
            && state.is_some_and(|state| state.consume_web_warmup())
        {
            if let Some(stats) = &mut vm.jit_cache.stats {
                stats.early_warmups += 1;
            }
            return Err(Fallback::WarmingUp);
        }
        state.cloned()
    } else {
        None
    };
    let full = full_args(func, &call.args).ok_or(Fallback::Arguments)?;
    let sig = sig_for(&full)
        .filter(|sig| sig_ok(func, *sig))
        .ok_or(Fallback::Arguments)?;
    let state = existing.unwrap_or_else(|| vm.jit_cache.state(oa));
    if !state.ready_for_direct_call(oa, web_request) {
        return Err(Fallback::WarmingUp);
    }
    let entry = state.jit_entry(oa, func, vm, sig)?;
    let mut arena = Arena::default();
    let mut args = [0; MAX_ARGS];
    for (slot, arg) in args.iter_mut().zip(full.as_ref()) {
        *slot = arg_word(&mut arena, arg);
    }
    run_entry(vm, &state, entry, &args, arena, false)
}

fn record_boundary<T>(vm: &mut crate::vm::Vm, main: bool, result: &Result<T, Fallback>) {
    if let Some(stats) = vm.jit_cache.boundary(main) {
        match result {
            Ok(_) => stats.completed += 1,
            Err(reason) => stats.fallbacks[*reason as usize] += 1,
        }
    }
}

fn run_entry(
    vm: &mut crate::vm::Vm,
    state: &CodeState,
    entry: JitEntry,
    args: &[i64; MAX_ARGS],
    mut arena: Arena,
    main: bool,
) -> Result<Zval, Fallback> {
    if let Some(stats) = vm.jit_cache.boundary(main) {
        stats.entered += 1;
    }
    let mut out = 0;
    let status = unsafe {
        invoke(
            entry.entry,
            args.as_ptr(),
            &mut out,
            vm,
            entry.table as *const JitDesc,
            &mut arena,
        )
    };
    if status >= ST_DEOPT {
        state.jit_deopts.set(state.jit_deopts.get() + 1);
        return Err(Fallback::native(status));
    }
    // Batched output would change callback boundaries and can attribute the
    // first output in a function to the caller's line.
    if !arena.out.is_empty() && (!vm.ob.is_empty() || !main && !vm.headers_sent) {
        state.jit_deopts.set(state.jit_deopts.get() + 1);
        return Err(Fallback::Output);
    }
    state.jit_deopts.set(0);
    if !arena.out.is_empty() {
        vm.echo_bytes(&arena.out);
    }
    // Clone pointer results while the invocation's arena is still alive.
    Ok(match status {
        ST_BOOL => Zval::Bool(out != 0),
        ST_NULL => Zval::Null,
        ST_FLOAT => Zval::Double(f64::from_bits(out as u64)),
        ST_STR => Zval::Str(unsafe { (*(out as *const ZStr)).clone() }),
        ST_ARR => Zval::Arr(unsafe { (*(out as *const Rc<ZArray>)).clone() }),
        _ => Zval::Long(out),
    })
}

/// Cheap checks done before the body scan.
fn eligible(func: &Func, oa: &OpArray) -> bool {
    // whole-program variants carry a receiver slot and lower object ops via
    // the detected node class, so the class-context scan below does not apply
    eligible_in(func, oa, PROG.with(|p| p.borrow().is_some()))
}

fn eligible_in(func: &Func, oa: &OpArray, whole_program: bool) -> bool {
    // `#[\Deprecated]`/`#[\NoDiscard]` report on every call in `do_call`;
    // compiling the body itself would skip that frame path (including a
    // recursive self-call, which needs no callee table entry).
    if func.flags & (crate::func::acc::DEPRECATED | crate::func::acc::NODISCARD) != 0 {
        return false;
    }
    !func.is_closure()
        && !func.returns_ref()
        && !func.is_variadic()
        && func.params.len() <= MAX_ARGS
        && func
            .params
            .iter()
            .all(|p| {
                !p.by_ref
                    && !p.prefer_ref
                    && !p.variadic
                    // a default that would be evaluated at runtime, or a
                    // non-scalar literal, stays in the interpreter:
                    // fill_defaults only supplies scalar literals
                    && p.default.as_ref().is_none_or(|d| {
                        matches!(
                            d,
                            crate::constexpr::CExpr::Lit(
                                Zval::Long(_)
                                    | Zval::Bool(_)
                                    | Zval::Double(_)
                                    | Zval::Str(_)
                                    | Zval::Null
                            )
                        )
                    })
            })
        // a superglobal read would see the interpreter's global table, which a
        // compiled body does not have
        && oa.auto_globals.is_empty()
        && oa.try_catch.is_empty()
        && !oa.is_generator
        // A compiled method receives only its arguments: no `$this`, no late
        // static binding scope, no static properties. Reject every op that
        // would read that context explicitly, so relaxing the `call.this`
        // gate cannot compile a body that needs the interpreter's frame.
        && (whole_program
            || !oa.ops.iter().any(|o| {
            matches!(
                o.code,
                Opcode::FetchThis
                    | Opcode::IssetIsEmptyThis
                    | Opcode::FetchObjR
                    | Opcode::FetchObjIs
                    | Opcode::FetchObjFuncArg
                    | Opcode::PathObj
                    | Opcode::FetchStaticPropR
                    | Opcode::FetchStaticPropIs
                    | Opcode::FetchStaticPropFuncArg
                    | Opcode::FetchClassConstant
                    | Opcode::FetchClassName
                    | Opcode::FetchClass
                    | Opcode::GetCalledClass
            )
        }))
        && !oa.ops.is_empty()
}

/// The intrinsic a named call site may lower to. The VM must have the internal
/// function and no user function may shadow the name, the same precedence
/// `find_function` applies.
fn intrinsic_for(vm: Option<&crate::vm::Vm>, name: &[u8]) -> Option<Intrinsic> {
    let vm = vm?;
    let id = Intrinsic::from_name(name)?;
    let lc = name
        .strip_prefix(b"\\")
        .unwrap_or(name)
        .to_ascii_lowercase();
    if !vm.builtin_fns.contains_key(lc.as_slice()) {
        return None;
    }
    match vm.functions.get(lc.as_slice()) {
        Some(f) if matches!(f.body, crate::func::FuncBody::User(_)) => None,
        _ => Some(id),
    }
}

/// The value of an intrinsic whose arguments are all literals, so the whole
/// call folds at compile time. `hrtime` is never folded, and a division or
/// `abs` that would throw or widen stays for the interpreter.
fn fold_intrinsic(id: Intrinsic, args: &[Option<Src>; 2]) -> Option<i64> {
    let arg = |n: usize| match args[n] {
        Some(Src::Const(v, t)) => Some((v, t)),
        _ => None,
    };
    match id {
        Intrinsic::Strlen => {
            let (p, t) = arg(0)?;
            if t != M_STR {
                return None;
            }
            Some(unsafe { (&*(p as *const ZStr)).len() as i64 })
        }
        Intrinsic::Count => {
            let (p, t) = arg(0)?;
            if !is_array(t) {
                return None;
            }
            Some(unsafe { (*(p as *const Rc<ZArray>)).len() as i64 })
        }
        Intrinsic::Intdiv => {
            let ((n, tn), (d, td)) = (arg(0)?, arg(1)?);
            (tn == M_INT && td == M_INT && d != 0 && !(n == i64::MIN && d == -1)).then(|| n / d)
        }
        Intrinsic::Abs => {
            let (v, t) = arg(0)?;
            (t == M_INT && v != i64::MIN).then(|| v.abs())
        }
        // an array literal is not in the arena the body allocates from
        Intrinsic::Hrtime | Intrinsic::Range => None,
    }
}

/// The call being set up between its `INIT` and `DO`: what it is, the
/// arguments sent so far, and the op index of its `INIT`. Calls nest, so the
/// outermost is first and a `DO_FCALL` closes the innermost.
struct OpenCall {
    open: Open,
    seen: u64,
    init: usize,
    /// nesting depth, which picks the call's argument buffer
    depth: u32,
    /// the sources sent so far, by argument number
    args: [Option<Src>; MAX_ARGS],
    /// the literal name of a named call, resolved at `DO_FCALL` once the
    /// arguments are known (an internal call may lower to an intrinsic)
    name: Option<Box<[u8]>>,
    /// the intrinsic this name names, when the VM's internal table has one
    intrinsic: Option<Intrinsic>,
}

impl OpenCall {
    fn new(open: Open, init: usize, depth: u32) -> Self {
        Self {
            open,
            seen: 0,
            init,
            depth,
            args: [None; MAX_ARGS],
            name: None,
            intrinsic: None,
        }
    }
}

/// The call being set up between its `INIT` and `DO`.
enum Open {
    SelfCall,
    /// a free function call: its callee site is added at `DO_FCALL`, since an
    /// internal callee may become an intrinsic instead
    User,
    /// a site already registered in the callee table (a literal static call)
    Callee(u32),
    /// a method site (index into the callee table) and its argument count
    Method(u32, u8),
    /// a call to this same method: the receiver is sent, but the call goes
    /// straight to this function's own entry point
    MethodSelf(u8),
}

fn build(
    func: &Func,
    oa: &OpArray,
    tags: &[u16],
    prog: Option<&Prog>,
    vm: Option<&crate::vm::Vm>,
    unsupported: &mut Option<Opcode>,
) -> Option<(
    Vec<Inst>,
    Vec<JitSite>,
    usize,
    Vec<[Option<Src>; MAX_ARGS]>,
    u32,
    Option<u32>,
)> {
    let mut reject_opcode = |opcode| {
        *unsupported = Some(opcode);
        None
    };
    let ops = &oa.ops;
    let n = ops.len();
    let nparams = func.params.len();
    // `BindGlobal` is lowered as a value copy, not the interpreter's ZRef
    // alias. That is sound for a body that never writes the bound CV: no
    // compiled op touches the global table (`$GLOBALS`/`$_SESSION` read
    // through FETCH_R, which this subset does not lower), and a call that
    // could reach such an op leaves native code and replays the whole body in
    // the interpreter before any observable effect.
    let bound: Vec<u32> = ops
        .iter()
        .filter(|o| o.code == Opcode::BindGlobal)
        .filter_map(|o| match o.op1 {
            Operand::Cv(c) => Some(c),
            _ => None,
        })
        .collect();
    let globals_ok = bound.is_empty()
        || !ops.iter().any(|o| {
            // a write to a CV that `global` bound would be lost: the JIT slot
            // is a copy, so the interpreter's alias semantics would diverge
            matches!(
                o.code,
                Opcode::Assign
                    | Opcode::AssignRef
                    | Opcode::AssignDim
                    | Opcode::AssignDimOp
                    | Opcode::AssignOp
                    | Opcode::PreInc
                    | Opcode::PreDec
                    | Opcode::PostInc
                    | Opcode::PostDec
                    | Opcode::UnsetCv
            ) && matches!(o.op1, Operand::Cv(c) if bound.contains(&c))
        });
    let mut middle = vec![false; n];
    let mut insts = Vec::with_capacity(n);
    let mut callees: Vec<JitSite> = Vec::new();
    // the sources each call site sends, by argument number
    let mut site_args: Vec<[Option<Src>; MAX_ARGS]> = Vec::new();
    // the calls being set up, outermost first
    let mut opens: Vec<OpenCall> = Vec::new();
    // how many argument buffers the body needs
    let mut bufs = 1u32;
    // an ASSIGN_DIM whose value operand has not been seen yet
    let mut pending_dim: Option<(u32, Option<Src>, Option<u32>, Option<Opcode>)> = None;
    // an ASSIGN_OBJ waiting for its value operand
    let mut pending_obj: Option<(Src, u32, Option<u32>)> = None;
    // the nullary constructor call a `NEW` skips
    let mut skip_dofcall: Option<usize> = None;
    // the entry point's `$argv` slot, whose element reads become `ArgvN`
    let entry = prog.filter(|_| func.name.is_empty());
    let argv_slot = entry.and_then(|p| p.argv);
    // the value a PATH_BEGIN/PATH_DIM chain has resolved so far, and the
    // slots the compiler never allocated for the values it reads
    let mut path: Option<u32> = None;
    let mut extra = 0usize;
    // A method body reads `$this` from the op the compiler leaves UNUSED; the
    // caller passes the node pointer in the last argument slot, so the body
    // gets a slot of its own to hold it.
    let this_slot = if prog.is_some() && func.scope.is_some() {
        let k = oa.num_slots + extra as u32;
        extra += 1;
        Some(k)
    } else {
        None
    };
    let this_src = |o: Operand| -> Option<Src> {
        match o {
            Operand::Unused => Some(Src::Slot(this_slot?)),
            _ => src(oa, o),
        }
    };
    // the array each live foreach iterator walks (`FE_FETCH` only names the
    // cursor slot), and the loop bodies to check for writes to that array
    let mut iters: Vec<Option<(Src, usize)>> = vec![None; oa.num_slots as usize];
    let mut loops: Vec<(usize, usize, Option<u32>)> = Vec::new();
    for (i, op) in ops.iter().enumerate() {
        // the `DO_FCALL` a constructor-less `NEW` jumps over: its arguments
        // are never evaluated, so no call is open at this op
        if skip_dofcall == Some(i) {
            skip_dofcall = None;
            insts.push(Inst::Nop);
            continue;
        }
        let target = || -> Option<u32> { ((op.jmp as usize) < n).then_some(op.jmp) };
        let inst = match op.code {
            // every body of a whole-program run allocates its nodes in the
            // arena, so `NEW` names the one detected class wherever it is
            Opcode::New if prog.is_some() => {
                let p = prog?;
                let Operand::Const(c) = op.op1 else {
                    return None;
                };
                let Some(Zval::Str(name)) = oa.literals.get(c as usize) else {
                    return None;
                };
                if !name.as_bytes().eq_ignore_ascii_case(&p.class.name) {
                    return None;
                }
                // a constructor would run its body, which the arena cannot
                // represent; `patch_to_here` makes the skip a fixed shape
                if op.jmp as usize != i + 2
                    || ops.get(i + 1).map(|o| o.code) != Some(Opcode::DoFcall)
                {
                    return None;
                }
                skip_dofcall = Some(i + 1);
                Inst::ObjNew {
                    dst: slot(oa, op.result)?,
                }
            }
            Opcode::FetchObjR if prog.is_some() => {
                if op.ext != 0 {
                    return None;
                }
                let p = prog?;
                let Operand::Const(c) = op.op2 else {
                    return None;
                };
                let Some(Zval::Str(name)) = oa.literals.get(c as usize) else {
                    return None;
                };
                Inst::ObjGet {
                    obj: this_src(op.op1)?,
                    slot: p.prop(name.as_bytes())?,
                    dst: slot(oa, op.result)?,
                }
            }
            Opcode::AssignObj if prog.is_some() => {
                let p = prog?;
                let Operand::Const(c) = op.op2 else {
                    return None;
                };
                let Some(Zval::Str(name)) = oa.literals.get(c as usize) else {
                    return None;
                };
                pending_obj = Some((
                    this_src(op.op1)?,
                    p.prop(name.as_bytes())?,
                    opt_slot(oa, op.result)?,
                ));
                Inst::Nop
            }
            // `$argv[1]`: the argument as the int its text names
            Opcode::FetchDimR if argv_slot.is_some() && slot(oa, op.op1) == argv_slot => {
                let Operand::Const(c) = op.op2 else {
                    return None;
                };
                let Some(Zval::Long(k)) = oa.literals.get(c as usize) else {
                    return None;
                };
                Inst::ArgvN {
                    index: *k,
                    dst: slot(oa, op.result)?,
                }
            }
            // only a local of the program's own body is unset; a read after
            // it sees the slot's defopt null
            Opcode::UnsetCv if prog.is_some() => {
                if op.op2 != Operand::Unused || op.result != Operand::Unused {
                    return None;
                }
                Inst::Unset {
                    slot: slot(oa, op.op1)?,
                }
            }
            Opcode::Nop | Opcode::Free => Inst::Nop,
            // `VERIFY_RETURN_TYPE` can throw a TypeError even when it verifies
            // no value: `function f(): mixed {}` has an implicit null return
            // that `mixed` rejects. A compiled body has no path to raise it,
            // so any function carrying this op stays in the interpreter.
            Opcode::VerifyReturnType => return reject_opcode(op.code),
            // RecvInit's literal default is supplied by fill_defaults at the
            // call site, so the compiled body always finds every parameter's
            // word in the argument buffer and both RECV forms are one copy.
            Opcode::Recv | Opcode::RecvInit => {
                let arg = match op.op1 {
                    Operand::Const(c) => lit_long(oa, c)?,
                    _ => return None,
                };
                if arg < 1 || arg as usize > nparams {
                    return None;
                }
                Inst::Recv {
                    arg: arg as u32,
                    dst: slot(oa, op.result)?,
                    tag: tags[arg as usize - 1],
                }
            }
            Opcode::QmAssign => Inst::Copy {
                src: src(oa, op.op1)?,
                dst: opt_slot(oa, op.result)?,
            },
            Opcode::Assign => Inst::Assign {
                src: src(oa, op.op2)?,
                dst: slot(oa, op.op1)?,
                res: opt_slot(oa, op.result)?,
            },
            Opcode::AssignOp => Inst::AssignOp {
                op: *ASSIGN_OPS.iter().find(|o| **o as u32 == op.ext)?,
                lhs: slot(oa, op.op1)?,
                rhs: src(oa, op.op2)?,
                res: opt_slot(oa, op.result)?,
            },
            Opcode::InitArray | Opcode::AddArrayElement if op.ext == 0 => {
                let arr = slot(oa, op.result)?;
                let (key, val) = (src_opt(oa, op.op2)?, src(oa, op.op1)?);
                if op.code == Opcode::InitArray {
                    Inst::NewArr { dst: arr, key, val }
                } else {
                    Inst::ArrPush { arr, key, val }
                }
            }
            Opcode::FetchDimR => Inst::DimGet {
                arr: slot(oa, op.op1)?,
                key: src(oa, op.op2)?,
                dst: slot(oa, op.result)?,
            },
            // ASSIGN_DIM is followed by the op that carries the value
            Opcode::AssignDim | Opcode::AssignDimOp => {
                let bin = if op.code == Opcode::AssignDimOp {
                    Some(*ASSIGN_OPS.iter().find(|o| **o as u32 == op.ext)?)
                } else {
                    None
                };
                pending_dim = Some((
                    slot(oa, op.op1)?,
                    src_opt(oa, op.op2)?,
                    opt_slot(oa, op.result)?,
                    bin,
                ));
                Inst::Nop
            }
            Opcode::OpData => {
                if op.op2 != Operand::Unused || op.result != Operand::Unused {
                    return None;
                }
                if let Some((obj, slot, res)) = pending_obj.take() {
                    insts.push(Inst::ObjSet {
                        obj,
                        slot,
                        val: src(oa, op.op1)?,
                        res,
                    });
                    continue;
                }
                let (arr, key, res, bin) = pending_dim.take()?;
                let val = src(oa, op.op1)?;
                match bin {
                    // a compound write reads the element first, so it needs a key
                    Some(op) => Inst::ArrSetOp {
                        arr,
                        key: key?,
                        op,
                        val,
                        res,
                    },
                    None => Inst::ArrSet { arr, key, val, res },
                }
            }
            Opcode::FeResetR => {
                let it = slot(oa, op.result)?;
                let arr = src(oa, op.op1)?;
                iters[it as usize] = Some((arr, i));
                Inst::FeReset { arr, it }
            }
            Opcode::FeFetchR => {
                let it = slot(oa, op.op1)?;
                let (arr, start) = iters[it as usize]?;
                let end = target()?;
                let val = slot(oa, op.op2)?;
                loops.push((start, end as usize, arr.slot()));
                Inst::FeFetch {
                    arr,
                    it,
                    key: opt_slot(oa, op.result)?,
                    val,
                    end,
                }
            }
            Opcode::FeFree => Inst::Nop,
            Opcode::Add
            | Opcode::Sub
            | Opcode::Mul
            | Opcode::Div
            | Opcode::Mod
            | Opcode::Sl
            | Opcode::Sr
            | Opcode::BwOr
            | Opcode::BwAnd
            | Opcode::BwXor
            | Opcode::BoolXor
            | Opcode::IsIdentical
            | Opcode::IsNotIdentical
            | Opcode::IsEqual
            | Opcode::IsNotEqual
            | Opcode::IsSmaller
            | Opcode::IsSmallerOrEqual
            | Opcode::Spaceship
            | Opcode::Case
            | Opcode::CaseStrict
            | Opcode::Concat => Inst::Bin {
                op: op.code,
                a: src(oa, op.op1)?,
                b: src(oa, op.op2)?,
                dst: opt_slot(oa, op.result)?,
            },
            Opcode::BwNot | Opcode::BoolNot | Opcode::Bool => Inst::Un {
                op: op.code,
                a: src(oa, op.op1)?,
                dst: opt_slot(oa, op.result)?,
            },
            Opcode::IssetIsEmptyCv if op.op2 == Operand::Unused => Inst::IssetEmpty {
                empty: op.ext & 1 != 0,
                a: src(oa, op.op1)?,
                dst: opt_slot(oa, op.result)?,
            },
            Opcode::TypeCheck => Inst::TypeCheck {
                src: src(oa, op.op1)?,
                mask: op.ext,
                dst: opt_slot(oa, op.result)?,
            },
            Opcode::FetchConstant => {
                let (name, tag) = const_fetch(oa, op, vm)?;
                Inst::FetchConst {
                    name,
                    tag,
                    dst: slot(oa, op.result)?,
                }
            }
            Opcode::BindGlobal if globals_ok && vm.is_some() => {
                let (name, tag) = global_fetch(oa, op, vm)?;
                Inst::BindGlobal {
                    name,
                    tag,
                    dst: slot(oa, op.op1)?,
                }
            }
            Opcode::IssetIsEmptyDimObj => Inst::IssetDim {
                empty: op.ext & 1 != 0,
                arr: slot(oa, op.op1)?,
                key: src(oa, op.op2)?,
                dst: opt_slot(oa, op.result)?,
            },
            // the dedicated `count($a)` / `sizeof($a)` opcode
            Opcode::Count => Inst::Intrinsic {
                id: Intrinsic::Count,
                args: [Some(src(oa, op.op1)?), None],
                dst: Some(slot(oa, op.result)?),
            },
            Opcode::PreInc | Opcode::PreDec | Opcode::PostInc | Opcode::PostDec => Inst::Inc {
                dec: matches!(op.code, Opcode::PreDec | Opcode::PostDec),
                post: matches!(op.code, Opcode::PostInc | Opcode::PostDec),
                slot: slot(oa, op.op1)?,
                res: opt_slot(oa, op.result)?,
            },
            Opcode::Cast => Inst::Cast {
                kind: match op.ext {
                    1..=4 => op.ext as u8,
                    _ => return None,
                },
                a: src(oa, op.op1)?,
                dst: opt_slot(oa, op.result)?,
            },
            Opcode::Jmp => Inst::Jmp { target: target()? },
            Opcode::JmpZ | Opcode::JmpNz => Inst::JmpIf {
                nz: op.code == Opcode::JmpNz,
                a: src(oa, op.op1)?,
                target: target()?,
            },
            Opcode::JmpZEx | Opcode::JmpNzEx => Inst::JmpEx {
                nz: op.code == Opcode::JmpNzEx,
                a: src(oa, op.op1)?,
                target: target()?,
                res: opt_slot(oa, op.result)?,
            },
            Opcode::JmpSet => Inst::JmpSet {
                a: src(oa, op.op1)?,
                target: target()?,
                res: opt_slot(oa, op.result)?,
            },
            Opcode::Coalesce => Inst::Coalesce {
                a: src(oa, op.op1)?,
                target: target()?,
                res: opt_slot(oa, op.result)?,
            },
            Opcode::Return => Inst::Return {
                src: match op.op1 {
                    Operand::Unused => None,
                    o => Some(src(oa, o)?),
                },
            },
            // every object the program can hold is a node of the detected
            // class, so the method is resolved by name through that class
            Opcode::InitMethodCall if prog.is_some() => {
                let p = prog?;
                if op.result != Operand::Unused {
                    return None;
                }
                let Operand::Const(c) = op.op2 else {
                    return None;
                };
                let Some(Zval::Str(name)) = oa.literals.get(c as usize) else {
                    return None;
                };
                let callee = p.method(name.as_bytes())?;
                // `$this` shares the argument buffer, which has MAX_ARGS slots
                if callee.params.len() >= MAX_ARGS {
                    return None;
                }
                let mut full = p.class.name.clone();
                full.extend_from_slice(b"::");
                full.extend_from_slice(&name.as_bytes().to_ascii_lowercase());
                let depth = opens.len() as u32;
                let nparams = callee.params.len() as u8;
                // a recursive method call needs no table entry: its own entry
                // point is already known even while its table is unresolved
                if func.scope.is_some()
                    && name.as_bytes().eq_ignore_ascii_case(func.name.as_bytes())
                {
                    let mut call = OpenCall::new(Open::MethodSelf(nparams), i, depth);
                    call.seen = 1 << (MAX_ARGS - 1);
                    opens.push(call);
                } else {
                    callees.push((full.into_boxed_slice(), 0, 0, 0));
                    site_args.push([None; MAX_ARGS]);
                    let mut call =
                        OpenCall::new(Open::Method(callees.len() as u32 - 1, nparams), i, depth);
                    call.seen = 1 << (MAX_ARGS - 1);
                    opens.push(call);
                }
                Inst::SendThis {
                    src: this_src(op.op1)?,
                    buf: depth,
                }
            }
            Opcode::InitFcallByName => {
                if op.op1 != Operand::Unused || op.result != Operand::Unused {
                    return None;
                }
                let Operand::Const(c) = op.op2 else {
                    return None;
                };
                let Some(Zval::Str(name)) = oa.literals.get(c as usize) else {
                    return None;
                };
                let depth = opens.len() as u32;
                let call = if name.as_bytes().eq_ignore_ascii_case(func.name.as_bytes()) {
                    OpenCall::new(Open::SelfCall, i, depth)
                } else {
                    let mut call = OpenCall::new(Open::User, i, depth);
                    call.intrinsic = intrinsic_for(vm, name.as_bytes());
                    call.name = Some(name.as_bytes().to_vec().into_boxed_slice());
                    call
                };
                opens.push(call);
                Inst::Nop
            }
            // `Foo::bar()` with a literal class and method name: no receiver is
            // sent, so it is the same compiled call as a free function. The
            // callee is resolved by `lookup_callable` through a marked
            // "class::method" name, which confirms Zend would dispatch
            // directly to a plain public static method. self::/parent::/
            // static:: (and dynamic class operands) depend on the caller's
            // late-static-binding scope, which a compiled body does not carry,
            // so they stay in the interpreter.
            Opcode::InitStaticMethodCall => {
                if op.result != Operand::Unused
                    || op.ext & crate::opcode::PARENT_HOOK != 0
                    || op.ext & 0xff != crate::opcode::fetch_class::DEFAULT
                {
                    return None;
                }
                let Operand::Const(cc) = op.op1 else {
                    return None;
                };
                let Operand::Const(mc) = op.op2 else {
                    return None;
                };
                let Some(Zval::Str(class)) = oa.literals.get(cc as usize) else {
                    return None;
                };
                let Some(Zval::Str(method)) = oa.literals.get(mc as usize) else {
                    return None;
                };
                let mut full = vec![STATIC_CALL_MARK];
                full.extend_from_slice(&class.as_bytes().to_ascii_lowercase());
                full.extend_from_slice(b"::");
                full.extend_from_slice(&method.as_bytes().to_ascii_lowercase());
                callees.push((full.into_boxed_slice(), 0, 0, 0));
                site_args.push([None; MAX_ARGS]);
                let depth = opens.len() as u32;
                opens.push(OpenCall::new(
                    Open::Callee(callees.len() as u32 - 1),
                    i,
                    depth,
                ));
                Inst::Nop
            }
            Opcode::SendVal | Opcode::SendVar | Opcode::SendVarEx => {
                let call = opens.last_mut()?;
                if op.op2 != Operand::Unused {
                    return None;
                }
                let argno = op.ext & 0xff;
                // the argument buffer has MAX_ARGS slots, each sent once
                if argno == 0 || argno as usize > MAX_ARGS || call.seen & (1 << (argno - 1)) != 0 {
                    return None;
                }
                call.seen |= 1 << (argno - 1);
                let s = match op.op1 {
                    Operand::Path => Src::Slot(path.take()?),
                    o => src(oa, o)?,
                };
                call.args[argno as usize - 1] = Some(s);
                if let Open::Callee(k) = call.open
                    && let Some(at) = site_args[k as usize].get_mut(argno as usize - 1)
                {
                    *at = Some(s);
                }
                Inst::Send {
                    argno,
                    src: s,
                    buf: call.depth,
                }
            }
            Opcode::DoFcall => {
                let call = opens.pop()?;
                for m in &mut middle[call.init + 1..=i] {
                    *m = true;
                }
                let dst = opt_slot(oa, op.result)?;
                match call.open {
                    Open::SelfCall => {
                        // exactly the parameters, each once
                        if call.seen != (1u64 << nparams) - 1 {
                            return None;
                        }
                        bufs = bufs.max(call.depth + 1);
                        Inst::Call {
                            dst,
                            callee: None,
                            buf: call.depth,
                        }
                    }
                    Open::User => {
                        bufs = bufs.max(call.depth + 1);
                        // an internal call the tags and arity fit stays in
                        // native code; anything else is a named site as before
                        let intrinsic = call.intrinsic.filter(|id| {
                            call.seen == (1u64 << id.arity()) - 1
                                && (0..id.arity()).all(|n| call.args[n].is_some())
                                // `hrtime(false)` returns an array, so only a
                                // literal `true` may take the int path
                                && (*id != Intrinsic::Hrtime
                                    || matches!(call.args[0], Some(Src::Const(1, M_BOOL))))
                        });
                        match intrinsic {
                            Some(id) => {
                                let args = [call.args[0], call.args[1]];
                                match fold_intrinsic(id, &args) {
                                    Some(v) => Inst::Copy {
                                        src: Src::Const(v, M_INT),
                                        dst,
                                    },
                                    None => Inst::Intrinsic { id, args, dst },
                                }
                            }
                            None => {
                                let name = call.name?;
                                callees.push((name, call.seen, 0, 0));
                                site_args.push(call.args);
                                Inst::Call {
                                    dst,
                                    callee: Some(callees.len() as u32 - 1),
                                    buf: call.depth,
                                }
                            }
                        }
                    }
                    Open::Callee(k) => {
                        callees[k as usize].1 = call.seen;
                        bufs = bufs.max(call.depth + 1);
                        Inst::Call {
                            dst,
                            callee: Some(k),
                            buf: call.depth,
                        }
                    }
                    Open::MethodSelf(nparams) => {
                        let want = (1u64 << nparams) - 1 | 1 << (MAX_ARGS - 1);
                        if call.seen != want {
                            return None;
                        }
                        bufs = bufs.max(call.depth + 1);
                        Inst::Call {
                            dst,
                            callee: None,
                            buf: call.depth,
                        }
                    }
                    Open::Method(k, nparams) => {
                        // the parameters, each once, plus the receiver
                        let want = (1u64 << nparams) - 1 | 1 << (MAX_ARGS - 1);
                        if call.seen != want {
                            return None;
                        }
                        callees[k as usize].1 = (1u64 << nparams) - 1;
                        bufs = bufs.max(call.depth + 1);
                        Inst::Call {
                            dst,
                            callee: Some(k),
                            buf: call.depth,
                        }
                    }
                }
            }
            Opcode::Echo => Inst::Echo {
                src: src(oa, op.op1)?,
            },
            // PHP 8.5 builds a `.` chain in a rope: the first operand's text
            // starts it, each later one is appended
            Opcode::RopeInit => Inst::RopeInit {
                src: src(oa, op.op1)?,
                dst: slot(oa, op.result)?,
            },
            Opcode::RopeAdd => Inst::RopeAdd {
                acc: slot(oa, op.op1)?,
                src: src(oa, op.op2)?,
                dst: slot(oa, op.result)?,
            },
            // a path argument resolves a writable location; only a plain
            // variable base with dim fetches is in the compiled subset, and
            // each fetch is read like FETCH_DIM_R
            Opcode::PathBegin if op.ext == crate::opcode::path_base::VAR => {
                path = Some(match op.op1 {
                    Operand::Unused => this_slot?,
                    o => slot(oa, o)?,
                });
                Inst::Nop
            }
            Opcode::PathDim => {
                let arr = path?;
                let dst = oa.num_slots + extra as u32;
                extra += 1;
                path = Some(dst);
                Inst::DimGet {
                    arr,
                    key: src(oa, op.op2)?,
                    dst,
                }
            }
            // `$node->l` in a write path: the object is the value so far
            Opcode::PathObj if prog.is_some() => {
                let obj = path?;
                let p = prog?;
                let Operand::Const(c) = op.op2 else {
                    return None;
                };
                let Some(Zval::Str(name)) = oa.literals.get(c as usize) else {
                    return None;
                };
                let dst = oa.num_slots + extra as u32;
                extra += 1;
                path = Some(dst);
                Inst::ObjGet {
                    obj: Src::Slot(obj),
                    slot: p.prop(name.as_bytes())?,
                    dst,
                }
            }
            _ => return reject_opcode(op.code),
        };
        insts.push(inst);
    }
    if !opens.is_empty()
        || pending_dim.is_some()
        || pending_obj.is_some()
        || skip_dofcall.is_some()
        || path.is_some()
    {
        return None;
    }
    // The interpreter's foreach iterates a snapshot; the compiled loop reads
    // the array in place, so a body that writes the array would see its own
    // changes. Only arrays the body leaves untouched are compiled.
    for (start, end, arr) in loops {
        let stop = end.min(insts.len());
        for inst in insts.iter().take(stop).skip(start) {
            if arr.is_some_and(|s| write_slots(inst).contains(&s)) {
                return None;
            }
        }
    }
    // a jump may not land inside a call's SEND..DO_FCALL
    for op in ops {
        if matches!(
            op.code,
            Opcode::Jmp
                | Opcode::JmpZ
                | Opcode::JmpNz
                | Opcode::JmpZEx
                | Opcode::JmpNzEx
                | Opcode::JmpSet
                | Opcode::Coalesce
        ) && middle.get(op.jmp as usize).copied().unwrap_or(false)
        {
            return None;
        }
    }
    Some((insts, callees, extra, site_args, bufs, this_slot))
}

fn successors(inst: &Inst, i: usize, n: usize) -> Vec<usize> {
    let mut v = Vec::with_capacity(2);
    match *inst {
        Inst::Jmp { target } => v.push(target as usize),
        Inst::JmpIf { target, .. }
        | Inst::JmpEx { target, .. }
        | Inst::JmpSet { target, .. }
        | Inst::Coalesce { target, .. }
        | Inst::FeFetch { end: target, .. } => {
            v.push(target as usize);
            if i + 1 < n {
                v.push(i + 1);
            }
        }
        Inst::Return { .. } => {}
        _ => {
            if i + 1 < n {
                v.push(i + 1);
            }
        }
    }
    v
}

fn tag_of(m: &[u16], s: Src) -> u16 {
    match s {
        Src::Const(_, t) => t,
        Src::Slot(k) => m[k as usize],
    }
}

/// The one kind a word has when the read succeeds; the full mask may still
/// carry `M_UNDEF`, which a run-time check handles.
fn tag_def(m: &[u16], s: Src) -> u16 {
    tag_single(m, s).unwrap_or(M_INT)
}

/// The mask a copy of an operand leaves in its destination. A null-capable
/// property keeps that fact, so `$h = $node->hash; echo $h;` still sees it.
fn tag_flow(m: &[u16], s: Src) -> u16 {
    let t = tag_def(m, s);
    match s {
        Src::Slot(k) if !is_array(t) && t != M_NULL => t | (m[k as usize] & M_NULLISH),
        _ => t,
    }
}

/// Ops whose result is the same for the null word and for an int 0, which is
/// what a null-capable scalar property may hold. Everything else (text, keys,
/// call arguments, returns, array stores, `++`/`--`, `??`) rejects the body.
fn nullish_ok(inst: &Inst) -> bool {
    match *inst {
        Inst::Copy { .. } | Inst::Assign { .. } => true,
        // an int builtin reads the null word as 0; `printf` checks its own
        // conversions (`%s` rejects it)
        Inst::Bin { op, .. } => op != Opcode::Concat,
        Inst::Un { .. } => true,
        Inst::Cast { kind, .. } => kind != 4,
        Inst::JmpIf { .. } | Inst::JmpEx { .. } | Inst::JmpSet { .. } => true,
        // a property store keeps the property's own kind, verified by
        // `ObjSet`'s store check
        Inst::ObjSet { .. } => true,
        Inst::AssignOp { op, .. } => op != Opcode::Concat,
        _ => false,
    }
}

/// The ops that accept an `M_NUM` operand: they pass its companion kind word
/// to a helper instead of a fixed tag. A copy keeps the pair together.
fn num_ok(inst: &Inst) -> bool {
    matches!(
        inst,
        Inst::Copy { .. }
            | Inst::Assign { .. }
            | Inst::Echo { .. }
            | Inst::RopeInit { .. }
            | Inst::RopeAdd { .. }
    )
}

/// The tag a binary op writes. `num` enables `M_NUM` for an int division,
/// whose exactness is only known at run time.
fn bin_result(op: Opcode, ta: u16, tb: u16, num: bool) -> u16 {
    let intish = |t: u16| matches!(t, M_INT | M_BOOL);
    if num && op == Opcode::Div && intish(ta) && intish(tb) {
        M_NUM
    } else {
        bin_tag(op, ta, tb)
    }
}

/// The single definite tag of an operand, if it has one. `M_UNDEF` may still
/// be part of the set; it is checked at run time, and the kind it names is
/// definite. An empty array literal that holds elements of one kind is that
/// kind.
fn tag_single(m: &[u16], s: Src) -> Option<u16> {
    let t = tag_of(m, s);
    let rest = t & !(M_UNDEF | M_NULLISH);
    if rest == M_NULL {
        return Some(M_NULL);
    }
    if is_single(rest) {
        return Some(rest);
    }
    if rest & (M_ARR | M_ARR_STR | M_ARR_ANY) != 0 {
        return array_tag(t);
    }
    None
}

/// The tag a binary op writes. `ta`/`tb` are its operands' tags: an
/// arithmetic result is a float when either side is (int `/` whose quotient
/// is not exact deopts instead).
fn bin_tag(op: Opcode, ta: u16, tb: u16) -> u16 {
    if matches!(
        op,
        Opcode::Add | Opcode::Sub | Opcode::Mul | Opcode::Div | Opcode::Mod
    ) && (ta == M_NULL || tb == M_NULL)
    {
        // PHP's arithmetic on null gives an int (a float only if the other
        // side is a float); null is the word 0, so the int path is exact
        return if ta == M_FLOAT || tb == M_FLOAT {
            M_FLOAT
        } else {
            M_INT
        };
    }
    match op {
        Opcode::IsEqual
        | Opcode::IsNotEqual
        | Opcode::IsIdentical
        | Opcode::IsNotIdentical
        | Opcode::IsSmaller
        | Opcode::IsSmallerOrEqual
        | Opcode::Case
        | Opcode::CaseStrict
        | Opcode::BoolXor => M_BOOL,
        Opcode::Spaceship => M_INT,
        // `.` stringifies whatever it is given
        Opcode::Concat => M_STR,
        _ if ta == M_FLOAT || tb == M_FLOAT => M_FLOAT,
        _ => M_INT,
    }
}

/// The array tag that holds elements of `tag`.
fn elem_kind(tag: u16) -> u16 {
    if tag == M_STR { M_ARR_STR } else { M_ARR }
}

fn un_tag(op: Opcode) -> u16 {
    if op == Opcode::BwNot { M_INT } else { M_BOOL }
}

fn write_tags(
    inst: &Inst,
    m: &[u16],
    out: &mut [u16],
    call_tag: u16,
    site_rets: &[u16],
    props: &[u16],
    num: bool,
) {
    match *inst {
        Inst::Recv { dst, tag, .. } => out[dst as usize] = tag,
        Inst::IssetEmpty { dst, .. } | Inst::IssetDim { dst, .. } | Inst::TypeCheck { dst, .. } => {
            if let Some(d) = dst {
                out[d as usize] = M_BOOL;
            }
        }
        Inst::FetchConst { tag, dst, .. } | Inst::BindGlobal { tag, dst, .. } => {
            out[dst as usize] = tag
        }
        Inst::Copy { src, dst } => {
            if let Some(d) = dst {
                out[d as usize] = tag_flow(m, src);
            }
        }
        Inst::Assign { src, dst, res } => {
            let t = tag_flow(m, src);
            out[dst as usize] = t;
            if let Some(r) = res {
                out[r as usize] = t;
            }
        }
        Inst::AssignOp { op, lhs, rhs, res } => {
            let t = bin_result(op, tag_def(m, Src::Slot(lhs)), tag_def(m, rhs), num);
            out[lhs as usize] = t;
            if let Some(r) = res {
                out[r as usize] = t;
            }
        }
        Inst::Bin { op, a, b, dst } => {
            if let Some(d) = dst {
                out[d as usize] = bin_result(op, tag_def(m, a), tag_def(m, b), num);
            }
        }
        Inst::Un { op, dst, .. } => {
            if let Some(d) = dst {
                out[d as usize] = un_tag(op);
            }
        }
        Inst::Inc { slot, res, .. } => {
            let t = tag_def(m, Src::Slot(slot));
            out[slot as usize] = t;
            if let Some(r) = res {
                out[r as usize] = t;
            }
        }
        Inst::Cast { kind, dst, .. } => {
            if let Some(d) = dst {
                out[d as usize] = match kind {
                    1 => M_BOOL,
                    2 => M_INT,
                    3 => M_FLOAT,
                    _ => M_STR,
                };
            }
        }
        // the rope ops always leave a string behind
        Inst::RopeInit { dst, .. } | Inst::RopeAdd { dst, .. } => out[dst as usize] = M_STR,
        // `&&`/`||` store the truthiness, whatever the operand was
        Inst::JmpEx { res, .. } => {
            if let Some(r) = res {
                out[r as usize] = M_BOOL;
            }
        }
        // only written on the taken path, so `run` keeps the fall-through
        // edge on the pre-op state
        Inst::JmpSet { a, res, .. } => {
            if let Some(r) = res {
                out[r as usize] = tag_flow(m, a);
            }
        }
        Inst::Coalesce { a, res, .. } => {
            if let Some(r) = res {
                out[r as usize] = tag_def(m, a);
            }
        }
        // a self-call returns this function's own tag; another callee's tag is
        // the one its compiled variant returns (the resolver refuses a callee
        // that disagrees)
        Inst::Call { dst, callee, .. } => {
            if let Some(d) = dst {
                out[d as usize] = match callee {
                    None => call_tag,
                    Some(k) => site_rets.get(k as usize).copied().unwrap_or(M_INT),
                };
            }
        }
        Inst::Intrinsic { id, dst, .. } => {
            if let Some(d) = dst {
                out[d as usize] = id.ret_tag();
            }
        }
        // a node stays a node; a property read is whatever the stores left
        Inst::ObjNew { dst } => out[dst as usize] = M_OBJ,
        Inst::ObjGet { dst, slot, .. } => {
            out[dst as usize] = props.get(slot as usize).copied().unwrap_or(M_OBJ);
        }
        Inst::ObjSet { val, res, .. } => {
            if let Some(r) = res {
                out[r as usize] = tag_flow(m, val);
            }
        }
        Inst::ArgvN { dst, .. } => out[dst as usize] = M_INT,
        // the slot holds 0 from here on; any later read deopts to the
        // interpreter, which reports the undefined variable
        Inst::Unset { slot } => out[slot as usize] = M_UNDEF,
        // an array stays an array; only an element read makes an int
        Inst::NewArr { dst, val, .. } => {
            out[dst as usize] = if tag_def(m, val) == M_STR {
                M_ARR_STR
            } else {
                M_ARR
            };
        }
        Inst::DimGet { arr, dst, .. } => {
            let t = tag_def(m, Src::Slot(arr));
            out[dst as usize] = if t == M_STR {
                M_STR
            } else {
                elem_tag(t).unwrap_or(M_INT)
            };
        }
        // the cursor is a position, the fetched value an element of the array
        Inst::FeReset { it, .. } => out[it as usize] = M_INT,
        Inst::FeFetch { arr, key, val, .. } => {
            out[val as usize] = elem_tag(tag_def(m, arr)).unwrap_or(M_INT);
            if let Some(k) = key {
                out[k as usize] = M_INT;
            }
        }
        // a store defines the slot it addresses, and an empty (or still
        // unset) array takes its element kind from the value stored
        Inst::ArrPush { arr, val, .. } | Inst::ArrSet { arr, val, .. } => {
            out[arr as usize] = match array_tag(m[arr as usize]) {
                Some(M_ARR_ANY) | None => elem_kind(tag_def(m, val)),
                Some(t) => t,
            };
            if let Inst::ArrSet { res, .. } = *inst
                && let Some(r) = res
            {
                out[r as usize] = tag_def(m, val);
            }
        }
        Inst::ArrSetOp {
            arr, op, val, res, ..
        } => {
            let vt = tag_def(m, val);
            let t = match array_tag(m[arr as usize]) {
                Some(M_ARR_ANY) | None => elem_kind(vt),
                Some(t) => t,
            };
            out[arr as usize] = t;
            let et = elem_tag(t).unwrap_or(vt);
            if let Some(r) = res {
                out[r as usize] = bin_tag(op, et, vt);
            }
        }
        _ => {}
    }
}

/// Every operand source an instruction reads, constants included.
fn srcs(inst: &Inst) -> Vec<Src> {
    let mut v = Vec::new();
    match *inst {
        Inst::Copy { src, .. } | Inst::Assign { src, .. } => v.push(src),
        Inst::AssignOp { rhs, .. } => v.push(rhs),
        Inst::Bin { a, b, .. } => v.extend([a, b]),
        Inst::Un { a, .. }
        | Inst::IssetEmpty { a, .. }
        | Inst::Cast { a, .. }
        | Inst::JmpIf { a, .. }
        | Inst::JmpEx { a, .. }
        | Inst::JmpSet { a, .. }
        | Inst::Coalesce { a, .. } => v.push(a),
        Inst::TypeCheck { src, .. } => v.push(src),
        Inst::RopeInit { src, .. } => v.push(src),
        Inst::RopeAdd { src, .. } => v.push(src),
        Inst::NewArr { key, val, .. } => {
            v.extend(key);
            v.push(val);
        }
        Inst::ArrPush { key, val, .. } | Inst::ArrSet { key, val, .. } => {
            v.extend(key);
            v.push(val);
        }
        Inst::ArrSetOp { key, val, .. } => v.extend([key, val]),
        Inst::DimGet { key, .. } | Inst::IssetDim { key, .. } => v.push(key),
        Inst::FeReset { arr, .. } => v.push(arr),
        Inst::FeFetch { arr, .. } => v.push(arr),
        Inst::Return { src } => v.extend(src),
        Inst::Send { src, .. } | Inst::SendThis { src, .. } => v.push(src),
        Inst::Intrinsic { args, .. } => v.extend(args.iter().flatten().copied()),
        Inst::Echo { src } => v.push(src),
        Inst::ObjGet { obj, .. } => v.push(obj),
        Inst::ObjSet { obj, val, .. } => v.extend([obj, val]),
        _ => {}
    }
    v
}

fn reads(inst: &Inst) -> Vec<u32> {
    let mut v = Vec::new();
    match *inst {
        Inst::Copy { src, .. } | Inst::Assign { src, .. } => v.extend(src.slot()),
        Inst::AssignOp { lhs, rhs, .. } => {
            v.push(lhs);
            v.extend(rhs.slot());
        }
        Inst::Bin { a, b, .. } => {
            v.extend(a.slot());
            v.extend(b.slot());
        }
        Inst::Un { a, .. }
        | Inst::IssetEmpty { a, .. }
        | Inst::Cast { a, .. }
        | Inst::JmpIf { a, .. }
        | Inst::JmpEx { a, .. }
        | Inst::JmpSet { a, .. }
        | Inst::Coalesce { a, .. } => v.extend(a.slot()),
        Inst::Inc { slot, .. } => v.push(slot),
        Inst::TypeCheck { src, .. } => v.extend(src.slot()),
        Inst::RopeInit { src, .. } => v.extend(src.slot()),
        Inst::RopeAdd { acc, src, .. } => {
            v.push(acc);
            v.extend(src.slot());
        }
        Inst::NewArr { key, val, .. } => {
            v.extend(key.and_then(Src::slot));
            v.extend(val.slot());
        }
        Inst::ArrPush { arr, key, val } | Inst::ArrSet { arr, key, val, .. } => {
            v.push(arr);
            v.extend(key.and_then(Src::slot));
            v.extend(val.slot());
        }
        Inst::ArrSetOp { arr, key, val, .. } => {
            v.push(arr);
            v.extend(key.slot());
            v.extend(val.slot());
        }
        Inst::DimGet { arr, key, .. } => {
            v.push(arr);
            v.extend(key.slot());
        }
        Inst::IssetDim { arr, key, .. } => {
            v.push(arr);
            v.extend(key.slot());
        }
        Inst::FeReset { arr, .. } => v.extend(arr.slot()),
        Inst::FeFetch { arr, it, .. } => {
            v.extend(arr.slot());
            v.push(it);
        }
        Inst::Return { src: Some(s) } => v.extend(s.slot()),
        Inst::Send { src, .. } | Inst::SendThis { src, .. } => v.extend(src.slot()),
        Inst::Intrinsic { args, .. } => v.extend(args.iter().flatten().filter_map(|s| s.slot())),
        Inst::Echo { src } => v.extend(src.slot()),
        Inst::ObjGet { obj, .. } => v.extend(obj.slot()),
        Inst::ObjSet { obj, val, .. } => {
            v.extend(obj.slot());
            v.extend(val.slot());
        }
        _ => {}
    }
    v
}

/// The slots an op assigns.
fn write_slots(inst: &Inst) -> Vec<u32> {
    let mut v = Vec::new();
    match *inst {
        Inst::Recv { dst, .. }
        | Inst::NewArr { dst, .. }
        | Inst::DimGet { dst, .. }
        | Inst::FeFetch { val: dst, .. }
        | Inst::FeReset { it: dst, .. }
        | Inst::ObjNew { dst }
        | Inst::ObjGet { dst, .. }
        | Inst::FetchConst { dst, .. }
        | Inst::BindGlobal { dst, .. }
        | Inst::ArgvN { dst, .. } => v.push(dst),
        Inst::Unset { slot } => v.push(slot),
        Inst::Copy { dst, .. }
        | Inst::Bin { dst, .. }
        | Inst::Un { dst, .. }
        | Inst::IssetEmpty { dst, .. }
        | Inst::IssetDim { dst, .. }
        | Inst::Cast { dst, .. }
        | Inst::Call { dst, .. }
        | Inst::TypeCheck { dst, .. }
        | Inst::Intrinsic { dst, .. } => v.extend(dst),
        Inst::RopeInit { dst, .. } | Inst::RopeAdd { dst, .. } => v.push(dst),
        Inst::Assign { dst, res, .. } | Inst::AssignOp { lhs: dst, res, .. } => {
            v.push(dst);
            v.extend(res);
        }
        Inst::Inc { slot, res, .. } => {
            v.push(slot);
            v.extend(res);
        }
        // a write through the slot reaches the array the slot points at
        Inst::ArrSet { arr, res, .. } | Inst::ArrSetOp { arr, res, .. } => {
            v.push(arr);
            v.extend(res);
        }
        Inst::ArrPush { arr, .. } => v.push(arr),
        Inst::JmpEx { res, .. }
        | Inst::JmpSet { res, .. }
        | Inst::Coalesce { res, .. }
        | Inst::ObjSet { res, .. } => v.extend(res),
        _ => {}
    }
    v
}

/// Propagate slot tags to a fixed point. The result is `None` when a read
/// could hit an uninitialized slot, or when the return paths disagree on the
/// return tag.
fn run(
    insts: &[Inst],
    succs: &[Vec<usize>],
    init: &[u16],
    call_tag: u16,
    site_rets: &[u16],
    prog: bool,
    props: &[u16],
    strict: bool,
    num: bool,
) -> Option<(Vec<Option<Vec<u16>>>, Option<u16>)> {
    let n = insts.len();
    let nslots = init.len();
    let mut masks: Vec<Option<Vec<u16>>> = vec![None; n];
    masks[0] = Some(init.to_vec());
    let mut work = VecDeque::from([0usize]);
    while let Some(i) = work.pop_front() {
        let cur = masks[i].clone()?;
        let mut out = cur.clone();
        write_tags(&insts[i], &cur, &mut out, call_tag, site_rets, props, num);
        // JmpSet's result is only written on the branch that jumps
        let taken_only = matches!(insts[i], Inst::JmpSet { .. });
        for &s in &succs[i] {
            let flow = if taken_only && s == i + 1 { &cur } else { &out };
            match &mut masks[s] {
                None => {
                    masks[s] = Some(flow.clone());
                    work.push_back(s);
                }
                Some(m) => {
                    let mut changed = false;
                    for (c, o) in m.iter_mut().zip(flow) {
                        let u = *c | *o;
                        if u != *c {
                            *c = u;
                            changed = true;
                        }
                    }
                    if changed {
                        work.push_back(s);
                    }
                }
            }
        }
    }

    let mut ret: Option<u16> = None;
    for (i, inst) in insts.iter().enumerate() {
        let Some(m) = &masks[i] else {
            continue;
        };
        debug_assert_eq!(m.len(), nslots);
        // every operand must have one tag: it says whether the slot's word is
        // an int, a bool or the bits of a double
        // a store's container is written, not read: it may still be unset,
        // and the store is what makes the array
        let container = container_of(inst);
        let array_op = matches!(
            inst,
            Inst::DimGet { .. }
                | Inst::IssetDim { .. }
                | Inst::ArrPush { .. }
                | Inst::ArrSet { .. }
                | Inst::ArrSetOp { .. }
                | Inst::FeReset { .. }
                | Inst::FeFetch { .. }
                | Inst::Copy { .. }
                | Inst::Assign { .. }
                | Inst::Return { .. }
                // the tag alone answers `is_array($a)` / `is_object($o)`
                | Inst::TypeCheck { .. }
                // `count($a)` reads the array's length
                | Inst::Intrinsic { .. }
        );
        // a node pointer only reaches the ops that carry one opaquely
        let obj_op = matches!(
            inst,
            Inst::ObjGet { .. }
                | Inst::ObjSet { .. }
                | Inst::Send { .. }
                | Inst::SendThis { .. }
                | Inst::Return { .. }
                | Inst::Copy { .. }
                | Inst::Assign { .. }
                | Inst::TypeCheck { .. }
                | Inst::Bin {
                    op: Opcode::IsIdentical | Opcode::IsNotIdentical,
                    ..
                }
        );
        for r in reads(inst) {
            if container == Some(r) {
                continue;
            }
            // a null-capable property's word may be the null one
            if m[r as usize] & M_NULLISH != 0 && !nullish_ok(inst) {
                return None;
            }
            let Some(t) = tag_single(m, Src::Slot(r)) else {
                return None;
            };
            // a run-time-kind number reaches only the ops that carry its kind
            if t == M_NUM && !num_ok(inst) {
                return None;
            }
            if t == M_NULL && !null_ok(inst) {
                return None;
            }
            // an array pointer is only ever read by the ops that know what it
            // is; arithmetic, truthiness and calls would misread it
            if is_array(t) && !array_op {
                return None;
            }
            if t == M_OBJ && !obj_op {
                return None;
            }
        }
        for s in srcs(inst) {
            if tag_single(m, s) == Some(M_NULL) && !null_ok(inst) {
                return None;
            }
            if tag_of(m, s) & M_NULLISH != 0 && !nullish_ok(inst) {
                return None;
            }
        }
        match *inst {
            Inst::Return { src: Some(s) } => {
                let t = tag_single(m, s)?;
                match ret {
                    None => ret = Some(t),
                    Some(p) if p == t => {}
                    // every array tag leaves the same kind of pointer in `out`,
                    // so `[]` and `[1, 2]` can share one return variant
                    Some(p) if is_array(p) && is_array(t) => ret = Some(M_ARR_ANY),
                    _ => return None,
                }
            }
            // the helper is written for exactly these argument kinds
            Inst::Intrinsic { id, args, .. } => {
                let mut tags = Vec::new();
                for a in args.iter().flatten() {
                    tags.push(tag_single(m, *a)?);
                }
                if tags.len() != id.arity() || !id.accepts(&tags) {
                    return None;
                }
            }
            // the array is what these ops address; the key is an int (a bool
            // is 0/1) and a value must be an element of that array's kind
            Inst::NewArr { key, val, .. } => {
                if !matches!(tag_single(m, val), Some(M_INT | M_STR)) {
                    return None;
                }
                if let Some(k) = key {
                    if !matches!(tag_single(m, k), Some(M_INT | M_BOOL | M_STR)) {
                        return None;
                    }
                }
            }
            Inst::ArrPush { arr, key, val } | Inst::ArrSet { arr, key, val, .. } => {
                let Some(t) = array_tag(m[arr as usize]) else {
                    return None;
                };
                // an empty array takes the element kind of what is stored,
                // and only an int or a string can be stored
                match elem_tag(t) {
                    Some(want) => {
                        if tag_single(m, val) != Some(want) {
                            return None;
                        }
                    }
                    None => {
                        if !matches!(tag_single(m, val), Some(M_INT | M_STR)) {
                            return None;
                        }
                    }
                }
                if let Some(k) = key {
                    if !matches!(tag_single(m, k), Some(M_INT | M_BOOL | M_STR)) {
                        return None;
                    }
                }
            }
            // `$a[$k] op= $v`: the element read is the array's kind and the
            // stored result must still be of that kind
            Inst::ArrSetOp {
                arr, op, key, val, ..
            } => {
                let Some(t) = array_tag(m[arr as usize]) else {
                    return None;
                };
                let vt = tag_single(m, val)?;
                match elem_tag(t) {
                    Some(want) => {
                        if vt != want || bin_tag(op, want, vt) != want {
                            return None;
                        }
                    }
                    None => {
                        if !matches!(vt, M_INT | M_STR) || bin_tag(op, vt, vt) != vt {
                            return None;
                        }
                    }
                }
                if !matches!(tag_single(m, key), Some(M_INT | M_BOOL | M_STR)) {
                    return None;
                }
            }
            Inst::DimGet { arr, key, .. } => {
                let at = tag_single(m, Src::Slot(arr))?;
                let kt = tag_single(m, key)?;
                match at {
                    M_ARR | M_ARR_STR | M_ARR_ANY => {
                        if !matches!(kt, M_INT | M_BOOL | M_STR) {
                            return None;
                        }
                    }
                    M_STR => {
                        // a bool key prints a "String offset cast" warning
                        if kt != M_INT {
                            return None;
                        }
                    }
                    _ => return None,
                }
            }
            Inst::IssetDim { arr, key, .. } => {
                // rt_isset_dim only addresses arrays with an int/bool/string
                // key; string offsets, floats and null deopt to the interpreter
                if !matches!(
                    tag_single(m, Src::Slot(arr))?,
                    M_ARR | M_ARR_STR | M_ARR_ANY
                ) || !matches!(tag_single(m, key)?, M_INT | M_BOOL | M_STR)
                {
                    return None;
                }
            }
            // iteration walks an int array with an int cursor
            Inst::FeReset { arr, .. } | Inst::FeFetch { arr, .. } => {
                if !matches!(tag_single(m, arr), Some(M_ARR | M_ARR_STR | M_ARR_ANY)) {
                    return None;
                }
                if let Inst::FeFetch { it, .. } = *inst
                    && tag_single(m, Src::Slot(it)) != Some(M_INT)
                {
                    return None;
                }
            }
            // these cast a float operand to an int (or are not implemented
            // for floats at all), which is outside the subset
            Inst::Bin { op, a, b, .. } => {
                let (ta, tb) = (tag_def(m, a), tag_def(m, b));
                // a node only compares for identity
                if [ta, tb].contains(&M_OBJ)
                    && !matches!(op, Opcode::IsIdentical | Opcode::IsNotIdentical)
                {
                    return None;
                }
                // `$argv` became ints: a strict compare of one would tell
                // `"15"` and `15` apart the wrong way, and a node cannot
                if prog
                    && matches!(
                        op,
                        Opcode::IsIdentical | Opcode::IsNotIdentical | Opcode::CaseStrict
                    )
                    && ta != M_OBJ
                    && tb != M_OBJ
                {
                    return None;
                }
                let unsupported = match op {
                    Opcode::Mod
                    | Opcode::Sl
                    | Opcode::Sr
                    | Opcode::BwOr
                    | Opcode::BwAnd
                    | Opcode::BwXor => [ta, tb].contains(&M_FLOAT) || [ta, tb].contains(&M_STR),
                    // PHP's numeric-string arithmetic is not lowered
                    Opcode::Add | Opcode::Sub | Opcode::Mul | Opcode::Div => {
                        [ta, tb].contains(&M_STR)
                    }
                    _ => false,
                };
                if unsupported {
                    return None;
                }
            }
            Inst::Un {
                op: Opcode::BwNot,
                a,
                ..
            } if matches!(tag_def(m, a), M_FLOAT | M_STR) => return None,
            // `++` on a string is the alphanumeric increment
            Inst::Inc { slot, .. } if m[slot as usize] == M_STR => return None,
            // a numeric string's value needs the interpreter's parser
            Inst::Cast { kind, a, .. } if matches!(kind, 2 | 3) && tag_def(m, a) == M_STR => {
                return None;
            }
            // an argument is passed at the tag the callee's signature names
            Inst::Send { src, .. } => {
                if !matches!(
                    tag_single(m, src),
                    Some(M_INT | M_BOOL | M_FLOAT | M_STR | M_OBJ)
                ) {
                    return None;
                }
            }
            // a node read/write takes a node; anything else would dereference
            // an arbitrary word
            Inst::ObjGet { obj, .. } => {
                if tag_single(m, obj) != Some(M_OBJ) {
                    return None;
                }
            }
            // the stored value must be of the kind every read of the property
            // assumes, and null (the word 0) is part of every property's kind
            Inst::ObjSet { obj, val, slot, .. } => {
                let t = tag_single(m, val)?;
                let want = props.get(slot as usize).copied().unwrap_or(M_OBJ) & !M_NULLISH;
                let ok = if want == M_OBJ {
                    matches!(t, M_OBJ | M_NULL)
                } else {
                    t == want || t == M_NULL
                };
                if tag_single(m, obj) != Some(M_OBJ) || (strict && !ok) {
                    return None;
                }
            }
            Inst::SendThis { src, .. } => {
                if tag_single(m, src) != Some(M_OBJ) {
                    return None;
                }
            }
            _ => {}
        }
    }
    Some((masks, ret))
}

/// Analyze the body with `M_NUM` available. The caller retries without it
/// when a run-time-kind number reaches an op that needs one static tag.
fn analyze_with(
    func: &Func,
    oa: &OpArray,
    sig: u64,
    vm: &mut crate::vm::Vm,
    unsupported: &mut Option<Opcode>,
    num: bool,
) -> Option<Compiled> {
    let prog_on = sig & PROG_BIT != 0;
    let prog = prog().filter(|_| prog_on);
    if prog_on && prog.is_none() {
        return None;
    }
    let bit = if prog_on { PROG_BIT } else { 0 };
    let tags = tags_of(sig);
    let built = build(func, oa, &tags, prog.as_ref(), Some(vm), unsupported);
    let (insts, mut callees, extra, site_args, bufs, this_slot) = built?;
    let n = insts.len();
    let nslots = oa.num_slots as usize + extra;
    let prop_tags: Vec<u16> = prog.as_ref().map_or_else(Vec::new, |p| p.prop_tags.clone());
    let succs: Vec<Vec<usize>> = insts
        .iter()
        .enumerate()
        .map(|(i, inst)| successors(inst, i, n))
        .collect();
    // a parameter slot is initialized by its RECV with the tag the caller's
    // signature promises; nothing else is
    let mut init = vec![M_UNDEF; nslots];
    for inst in &insts {
        if let Inst::Recv { dst, tag, .. } = *inst {
            init[dst as usize] = tag;
        }
    }
    // the entry point's `$argc` is the int the command line passed
    let argc = prog
        .as_ref()
        .filter(|_| func.name.is_empty())
        .and_then(|p| p.argc);
    if let Some(k) = argc {
        init[k as usize] = M_INT;
    }
    // a method body's receiver is the node the caller passed
    if let Some(k) = this_slot {
        init[k as usize] = M_OBJ;
    }
    // a self-call's result has this function's own return tag, so the tag a
    // run assumes has to be the tag it then derives for the returns
    let self_calls = insts
        .iter()
        .any(|i| matches!(i, Inst::Call { callee: None, .. }));
    // A site's result tag is the tag its callee's variant returns, so the
    // callee is compiled first (when that is possible yet). Its tag then feeds
    // the caller's tag analysis; if that changes what a site sends, the
    // callee's signature changes too, so this iterates to a fixed point.
    // A first guess uses the tags the site's literals name, since starting
    // every result as an int would reject e.g. `strlen(f())` outright.
    // A callee with no value-returning path (`return null` / falling off)
    // is M_NULL. Starting at M_INT makes that body unreachable on its first
    // analysis, so such a call is never compiled.
    let mut rets: Vec<u16> = vec![M_INT; callees.len()];
    // a method body's site names a method, whose `analyze` may not have been
    // called yet; seed it from the class's compiled variant when there is one
    for (k, c) in callees.iter().enumerate() {
        let Some(i) = c.0.windows(2).position(|w| w == b"::") else {
            continue;
        };
        if let Some(f) = PROG.with(|p| {
            p.borrow()
                .as_ref()
                .and_then(|p| p.method(&c.0[i + 2..]).cloned())
        }) {
            if let crate::func::FuncBody::User(o) = &f.body {
                let state = vm.jit_cache.state(o);
                if let Some(e) = state.jit_variants.borrow().iter().find(|v| v.0 == c.2) {
                    rets[k] = e.1.ret;
                }
            }
        }
    }
    for (k, args) in site_args.iter().enumerate() {
        // a method's whole-program variant may already have been compiled in
        // dependency order; ask for that signature before guessing
        callees[k].2 = INT_SIG | bit;
        rets[k] = site_ret(vm, &callees[k]);
        let mut tags = [M_INT; MAX_ARGS];
        for (n, a) in args.iter().enumerate() {
            if let Some(Src::Const(_, t)) = *a {
                tags[n] = t;
            }
        }
        callees[k].2 = sig_of(&tags) | bit;
        rets[k] = site_ret(vm, &callees[k]);
    }
    let mut settled = false;
    let mut result = None;
    for _ in 0..4 {
        let (masks, ret) = if self_calls {
            [M_INT, M_BOOL, M_FLOAT, M_STR, M_NULL, M_OBJ]
                .iter()
                .find_map(|&tag| {
                    match run(
                        &insts, &succs, &init, tag, &rets, prog_on, &prop_tags, true, num,
                    ) {
                        // a body that can fall off the end returns null on that path
                        // and deopts, so the tag of a self-call result is free there
                        Some((m, r)) if r.is_none() || r == Some(tag) => Some((m, r)),
                        _ => None,
                    }
                })?
        } else {
            run(
                &insts, &succs, &init, M_INT, &rets, prog_on, &prop_tags, true, num,
            )?
        };
        // a call site passes its arguments with the tags they carry there; a
        // tag no signature can name (an array) rejects the body
        let mut changed = false;
        for (k, args) in site_args.iter().enumerate() {
            let mut at = None;
            for (j, inst) in insts.iter().enumerate() {
                if let Inst::Call {
                    callee: Some(c), ..
                } = inst
                {
                    if *c as usize == k {
                        at = Some(j);
                        break;
                    }
                }
            }
            let i = at?;
            let m = masks[i].as_ref()?;
            let mut tags = [M_INT; MAX_ARGS];
            for (n, a) in args.iter().enumerate() {
                if let Some(a) = *a {
                    let t = tag_single(m, a)?;
                    if !matches!(t, M_INT | M_BOOL | M_FLOAT | M_STR | M_OBJ) {
                        return None;
                    }
                    tags[n] = t;
                }
            }
            callees[k].2 = sig_of(&tags) | bit;
            let want = site_ret(vm, &callees[k]);
            if want != rets[k] {
                rets[k] = want;
                changed = true;
            }
        }
        result = Some((masks, ret));
        if !changed {
            settled = true;
            break;
        }
    }
    if !settled {
        return None;
    }
    for (k, r) in rets.into_iter().enumerate() {
        callees[k].3 = r;
    }
    // a call whose result is discarded (a void method like `calHash`) accepts
    // any return tag, including the "returns null" variant
    for inst in &insts {
        if let Inst::Call {
            dst: None,
            callee: Some(k),
            ..
        } = *inst
        {
            callees[k as usize].3 = RET_ANY;
        }
    }
    let (masks, ret) = result?;
    // the compiled value must already be of the declared return type, and a
    // reachable fall-off-the-end path would throw a TypeError in the
    // interpreter rather than return null
    if let Some(ty) = &func.ret_type {
        let ok = match ret {
            Some(t) => type_takes(ty, t),
            _ => ty.allows_null() || ty.is_void(),
        };
        let falls_off = insts
            .iter()
            .enumerate()
            .any(|(i, inst)| masks[i].is_some() && matches!(inst, Inst::Return { src: None }));
        if !ok || (falls_off && !ty.allows_null() && !ty.is_void()) {
            return None;
        }
    }
    // an array's text form is "Array" plus the conversion warning, which the
    // interpreter prints on the spot; the warning would be repeated by its
    // replay of a later deopt, so such a body stays in the interpreter
    for (i, inst) in insts.iter().enumerate() {
        let Inst::Echo { src } = *inst else { continue };
        let Some(m) = masks[i].as_ref() else { continue };
        if matches!(tag_def(m, src), M_ARR | M_ARR_STR | M_ARR_ANY) {
            return None;
        }
    }
    // node mode stores property words unshared, which the ownership dataflow
    // does not model
    let node = prog.as_ref().is_some_and(|p| !p.class.name.is_empty());
    // the slots a `.=` or a rope may grow: a literal assigned to one is copied
    // into the arena, so the growth path owns its bytes
    let mut own = vec![false; nslots];
    for inst in &insts {
        match *inst {
            Inst::AssignOp {
                op: Opcode::Concat,
                lhs,
                res: None,
                ..
            } => own[lhs as usize] = true,
            Inst::RopeAdd { acc, dst, .. } if acc == dst => own[acc as usize] = true,
            _ => {}
        }
    }
    // `$s = a . b` compiles to a concat into a temporary and an assignment, so
    // the string the slot already holds is free to take the result. The pair
    // is taken when nothing else reads the temporary and the slot's value is a
    // string: `grow_sites()` then decides whether that value is the slot's own
    // and passes the destination back in `reuse`. `$s = (string)$v` has the
    // same shape and the same takeover, when the operand's text is the one the
    // runtime formats by itself.
    let mut uses = vec![0u32; nslots];
    for inst in &insts {
        for r in reads(inst) {
            uses[r as usize] += 1;
        }
    }
    let mut pair: Vec<Option<u32>> = vec![None; n];
    for (i, inst) in insts.iter().enumerate() {
        let t = match *inst {
            Inst::Bin {
                op: Opcode::Concat,
                dst: Some(t),
                ..
            } => t,
            Inst::Cast {
                kind: 4,
                a,
                dst: Some(t),
            } if masks[i].as_ref().is_some_and(|m| {
                matches!(
                    tag_of(m, a) & !(M_UNDEF | M_NULLISH),
                    M_INT | M_BOOL | M_NULL
                )
            }) =>
            {
                t
            }
            _ => continue,
        };
        if uses[t as usize] != 1 || i + 1 >= n {
            continue;
        }
        let Inst::Assign {
            src: Src::Slot(src),
            dst,
            res: None,
        } = insts[i + 1]
        else {
            continue;
        };
        if src != t || dst == t || reads(inst).contains(&dst) {
            continue;
        }
        let (Some(m), Some(a)) = (masks[i].as_ref(), masks[i + 1].as_ref()) else {
            continue;
        };
        if tag_def(m, Src::Slot(dst)) != M_STR || tag_def(a, Src::Slot(t)) != M_STR {
            continue;
        }
        own[dst as usize] = true;
        pair[i] = Some(dst);
    }
    let (grow, mut reuse) = grow_sites(&insts, &masks, &succs, nslots, node, &own, &pair);
    let (rewind, marks) = rewind_sites(&insts, &masks, &succs, nslots, node, &mut reuse);
    Some(Compiled {
        insts,
        masks,
        nslots,
        callees,
        ret: ret.unwrap_or(0),
        bufs,
        argc,
        this_slot,
        defaults: prog
            .as_ref()
            .map_or_else(Vec::new, |p| p.class.defaults.clone()),
        num,
        grow,
        own,
        reuse,
        rewind,
        marks,
    })
}

/// The sites where `.=` may grow its buffer in place (Zend's
/// `zend_string_extend` fast path), by instruction. A slot holds a string
/// only it refers to when every write on the path to this point produced a
/// fresh arena string -- a concatenation, a rope append, a dimension read, or
/// its own copy of a literal -- and no op since then handed its word to
/// another holder: a slot, a cast or rope that returns the same string, an
/// argument buffer or a node property. The dataflow meets with "and", so a
/// slot the paths disagree on is not grown. Node mode stores property words
/// unshared, which this does not model, so it keeps the copying helper.
fn grow_sites(
    insts: &[Inst],
    masks: &[Option<Vec<u16>>],
    succs: &[Vec<usize>],
    nslots: usize,
    prog: bool,
    own: &[bool],
    pair: &[Option<u32>],
) -> (Vec<bool>, Vec<Option<u32>>) {
    let mut sites = vec![false; insts.len()];
    let mut reuse: Vec<Option<u32>> = vec![None; insts.len()];
    if prog || insts.is_empty() {
        return (sites, reuse);
    }
    let mut states: Vec<Option<Vec<bool>>> = vec![None; insts.len()];
    states[0] = Some(vec![false; nslots]);
    let mut work = VecDeque::from([0usize]);
    while let Some(i) = work.pop_front() {
        let Some(cur) = states[i].clone() else {
            continue;
        };
        let inst = &insts[i];
        // the slots this op fills with a string only they hold
        let mut fresh: [Option<u32>; 2] = [None, None];
        match *inst {
            Inst::Bin {
                op: Opcode::Concat,
                dst,
                ..
            } => fresh[0] = dst,
            Inst::DimGet { dst, .. } => fresh[0] = Some(dst),
            // the grow path returns the accumulator's own box, so the two
            // slots must be the same one
            Inst::RopeAdd { acc, dst, .. } if acc == dst => fresh[0] = Some(dst),
            // an expression result would share the word
            Inst::AssignOp {
                op: Opcode::Concat,
                lhs,
                res: None,
                ..
            } => fresh[0] = Some(lhs),
            // only a grow target takes a copy of the literal; any other slot
            // keeps the pointer, so it is not fresh
            Inst::Assign {
                src: Src::Const(_, M_STR),
                dst,
                res,
                ..
            } => {
                if own[dst as usize] {
                    fresh[0] = Some(dst);
                }
                fresh[1] = res.filter(|r| *r != dst && own[*r as usize]);
            }
            // the temporary of a fused `$slot = a . b` or `$slot = (string)$v`
            // dies here, so the fresh string is the slot's own
            Inst::Assign {
                src: Src::Slot(src),
                dst,
                res: None,
                ..
            } if i > 0
                && pair[i - 1].is_some()
                && matches!(insts[i - 1], Inst::Bin { op: Opcode::Concat, dst: Some(t), .. } | Inst::Cast { kind: 4, dst: Some(t), .. } if t == src) =>
            {
                fresh[0] = Some(dst);
            }
            // `$slot = (string)$scalar` writes the slot's own string too. The
            // operand must render without the general conversion, and a string
            // operand would hand its word back rather than make one, so only
            // int, bool and null qualify.
            Inst::Cast {
                kind: 4,
                a,
                dst: Some(d),
            } if !reads(inst).contains(&d)
                && masks[i].as_ref().is_some_and(|m| {
                    matches!(
                        tag_of(m, a) & !(M_UNDEF | M_NULLISH),
                        M_INT | M_BOOL | M_NULL
                    )
                }) =>
            {
                if cur[d as usize] {
                    reuse[i] = Some(d);
                }
                fresh[0] = Some(d);
            }
            _ => {}
        }
        // a concat may build into the string the destination slot holds, when
        // that string is the slot's own: no other slot holds the pointer, and
        // the assignment overwrites its old bytes
        if let Some(s) = pair[i]
            && cur[s as usize]
        {
            reuse[i] = Some(s);
        }
        let mut next = cur.clone();
        for w in write_slots(inst) {
            next[w as usize] = fresh[0] == Some(w) || fresh[1] == Some(w);
        }
        let mut fall = cur.clone();
        // these hand the slot's pointer to another holder
        if matches!(
            inst,
            Inst::Copy { .. }
                | Inst::Assign { .. }
                | Inst::Cast { .. }
                | Inst::RopeInit { .. }
                | Inst::JmpSet { .. }
                | Inst::Coalesce { .. }
                | Inst::Send { .. }
                | Inst::ObjSet { .. }
        ) {
            for r in reads(inst) {
                next[r as usize] = false;
                fall[r as usize] = false;
            }
        }
        sites[i] = match *inst {
            Inst::AssignOp {
                op: Opcode::Concat,
                lhs,
                res: None,
                ..
            } => cur[lhs as usize],
            Inst::RopeAdd { acc, dst, .. } if acc == dst => cur[acc as usize],
            _ => false,
        };
        // `??` and `?:` copy their operand only on the branch that jumps
        let taken_only = matches!(inst, Inst::JmpSet { .. } | Inst::Coalesce { .. });
        for &s in &succs[i] {
            let flow = if taken_only && s == i + 1 {
                &fall
            } else {
                &next
            };
            match &mut states[s] {
                None => {
                    states[s] = Some(flow.clone());
                    work.push_back(s);
                }
                Some(m) => {
                    let mut changed = false;
                    for (c, o) in m.iter_mut().zip(flow) {
                        if *c && !*o {
                            *c = false;
                            changed = true;
                        }
                    }
                    if changed {
                        work.push_back(s);
                    }
                }
            }
        }
    }
    (sites, reuse)
}

/// Whether the op may add a string or array to the arena: the values a loop's
/// back edge can free. Reads that point into an array do not.
fn inst_allocates(inst: &Inst, m: &[u16]) -> bool {
    let tag = |s: Src| match s {
        Src::Const(_, t) => t,
        Src::Slot(k) => m[k as usize],
    };
    match *inst {
        Inst::Bin {
            op: Opcode::Concat, ..
        }
        | Inst::RopeInit { .. }
        | Inst::RopeAdd { .. }
        | Inst::AssignOp {
            op: Opcode::Concat, ..
        }
        | Inst::NewArr { .. }
        | Inst::Call { .. }
        | Inst::ObjNew { .. } => true,
        // only `range()` builds an array; the rest return a word
        Inst::Intrinsic { id, .. } => id == Intrinsic::Range,
        // `$a[$k] .= ...` returns a fresh string
        Inst::ArrSetOp { op, .. } => op == Opcode::Concat,
        // the numeric casts write a bare word
        Inst::Cast { kind, .. } => kind >= 4,
        // a literal's bytes are copied, and an array gets its own box; a
        // string from a slot shares its word
        Inst::Assign { src, .. } => match src {
            Src::Const(_, t) => !scalar_tag(t),
            Src::Slot(_) => is_array(tag(src)),
        },
        Inst::FetchConst { tag: t, .. } | Inst::BindGlobal { tag: t, .. } => !scalar_tag(t),
        // `$s[$k]` allocates its one-byte string; an array read points at
        // the element
        Inst::DimGet { arr, .. } => m[arr as usize] == M_STR,
        _ => false,
    }
}

/// Whether every value with this tag is a bare word: no pointer into the
/// arena, so freeing the arena's recent allocations cannot invalidate it.
fn scalar_tag(t: u16) -> bool {
    t & (M_STR | M_ARR | M_ARR_STR | M_ARR_ANY | M_OBJ | M_NULLISH) == 0
}

/// The loop heads whose back edge may free what the iteration allocated, and
/// the edges that must record a loop's arena mark when they enter it.
///
/// A head may rewind when no value the loop allocated is live there. "Value"
/// means a slot word: every op that can leave a pointer to a fresh string or
/// array taints its destination, and liveness says whether that slot is read
/// before it is overwritten on some path from the head - into the next
/// iteration, or out of the loop. Anything an interpreter value already holds
/// (an array element, a return value, a variable) keeps its bytes through its
/// own `Rc`; only the native slots decide.
///
/// Node mode stores property words unshared and its nodes never rewind, so it
/// keeps the arena whole.
fn rewind_sites(
    insts: &[Inst],
    masks: &[Option<Vec<u16>>],
    succs: &[Vec<usize>],
    nslots: usize,
    prog: bool,
    reuse: &mut [Option<u32>],
) -> (Vec<bool>, Vec<Vec<(u32, u32)>>) {
    let n = insts.len();
    let mut rewind = vec![false; n];
    // per instruction, the (successor, loop head) pairs whose edge enters a
    // rewindable loop and so records that loop's mark
    let mut marks: Vec<Vec<(u32, u32)>> = vec![Vec::new(); n];
    if prog || n == 0 {
        return (rewind, marks);
    }
    // a backward jump target heads a loop (a cycle must contain one)
    let mut heads = vec![false; n];
    for (i, ss) in succs.iter().enumerate() {
        for &j in ss {
            if j <= i {
                heads[j] = true;
            }
        }
    }
    if !heads.iter().any(|&h| h) {
        return (rewind, marks);
    }
    let mut preds = vec![Vec::new(); n];
    for (i, ss) in succs.iter().enumerate() {
        for &j in ss {
            preds[j].push(i);
        }
    }
    let live = live_slots(insts, succs, nslots);
    for h in 0..n {
        if !heads[h] {
            continue;
        }
        // the instructions on a cycle through this head
        let fwd = reach(h, succs);
        let back = reach(h, &preds);
        let body: Vec<bool> = (0..n).map(|i| fwd[i] && back[i]).collect();
        // A slot a concat builds into holds the string across the back edge
        // even when nothing reads it, so the next iteration can rewrite it:
        // a rewind here would leave it pointing into freed storage. Keep the
        // reuse and the loop whole when nothing else needs reclaiming; when
        // the body allocates elsewhere, drop the reuse so the rest can rewind.
        let sites: Vec<usize> = (0..n).filter(|&i| body[i] && reuse[i].is_some()).collect();
        if !sites.is_empty() {
            let others = (0..n).any(|i| {
                body[i]
                    && reuse[i].is_none()
                    && masks[i]
                        .as_ref()
                        .is_some_and(|m| inst_allocates(&insts[i], m))
            });
            if !others {
                continue;
            }
            for i in sites {
                reuse[i] = None;
            }
        }
        // a body that never allocates has nothing to free, and the mark call
        // costs more than the loop spends
        let allocates = (0..n).any(|i| {
            body[i]
                && masks[i]
                    .as_ref()
                    .is_some_and(|m| inst_allocates(&insts[i], m))
        });
        if !allocates {
            continue;
        }
        // The loop is entered wherever an edge from outside the body lands,
        // which for a bottom-tested loop is the test, not the head: the head
        // alone does not name the entry. Head 0 is entered at the function's
        // start, which is no edge at all.
        let mut enters = Vec::new();
        for (i, ss) in succs.iter().enumerate() {
            for &j in ss {
                if body[j] && !body[i] {
                    enters.push((i, j));
                }
            }
        }
        if h != 0 && enters.is_empty() {
            continue;
        }
        // an arena value the entry path makes before the head is freed by the
        // head's first rewind, so the taint starts at the entry, not the head
        let mut starts: Vec<usize> = enters.iter().map(|&(_, j)| j).collect();
        starts.push(h);
        let Some(taint) = loop_taint(insts, masks, succs, nslots, &starts, h) else {
            continue;
        };
        if (0..nslots).any(|s| live[h][s] && taint[s]) {
            continue;
        }
        rewind[h] = true;
        for (i, j) in enters {
            marks[i].push((j as u32, h as u32));
        }
    }
    (rewind, marks)
}

/// The instructions reachable from `start` along `edges`.
fn reach(start: usize, edges: &[Vec<usize>]) -> Vec<bool> {
    let mut seen = vec![false; edges.len()];
    seen[start] = true;
    let mut stack = vec![start];
    while let Some(i) = stack.pop() {
        for &j in &edges[i] {
            if !seen[j] {
                seen[j] = true;
                stack.push(j);
            }
        }
    }
    seen
}

/// The slots a read can reach before they are written, by instruction: the
/// union over every path from here to a return, before the slot is
/// overwritten.
fn live_slots(insts: &[Inst], succs: &[Vec<usize>], nslots: usize) -> Vec<Vec<bool>> {
    let n = insts.len();
    let mut live = vec![vec![false; nslots]; n];
    let mut preds = vec![Vec::new(); n];
    for (i, ss) in succs.iter().enumerate() {
        for &j in ss {
            preds[j].push(i);
        }
    }
    let mut work: VecDeque<usize> = (0..n).collect();
    while let Some(i) = work.pop_front() {
        let mut out = vec![false; nslots];
        for &s in &succs[i] {
            for (o, l) in out.iter_mut().zip(&live[s]) {
                *o |= *l;
            }
        }
        for w in write_slots(&insts[i]) {
            out[w as usize] = false;
        }
        for r in reads(&insts[i]) {
            out[r as usize] = true;
        }
        if out != live[i] {
            live[i] = out;
            for &p in &preds[i] {
                work.push_back(p);
            }
        }
    }
    live
}

/// The slots that may hold an arena pointer allocated on a path from the loop
/// entry back to its head, starting at the instructions `starts` (the entry
/// edges' targets and the head). `None` when the head is not reachable from
/// itself.
fn loop_taint(
    insts: &[Inst],
    masks: &[Option<Vec<u16>>],
    succs: &[Vec<usize>],
    nslots: usize,
    starts: &[usize],
    head: usize,
) -> Option<Vec<bool>> {
    let n = insts.len();
    let mut st: Vec<Option<Vec<bool>>> = vec![None; n];
    for &s in starts {
        st[s] = Some(vec![false; nslots]);
    }
    let mut work = VecDeque::from_iter(starts.iter().copied());
    while let Some(i) = work.pop_front() {
        let Some(cur) = st[i].clone() else {
            continue;
        };
        let mut next = cur.clone();
        for w in write_slots(&insts[i]) {
            next[w as usize] = true;
        }
        if let Some(m) = masks[i].as_ref() {
            refine_taint(&insts[i], m, &cur, &mut next);
        }
        for &s in &succs[i] {
            match &mut st[s] {
                None => {
                    st[s] = Some(next.clone());
                    work.push_back(s);
                }
                Some(o) => {
                    let mut changed = false;
                    for (a, b) in o.iter_mut().zip(&next) {
                        if *b && !*a {
                            *a = true;
                            changed = true;
                        }
                    }
                    if changed {
                        work.push_back(s);
                    }
                }
            }
        }
    }
    st[head].clone()
}

/// The writes of one op that are provably bare words: a scalar result, a
/// literal's own word, a copy of a value that was not itself fresh, or a
/// write through a slot that keeps pointing at the same array.
fn refine_taint(inst: &Inst, m: &[u16], cur: &[bool], next: &mut [bool]) {
    // a copy shares a string's word but gives an array its own box
    let copy = |s: Src| match s {
        Src::Const(_, t) => is_array(t),
        Src::Slot(k) => is_array(m[k as usize]) || cur[k as usize],
    };
    match *inst {
        Inst::Copy { src, dst: Some(d) } => next[d as usize] = copy(src),
        Inst::Assign { src, dst, res } => {
            // a literal string's bytes are copied into the arena
            let t = copy(src) || matches!(src, Src::Const(_, M_STR));
            next[dst as usize] = t;
            if let Some(r) = res {
                next[r as usize] = t;
            }
        }
        Inst::JmpEx {
            res: Some(r), a, ..
        }
        | Inst::JmpSet {
            res: Some(r), a, ..
        }
        | Inst::Coalesce {
            res: Some(r), a, ..
        } => next[r as usize] = copy(a),
        Inst::Bin {
            op, dst: Some(d), ..
        } if op != Opcode::Concat => next[d as usize] = false,
        Inst::Un { dst: Some(d), .. }
        | Inst::TypeCheck { dst: Some(d), .. }
        | Inst::IssetEmpty { dst: Some(d), .. }
        | Inst::IssetDim { dst: Some(d), .. } => next[d as usize] = false,
        Inst::Inc { slot, res, .. } => {
            next[slot as usize] = false;
            if let Some(r) = res {
                next[r as usize] = false;
            }
        }
        Inst::AssignOp { op, lhs, res, .. } if op != Opcode::Concat => {
            next[lhs as usize] = false;
            if let Some(r) = res {
                next[r as usize] = false;
            }
        }
        // the slot keeps pointing at the same array; only its elements change
        Inst::ArrSet { arr, .. } | Inst::ArrSetOp { arr, .. } | Inst::ArrPush { arr, .. } => {
            next[arr as usize] = cur[arr as usize];
        }
        Inst::Intrinsic { dst: Some(d), .. } => next[d as usize] = false,
        Inst::ArgvN { dst, .. } => next[dst as usize] = false,
        Inst::FeReset { it, .. } => next[it as usize] = false,
        Inst::Unset { slot } => next[slot as usize] = false,
        Inst::FetchConst { tag: t, dst, .. } | Inst::BindGlobal { tag: t, dst, .. } => {
            next[dst as usize] = !scalar_tag(t);
        }
        _ => {}
    }
}

/// Compile the body, preferring the analysis that keeps an inexact int
/// division native (`M_NUM`). A body whose number reaches an op with no
/// run-time-kind path is re-analyzed with the int-only rule, which deopts at
/// the division instead.
fn analyze(
    func: &Func,
    oa: &OpArray,
    sig: u64,
    vm: &mut crate::vm::Vm,
    unsupported: &mut Option<Opcode>,
) -> Option<Compiled> {
    analyze_with(func, oa, sig, vm, unsupported, true)
        .or_else(|| analyze_with(func, oa, sig, vm, unsupported, false))
}

/// The tag the callee's compiled variant returns for this site's signature;
/// `M_INT` while that cannot be known yet - the resolver then only accepts an
/// int-returning variant, so assuming int stays sound.
fn site_ret(vm: &mut crate::vm::Vm, site: &JitSite) -> u16 {
    let (name, mask, sig, ret) = site;
    if *ret != 0 && *ret != M_INT {
        return *ret;
    }
    let Some(f) = lookup_callable(vm, name) else {
        return M_INT;
    };
    let crate::func::FuncBody::User(oa) = &f.body else {
        return M_INT;
    };
    // a declared parameter type is not checked here: this signature is only a
    // guess made to learn the return tag, and `resolve_callee` checks the
    // signature the site finally sends
    if f.params.len() > MAX_ARGS || *mask != (1u64 << f.params.len()) - 1 {
        return M_INT;
    }
    let state = vm.jit_cache.state(oa);
    let Ok(entry) = state.jit_entry(oa, &f, vm, *sig) else {
        return M_INT;
    };
    let t = entry.ret;
    match t {
        t @ (M_INT | M_BOOL | M_FLOAT | M_STR | M_NULL | M_OBJ) => t,
        _ => M_INT,
    }
}

fn make_module() -> Option<JITModule> {
    let mut builder = settings::builder();
    builder.set("is_pic", "false").ok()?;
    builder.set("use_colocated_libcalls", "false").ok()?;
    let isa = cranelift::native::builder()
        .ok()?
        .finish(settings::Flags::new(builder))
        .ok()?;
    let mut builder = JITBuilder::with_isa(isa, default_libcall_names());
    builder.symbol("php_jit_safepoint", safepoint as *const u8);
    builder.symbol("php_jit_arena_mark", rt_arena_mark as *const u8);
    builder.symbol("php_jit_arena_rewind", rt_arena_rewind as *const u8);
    builder.symbol("php_jit_concat", rt_concat as *const u8);
    builder.symbol("php_jit_concat_into", rt_concat_into as *const u8);
    builder.symbol("php_jit_text_into", rt_text_into as *const u8);
    builder.symbol("php_jit_compare", rt_compare as *const u8);
    builder.symbol("php_jit_ident", rt_str_ident as *const u8);
    builder.symbol("php_jit_truthy", rt_str_truthy as *const u8);
    builder.symbol("php_jit_append", rt_append as *const u8);
    builder.symbol("php_jit_append_grow", rt_append_grow as *const u8);
    builder.symbol("php_jit_str_copy", rt_str_copy as *const u8);
    builder.symbol("php_jit_echo", rt_echo as *const u8);
    builder.symbol("php_jit_rope", rt_rope as *const u8);
    builder.symbol("php_jit_arr_new", rt_arr_new as *const u8);
    builder.symbol("php_jit_arr_copy", rt_arr_copy as *const u8);
    builder.symbol("php_jit_arr_set", rt_arr_set as *const u8);
    builder.symbol("php_jit_arr_get", rt_arr_get as *const u8);
    builder.symbol("php_jit_str_get", rt_str_get as *const u8);
    builder.symbol("php_jit_arr_next", rt_arr_next as *const u8);
    builder.symbol("php_jit_fetch_const", rt_fetch_const as *const u8);
    builder.symbol("php_jit_bind_global", rt_bind_global as *const u8);
    builder.symbol("php_jit_isset_dim", rt_isset_dim as *const u8);
    builder.symbol("php_jit_dtoi", rt_dtoi as *const u8);
    builder.symbol("php_jit_intrinsic", rt_intrinsic as *const u8);
    builder.symbol("php_jit_num_div", rt_num_div as *const u8);
    builder.symbol("php_jit_obj_new", rt_obj_new as *const u8);
    builder.symbol("php_jit_argc", rt_argc as *const u8);
    builder.symbol("php_jit_argv", rt_argv as *const u8);
    Some(JITModule::new(builder))
}

fn compile(
    func: &Func,
    oa: &OpArray,
    state: &CodeState,
    sig: u64,
    vm: &mut crate::vm::Vm,
) -> Result<(usize, usize, u16), CompileFailure> {
    let mut unsupported = None;
    let c = analyze(func, oa, sig, vm, &mut unsupported).ok_or_else(|| {
        unsupported.map_or(CompileFailure::Analysis, CompileFailure::UnsupportedOpcode)
    })?;
    // A table has a stable address for the lifetime of the native code.
    // Variants can share it when their call sites send the same tags.
    if state.jit_table.get().is_none() && !c.callees.is_empty() {
        state.jit_table.get_or_init(|| {
            (0..c.callees.len())
                .map(|_| Cell::new(JitDesc::EMPTY))
                .collect()
        });
        state
            .jit_names
            .borrow_mut()
            .extend(c.callees.iter().cloned());
    } else if !c.callees.is_empty() && *state.jit_names.borrow() != c.callees {
        return Err(CompileFailure::CallTable);
    }
    let slot = &mut vm.jit_cache.backend;
    if slot.is_none() {
        let module = make_module().ok_or(CompileFailure::Backend)?;
        let context = module.make_context();
        *slot = Some(Backend {
            module,
            context,
            frontend: FunctionBuilderContext::new(),
        });
    }
    let backend = slot.as_mut().ok_or(CompileFailure::Backend)?;
    let entry = lower(backend, &c);
    // Configuration or code generation can fail before finalization. Start
    // the next variant with a cleared context on both paths.
    backend.module.clear_context(&mut backend.context);
    let entry = entry.ok_or(CompileFailure::Backend)?;
    Ok((entry, state.table_address(), c.ret))
}

/// One block per op that can be reached. Blocks created for jump targets are
/// filled when the linear walk gets to their op.
fn block_at(blocks: &mut [Option<Block>], bcx: &mut FunctionBuilder, i: usize) -> Block {
    match blocks[i] {
        Some(b) => b,
        None => {
            let b = bcx.create_block();
            blocks[i] = Some(b);
            b
        }
    }
}

fn lower(backend: &mut Backend, c: &Compiled) -> Option<usize> {
    let Backend {
        module,
        context: ctx,
        frontend,
    } = backend;
    let n = c.insts.len();
    let ptr_ty = module.target_config().pointer_type();
    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(ptr_ty));
    sig.params.push(AbiParam::new(ptr_ty));
    sig.params.push(AbiParam::new(types::I32));
    sig.params.push(AbiParam::new(ptr_ty));
    sig.params.push(AbiParam::new(ptr_ty));
    sig.params.push(AbiParam::new(ptr_ty));
    // the arena the call's strings are allocated in
    sig.params.push(AbiParam::new(ptr_ty));
    sig.returns.push(AbiParam::new(types::I32));
    ctx.func.signature = sig.clone();
    // the callee-table entries have the compiled ABI too
    let call_sig = ctx.func.import_signature(sig.clone());
    // A fresh name per compile: an address-derived one collides when an op
    // array is dropped (`eval`, re-includes) and a new one lands on its
    // address, and `define_function` then refuses the second definition.
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let sym = format!(
        "php_jit_{}",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let fid = match module.declare_function(&sym, Linkage::Local, &sig) {
        Ok(v) => v,
        Err(_) => return None,
    };
    let mut ssig = module.make_signature();
    ssig.params.push(AbiParam::new(ptr_ty));
    ssig.params.push(AbiParam::new(ptr_ty));
    ssig.returns.push(AbiParam::new(types::I32));
    let sfid = module
        .declare_function("php_jit_safepoint", Linkage::Import, &ssig)
        .ok()?;
    // php_jit_arena_mark / php_jit_arena_rewind(arena, words)
    let mut rwsig = module.make_signature();
    rwsig.params.push(AbiParam::new(ptr_ty));
    rwsig.params.push(AbiParam::new(ptr_ty));
    let mkfid = module
        .declare_function("php_jit_arena_mark", Linkage::Import, &rwsig)
        .ok()?;
    let rwfid = module
        .declare_function("php_jit_arena_rewind", Linkage::Import, &rwsig)
        .ok()?;
    // php_jit_concat(vm, arena, a, ta, b, tb) -> *const ZStr
    let mut ksig = module.make_signature();
    for t in [
        ptr_ty,
        ptr_ty,
        types::I64,
        types::I32,
        types::I64,
        types::I32,
    ] {
        ksig.params.push(AbiParam::new(t));
    }
    ksig.returns.push(AbiParam::new(ptr_ty));
    let kfid = module
        .declare_function("php_jit_concat", Linkage::Import, &ksig)
        .ok()?;
    // php_jit_concat_into(vm, arena, old, a, ta, b, tb) -> *const ZStr
    let mut kisig = module.make_signature();
    for t in [
        ptr_ty,
        ptr_ty,
        ptr_ty,
        types::I64,
        types::I32,
        types::I64,
        types::I32,
    ] {
        kisig.params.push(AbiParam::new(t));
    }
    kisig.returns.push(AbiParam::new(ptr_ty));
    let kifid = module
        .declare_function("php_jit_concat_into", Linkage::Import, &kisig)
        .ok()?;
    // php_jit_text_into(arena, old, v, tv) -> *const ZStr
    let mut tisig = module.make_signature();
    for t in [ptr_ty, ptr_ty, types::I64, types::I32] {
        tisig.params.push(AbiParam::new(t));
    }
    tisig.returns.push(AbiParam::new(ptr_ty));
    let tifid = module
        .declare_function("php_jit_text_into", Linkage::Import, &tisig)
        .ok()?;
    // php_jit_compare(vm, a, ta, b, tb) -> i32
    let mut msig = module.make_signature();
    for t in [ptr_ty, types::I64, types::I32, types::I64, types::I32] {
        msig.params.push(AbiParam::new(t));
    }
    msig.returns.push(AbiParam::new(types::I32));
    let mfid = module
        .declare_function("php_jit_compare", Linkage::Import, &msig)
        .ok()?;
    // php_jit_ident(a, b) -> i32
    let mut isig = module.make_signature();
    for t in [ptr_ty, ptr_ty] {
        isig.params.push(AbiParam::new(t));
    }
    isig.returns.push(AbiParam::new(types::I32));
    let ifid = module
        .declare_function("php_jit_ident", Linkage::Import, &isig)
        .ok()?;
    // php_jit_truthy(a) -> i32
    let mut tsig = module.make_signature();
    tsig.params.push(AbiParam::new(ptr_ty));
    tsig.returns.push(AbiParam::new(types::I32));
    let tfid = module
        .declare_function("php_jit_truthy", Linkage::Import, &tsig)
        .ok()?;
    // php_jit_append(vm, arena, slot, b, tb) -> *const ZStr
    let mut asig = module.make_signature();
    for t in [ptr_ty, ptr_ty, ptr_ty, types::I64, types::I32] {
        asig.params.push(AbiParam::new(t));
    }
    asig.returns.push(AbiParam::new(ptr_ty));
    let afid = module
        .declare_function("php_jit_append", Linkage::Import, &asig)
        .ok()?;
    let agfid = module
        .declare_function("php_jit_append_grow", Linkage::Import, &asig)
        .ok()?;
    // php_jit_str_copy(arena, s) -> *const ZStr
    let mut csig = module.make_signature();
    for t in [ptr_ty, ptr_ty] {
        csig.params.push(AbiParam::new(t));
    }
    csig.returns.push(AbiParam::new(ptr_ty));
    let cfid = module
        .declare_function("php_jit_str_copy", Linkage::Import, &csig)
        .ok()?;
    // php_jit_echo(vm, arena, v, tv) -> i32
    let mut esig = module.make_signature();
    for t in [ptr_ty, ptr_ty, types::I64, types::I32] {
        esig.params.push(AbiParam::new(t));
    }
    esig.returns.push(AbiParam::new(types::I32));
    let efid = module
        .declare_function("php_jit_echo", Linkage::Import, &esig)
        .ok()?;
    // php_jit_rope(vm, arena, v, tv) -> *const ZStr
    let mut rsig = module.make_signature();
    for t in [ptr_ty, ptr_ty, types::I64, types::I32] {
        rsig.params.push(AbiParam::new(t));
    }
    rsig.returns.push(AbiParam::new(ptr_ty));
    let rope_fid = module
        .declare_function("php_jit_rope", Linkage::Import, &rsig)
        .ok()?;
    // php_jit_arr_new(arena) -> *const Rc<ZArray>
    let mut nsig = module.make_signature();
    nsig.params.push(AbiParam::new(ptr_ty));
    nsig.returns.push(AbiParam::new(ptr_ty));
    let nfid = module
        .declare_function("php_jit_arr_new", Linkage::Import, &nsig)
        .ok()?;
    // php_jit_arr_copy(arena, a) -> *const Rc<ZArray>
    let mut osig = module.make_signature();
    for t in [ptr_ty, ptr_ty] {
        osig.params.push(AbiParam::new(t));
    }
    osig.returns.push(AbiParam::new(ptr_ty));
    let xfid = module
        .declare_function("php_jit_arr_copy", Linkage::Import, &osig)
        .ok()?;
    // php_jit_arr_set(arena, a, has_key, key, val, val_tag)
    let mut psig = module.make_signature();
    for t in [
        ptr_ty,
        ptr_ty,
        types::I32,
        types::I64,
        types::I64,
        types::I32,
    ] {
        psig.params.push(AbiParam::new(t));
    }
    let pfid = module
        .declare_function("php_jit_arr_set", Linkage::Import, &psig)
        .ok()?;
    // php_jit_arr_get(a, key, key_tag, out) -> i32
    let mut gsig = module.make_signature();
    for t in [ptr_ty, types::I64, types::I32, ptr_ty] {
        gsig.params.push(AbiParam::new(t));
    }
    gsig.returns.push(AbiParam::new(types::I32));
    let gfid = module
        .declare_function("php_jit_arr_get", Linkage::Import, &gsig)
        .ok()?;
    // php_jit_str_get(arena, s, key, out) -> i32
    let mut sgsig = module.make_signature();
    for t in [ptr_ty, ptr_ty, types::I64, ptr_ty] {
        sgsig.params.push(AbiParam::new(t));
    }
    sgsig.returns.push(AbiParam::new(types::I32));
    let sgfid = module
        .declare_function("php_jit_str_get", Linkage::Import, &sgsig)
        .ok()?;
    // php_jit_arr_next(a, pos, out, key) -> i32
    let mut jsig = module.make_signature();
    for t in [ptr_ty, ptr_ty, ptr_ty, ptr_ty] {
        jsig.params.push(AbiParam::new(t));
    }
    jsig.returns.push(AbiParam::new(types::I32));
    let qfid = module
        .declare_function("php_jit_arr_next", Linkage::Import, &jsig)
        .ok()?;
    // php_jit_fetch_const(vm, arena, name, tag, out) -> i32
    let mut fcsig = module.make_signature();
    for t in [ptr_ty, ptr_ty, ptr_ty, types::I32, ptr_ty] {
        fcsig.params.push(AbiParam::new(t));
    }
    fcsig.returns.push(AbiParam::new(types::I32));
    let fcfid = module
        .declare_function("php_jit_fetch_const", Linkage::Import, &fcsig)
        .ok()?;
    // same signature as fetch_const
    let bgfid = module
        .declare_function("php_jit_bind_global", Linkage::Import, &fcsig)
        .ok()?;
    // php_jit_isset_dim(a, key, ktag, empty, out) -> i32
    let mut idsig = module.make_signature();
    for t in [ptr_ty, types::I64, types::I32, types::I32, ptr_ty] {
        idsig.params.push(AbiParam::new(t));
    }
    idsig.returns.push(AbiParam::new(types::I32));
    let idfid = module
        .declare_function("php_jit_isset_dim", Linkage::Import, &idsig)
        .ok()?;
    // php_jit_dtoi(f, out) -> i32
    let mut dsig = module.make_signature();
    for t in [types::F64, ptr_ty] {
        dsig.params.push(AbiParam::new(t));
    }
    dsig.returns.push(AbiParam::new(types::I32));
    let dfid = module
        .declare_function("php_jit_dtoi", Linkage::Import, &dsig)
        .ok()?;
    // php_jit_obj_new(arena) -> *mut i64
    let mut onsig = module.make_signature();
    onsig.params.push(AbiParam::new(ptr_ty));
    onsig.returns.push(AbiParam::new(ptr_ty));
    let onfid = module
        .declare_function("php_jit_obj_new", Linkage::Import, &onsig)
        .ok()?;
    // php_jit_argc(arena) -> i64
    let mut acsig = module.make_signature();
    acsig.params.push(AbiParam::new(ptr_ty));
    acsig.returns.push(AbiParam::new(types::I64));
    let acfid = module
        .declare_function("php_jit_argc", Linkage::Import, &acsig)
        .ok()?;
    // php_jit_argv(arena, i, out) -> i32
    let mut avsig = module.make_signature();
    for t in [ptr_ty, types::I64, ptr_ty] {
        avsig.params.push(AbiParam::new(t));
    }
    avsig.returns.push(AbiParam::new(types::I32));
    let avfid = module
        .declare_function("php_jit_argv", Linkage::Import, &avsig)
        .ok()?;
    // php_jit_intrinsic(vm, arena, id, args, out) -> i32
    let mut insig = module.make_signature();
    for t in [ptr_ty, ptr_ty, types::I32, ptr_ty, ptr_ty] {
        insig.params.push(AbiParam::new(t));
    }
    insig.returns.push(AbiParam::new(types::I32));
    let infid = module
        .declare_function("php_jit_intrinsic", Linkage::Import, &insig)
        .ok()?;
    // php_jit_num_div(a, b, out) -> i32
    let mut ndsig = module.make_signature();
    for t in [types::I64, types::I64, ptr_ty] {
        ndsig.params.push(AbiParam::new(t));
    }
    ndsig.returns.push(AbiParam::new(types::I32));
    let ndfid = module
        .declare_function("php_jit_num_div", Linkage::Import, &ndsig)
        .ok()?;
    ctx.func.name = UserFuncName::user(0, fid.as_u32());

    {
        let mut bcx = FunctionBuilder::new(&mut ctx.func, frontend);
        let exits = DEOPT_CODES.map(|_| bcx.create_block());
        let [
            deopt,
            depth_exit,
            safepoint_exit,
            operand_exit,
            arithmetic_exit,
            access_exit,
            callee_exit,
            conversion_exit,
        ] = exits;
        let propagate = bcx.create_block();
        bcx.append_block_param(propagate, types::I32);
        let entry = bcx.create_block();
        bcx.switch_to_block(entry);
        bcx.append_block_params_for_function_params(entry);
        let params = bcx.block_params(entry).to_vec();
        let (args_ptr, out_ptr, depth, vm_ptr, counter, callees, arena) = (
            params[0], params[1], params[2], params[3], params[4], params[5], params[6],
        );

        let vars: Vec<Variable> = (0..c.nslots).map(|_| bcx.declare_var(types::I64)).collect();
        let zero = bcx.ins().iconst(types::I64, 0);
        for &v in &vars {
            bcx.def_var(v, zero);
        }
        // the run-time tag of an `M_NUM` slot, written beside its word
        let kinds: Vec<Variable> = (0..c.nslots).map(|_| bcx.declare_var(types::I32)).collect();

        // one outgoing buffer per call nesting depth: a nested call's SENDs
        // must not overwrite the arguments of the call it sits inside
        let args_slot = bcx.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            (MAX_ARGS * 8 * c.bufs as usize) as u32,
            3,
        ));
        let args_bases: Vec<_> = (0..c.bufs)
            .map(|k| {
                bcx.ins()
                    .stack_addr(ptr_ty, args_slot, (k * MAX_ARGS as u32 * 8) as i32)
            })
            .collect();
        let out_slot =
            bcx.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
        // a word pair for the intrinsic and numeric-division helpers
        let pair_slot =
            bcx.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
        // the arena's position at each rewindable loop's entry: strings,
        // arrays, bytes
        let mark_slots: Vec<Option<StackSlot>> = (0..n)
            .map(|i| {
                c.rewind[i].then(|| {
                    bcx.create_sized_stack_slot(StackSlotData::new(
                        StackSlotKind::ExplicitSlot,
                        24,
                        3,
                    ))
                })
            })
            .collect();
        // the edge (instruction, successor) enters a rewindable loop and must
        // record its mark first
        let mark_for = |i: usize, succ: usize| -> Option<StackSlot> {
            if succ >= n {
                return None;
            }
            c.marks[i]
                .iter()
                .find(|&&(j, _)| j as usize == succ)
                .map(|&(_, h)| mark_slots[h as usize])
                .unwrap_or(None)
        };
        let self_ref = module.declare_func_in_func(fid, &mut bcx.func);
        let safep = module.declare_func_in_func(sfid, &mut bcx.func);
        let rt = Rt {
            concat: module.declare_func_in_func(kfid, &mut bcx.func),
            concat_into: module.declare_func_in_func(kifid, &mut bcx.func),
            text_into: module.declare_func_in_func(tifid, &mut bcx.func),
            mark: module.declare_func_in_func(mkfid, &mut bcx.func),
            rewind: module.declare_func_in_func(rwfid, &mut bcx.func),
            compare: module.declare_func_in_func(mfid, &mut bcx.func),
            ident: module.declare_func_in_func(ifid, &mut bcx.func),
            truthy: module.declare_func_in_func(tfid, &mut bcx.func),
            append: module.declare_func_in_func(afid, &mut bcx.func),
            append_grow: module.declare_func_in_func(agfid, &mut bcx.func),
            str_copy: module.declare_func_in_func(cfid, &mut bcx.func),
            echo: module.declare_func_in_func(efid, &mut bcx.func),
            rope: module.declare_func_in_func(rope_fid, &mut bcx.func),
            arr_new: module.declare_func_in_func(nfid, &mut bcx.func),
            arr_copy: module.declare_func_in_func(xfid, &mut bcx.func),
            arr_set: module.declare_func_in_func(pfid, &mut bcx.func),
            arr_get: module.declare_func_in_func(gfid, &mut bcx.func),
            str_get: module.declare_func_in_func(sgfid, &mut bcx.func),
            arr_next: module.declare_func_in_func(qfid, &mut bcx.func),
            fetch_const: module.declare_func_in_func(fcfid, &mut bcx.func),
            bind_global: module.declare_func_in_func(bgfid, &mut bcx.func),
            isset_dim: module.declare_func_in_func(idfid, &mut bcx.func),
            dtoi: module.declare_func_in_func(dfid, &mut bcx.func),
            intrinsic: module.declare_func_in_func(infid, &mut bcx.func),
            num_div: module.declare_func_in_func(ndfid, &mut bcx.func),
            obj_new: module.declare_func_in_func(onfid, &mut bcx.func),
            argc: module.declare_func_in_func(acfid, &mut bcx.func),
            argv: module.declare_func_in_func(avfid, &mut bcx.func),
            vm: vm_ptr,
            arena,
        };
        let flags = MemFlagsData::new();
        let poll = bcx.declare_var(types::I64);
        let interval = bcx
            .ins()
            .iconst(types::I64, crate::timer::POLL_INTERVAL as i64);
        bcx.def_var(poll, interval);

        // the entry point's `$argc` comes from the request, not a slot
        if let Some(k) = c.argc {
            let call = bcx.ins().call(rt.argc, &[arena]);
            let v = bcx.inst_results(call)[0];
            bcx.def_var(vars[k as usize], v);
        }
        // a method's receiver rides in the last argument slot
        if let Some(k) = c.this_slot {
            let v = bcx
                .ins()
                .load(types::I64, flags, args_ptr, ((MAX_ARGS - 1) * 8) as i32);
            bcx.def_var(vars[k as usize], v);
        }

        // head 0 is entered at the function's start, which is no edge, so its
        // loop's mark is recorded here - once per call, not at the back edge
        if let Some(st) = mark_slots[0] {
            let addr = bcx.ins().stack_addr(ptr_ty, st, 0);
            bcx.ins().call(rt.mark, &[arena, addr]);
        }

        let start = bcx.create_block();
        let too_deep = bcx
            .ins()
            .icmp_imm_u(IntCC::UnsignedGreaterThan, depth, MAX_DEPTH);
        bcx.ins().brif(too_deep, depth_exit, &[], start, &[]);

        let read = |bcx: &mut FunctionBuilder, s: Src| -> Value {
            match s {
                Src::Const(v, _) => bcx.ins().iconst(types::I64, v),
                Src::Slot(k) => bcx.use_var(vars[k as usize]),
            }
        };
        // A slot whose mask still includes M_UNDEF is checked at run time;
        // the word it holds has the one kind left in the mask. Empty-array
        // bits are the same array as its definite element kind.
        let static_tag = |i: usize, k: u32| -> u16 {
            let t = c.masks[i].as_ref().map_or(M_INT, |m| m[k as usize]);
            match t & !(M_UNDEF | M_ARR_ANY | M_NULLISH) {
                0 => M_ARR_ANY,
                M_ARR => M_ARR,
                M_ARR_STR => M_ARR_STR,
                M_NULL => M_NULL,
                rest if is_single(rest) => rest,
                _ => M_INT,
            }
        };
        let raw_at =
            |i: usize, k: u32| -> u16 { c.masks[i].as_ref().map_or(M_INT, |m| m[k as usize]) };
        let mask_at = |i: usize, k: u32| -> u16 { static_tag(i, k) };
        let tag_at = |i: usize, s: Src| -> u16 {
            match s {
                Src::Const(_, t) => t,
                Src::Slot(k) => static_tag(i, k),
            }
        };
        let tag_of_src = |i: usize, s: Src| -> u16 {
            match s {
                Src::Const(_, t) => t,
                Src::Slot(k) => raw_at(i, k),
            }
        };

        // A backward branch target heads a loop, so a safepoint poll there
        // runs once per iteration (a cycle must contain a backward edge).
        let mut loop_head = vec![false; n];
        for (i, inst) in c.insts.iter().enumerate() {
            let target = match *inst {
                Inst::Jmp { target }
                | Inst::JmpIf { target, .. }
                | Inst::JmpEx { target, .. }
                | Inst::JmpSet { target, .. }
                | Inst::Coalesce { target, .. } => target as usize,
                _ => continue,
            };
            if target <= i {
                loop_head[target] = true;
            }
        }

        let mut blocks: Vec<Option<Block>> = vec![None; n];
        blocks[0] = Some(start);
        let mut i = 0;
        while i < n {
            let b = block_at(&mut blocks, &mut bcx, i);
            bcx.switch_to_block(b);
            if loop_head[i] {
                // free what the previous iteration allocated before the
                // safepoint charges the arena for it; the first iteration
                // rewinds to the mark its entry edge just recorded
                if let Some(st) = mark_slots[i] {
                    let addr = bcx.ins().stack_addr(ptr_ty, st, 0);
                    bcx.ins().call(rt.rewind, &[arena, addr]);
                }
                poll_point(&mut bcx, safepoint_exit, poll, safep, vm_ptr, arena);
            }
            let inst = c.insts[i];
            // A read of a slot that may still be unset deoptimises here, so the
            // interpreter replays it and its warning. Slots start at zero, so
            // an unset slot is the word 0; an assigned int 0 deoptimises too,
            // which only costs the compiled run.
            let vivified = container_of(&inst);
            for r in reads(&inst) {
                if vivified == Some(r) || raw_at(i, r) & M_UNDEF == 0 {
                    continue;
                }
                let w = bcx.use_var(vars[r as usize]);
                let unset = bcx.ins().icmp_imm_s(IntCC::Equal, w, 0);
                let ok = bcx.create_block();
                bcx.ins().brif(unset, operand_exit, &[], ok, &[]);
                bcx.switch_to_block(ok);
            }
            let next = i + 1;
            let mut terminated = false;
            match inst {
                Inst::Nop => {}
                Inst::Recv { arg, dst, .. } => {
                    let v = bcx
                        .ins()
                        .load(types::I64, flags, args_ptr, ((arg - 1) * 8) as i32);
                    bcx.def_var(vars[dst as usize], v);
                }
                Inst::Copy { src, dst } => {
                    if let Some(d) = dst {
                        let v = read(&mut bcx, src);
                        let v = copy_val(&mut bcx, &rt, v, tag_at(i, src));
                        bcx.def_var(vars[d as usize], v);
                        if tag_at(i, src) == M_NUM
                            && let Some(k) = src.slot()
                        {
                            let k = bcx.use_var(kinds[k as usize]);
                            bcx.def_var(kinds[d as usize], k);
                        }
                    }
                }
                Inst::IssetEmpty { empty, a, dst } => {
                    let t = tag_at(i, a);
                    // The interpreter's `isset()` is "not null", `empty()` is
                    // "not truthy". Both fold from the slot's static tag; a
                    // string's truthiness needs its bytes, so the runtime
                    // helper decides that one. `M_UNDEF` reads deopt above, so
                    // the interpreter still raises the undefined warning.
                    let yes = if empty {
                        let v = read(&mut bcx, a);
                        let truthy = truthy(&mut bcx, conversion_exit, &rt, v, t);
                        let is_empty = bcx.ins().icmp_imm_s(IntCC::Equal, truthy, 0);
                        bcx.ins().uextend(types::I64, is_empty)
                    } else {
                        bcx.ins().iconst(types::I64, (t != M_NULL) as i64)
                    };
                    if let Some(d) = dst {
                        bcx.def_var(vars[d as usize], yes);
                    }
                }
                Inst::TypeCheck { src, mask, dst } => {
                    // The slot's static tag is the answer, so the op becomes a
                    // constant. Analysis rejected a number of run-time kind
                    // and a nullable scalar, whose answer would vary. A node
                    // word is the exception: it is null when it is 0, so
                    // `is_object` / `is_null` test the word.
                    use crate::types::mask::{ARRAY, BOOL, DOUBLE, LONG, NULL, OBJECT, STRING};
                    if let Some(d) = dst {
                        let t = tag_at(i, src);
                        let v = if t == M_OBJ {
                            let w = read(&mut bcx, src);
                            let isnull = bcx.ins().icmp_imm_s(IntCC::Equal, w, 0);
                            let null_bit = bcx.ins().iconst(types::I64, (NULL & mask != 0) as i64);
                            let obj_bit = bcx.ins().iconst(types::I64, (OBJECT & mask != 0) as i64);
                            bcx.ins().select(isnull, null_bit, obj_bit)
                        } else {
                            let bit = match t {
                                M_INT => LONG,
                                M_BOOL => BOOL,
                                M_FLOAT => DOUBLE,
                                M_STR => STRING,
                                M_NULL => NULL,
                                _ => ARRAY,
                            };
                            bcx.ins().iconst(types::I64, (bit & mask != 0) as i64)
                        };
                        bcx.def_var(vars[d as usize], v);
                    }
                }
                Inst::Assign { src, dst, res } => {
                    let v = read(&mut bcx, src);
                    // two slots must not share one array, nor one string a
                    // later `.=` grows in place: the first takes a copy
                    let t = tag_at(i, src);
                    let literal = matches!(src, Src::Const(_, M_STR))
                        && (c.own[dst as usize] || res.is_some_and(|r| c.own[r as usize]));
                    let w = if literal {
                        let call = bcx.ins().call(rt.str_copy, &[rt.arena, v]);
                        bcx.inst_results(call)[0]
                    } else {
                        copy_val(&mut bcx, &rt, v, t)
                    };
                    bcx.def_var(vars[dst as usize], w);
                    if let Some(r) = res {
                        let x = if r != dst && literal {
                            let call = bcx.ins().call(rt.str_copy, &[rt.arena, w]);
                            bcx.inst_results(call)[0]
                        } else if r != dst {
                            copy_val(&mut bcx, &rt, w, t)
                        } else {
                            w
                        };
                        bcx.def_var(vars[r as usize], x);
                    }
                    if t == M_NUM
                        && let Some(k) = src.slot()
                    {
                        let k = bcx.use_var(kinds[k as usize]);
                        bcx.def_var(kinds[dst as usize], k);
                        if let Some(r) = res {
                            bcx.def_var(kinds[r as usize], k);
                        }
                    }
                }
                Inst::AssignOp { op, lhs, rhs, res } => {
                    let a = bcx.use_var(vars[lhs as usize]);
                    let z = read(&mut bcx, rhs);
                    let (ta, tb) = (mask_at(i, lhs), tag_at(i, rhs));
                    if op == Opcode::Concat && ta == M_STR {
                        let t = bcx.ins().iconst(types::I32, tb as i64);
                        let grow = c.grow[i];
                        let v = str_append(&mut bcx, &rt, conversion_exit, a, z, t, grow);
                        bcx.def_var(vars[lhs as usize], v);
                        if let Some(r) = res {
                            let w = if r != lhs {
                                copy_val(&mut bcx, &rt, v, M_STR)
                            } else {
                                v
                            };
                            bcx.def_var(vars[r as usize], w);
                        }
                    } else if bin_result(op, ta, tb, c.num) == M_NUM {
                        let (v, k) = num_div(&mut bcx, &rt, arithmetic_exit, ptr_ty, a, z);
                        bcx.def_var(kinds[lhs as usize], k);
                        if let Some(r) = res {
                            bcx.def_var(kinds[r as usize], k);
                        }
                        bcx.def_var(vars[lhs as usize], v);
                        if let Some(r) = res {
                            bcx.def_var(vars[r as usize], v);
                        }
                    } else {
                        let v = binop(&mut bcx, arithmetic_exit, &rt, op, a, z, ta, tb);
                        bcx.def_var(vars[lhs as usize], v);
                        if let Some(r) = res {
                            bcx.def_var(vars[r as usize], v);
                        }
                    }
                }
                Inst::NewArr { dst, key, val } => {
                    let call = bcx.ins().call(rt.arr_new, &[rt.arena]);
                    let p = bcx.inst_results(call)[0];
                    let k = key.map(|k| (read(&mut bcx, k), tag_at(i, k)));
                    let v = read(&mut bcx, val);
                    arr_set(&mut bcx, &rt, p, k, v, tag_at(i, val));
                    bcx.def_var(vars[dst as usize], p);
                }
                Inst::ArrPush { arr, key, val } => {
                    let p = container(&mut bcx, &rt, &vars, arr, raw_at(i, arr));
                    let k = key.map(|k| (read(&mut bcx, k), tag_at(i, k)));
                    let v = read(&mut bcx, val);
                    arr_set(&mut bcx, &rt, p, k, v, tag_at(i, val));
                }
                Inst::ArrSet { arr, key, val, res } => {
                    let p = container(&mut bcx, &rt, &vars, arr, raw_at(i, arr));
                    let k = key.map(|k| (read(&mut bcx, k), tag_at(i, k)));
                    let v = read(&mut bcx, val);
                    arr_set(&mut bcx, &rt, p, k, v, tag_at(i, val));
                    if let Some(r) = res {
                        bcx.def_var(vars[r as usize], v);
                    }
                }
                Inst::ArrSetOp {
                    arr,
                    key,
                    op,
                    val,
                    res,
                } => {
                    let at = mask_at(i, arr);
                    let p = container(&mut bcx, &rt, &vars, arr, raw_at(i, arr));
                    let k = read(&mut bcx, key);
                    let vt = tag_at(i, val);
                    // an empty or still unset array takes the value's own kind;
                    // a missing key deoptimises so the interpreter warns
                    let et = elem_tag(at).unwrap_or(vt);
                    let cur = arr_get(&mut bcx, &rt, access_exit, p, k, tag_at(i, key));
                    let z = read(&mut bcx, val);
                    let v = binop(&mut bcx, arithmetic_exit, &rt, op, cur, z, et, vt);
                    let key = Some((k, tag_at(i, key)));
                    arr_set(&mut bcx, &rt, p, key, v, et);
                    if let Some(r) = res {
                        bcx.def_var(vars[r as usize], v);
                    }
                }
                Inst::DimGet { arr, key, dst } => {
                    let p = bcx.use_var(vars[arr as usize]);
                    let k = read(&mut bcx, key);
                    let v = if mask_at(i, arr) == M_STR {
                        str_get(&mut bcx, &rt, access_exit, p, k)
                    } else {
                        arr_get(&mut bcx, &rt, access_exit, p, k, tag_at(i, key))
                    };
                    bcx.def_var(vars[dst as usize], v);
                }
                Inst::Echo { src } => {
                    let v = read(&mut bcx, src);
                    let t = value_tag(&mut bcx, &kinds, i, src, tag_at);
                    let call = bcx.ins().call(rt.echo, &[rt.vm, rt.arena, v, t]);
                    let bad = bcx.inst_results(call)[0];
                    let fail = bcx.ins().icmp_imm_s(IntCC::NotEqual, bad, 0);
                    let ok = bcx.create_block();
                    bcx.ins().brif(fail, conversion_exit, &[], ok, &[]);
                    bcx.switch_to_block(ok);
                }
                Inst::RopeInit { src, dst } => {
                    let v = read(&mut bcx, src);
                    let t = value_tag(&mut bcx, &kinds, i, src, tag_at);
                    let call = bcx.ins().call(rt.rope, &[rt.vm, rt.arena, v, t]);
                    let p = bcx.inst_results(call)[0];
                    let bad = bcx.ins().icmp_imm_s(IntCC::Equal, p, 0);
                    let ok = bcx.create_block();
                    bcx.ins().brif(bad, conversion_exit, &[], ok, &[]);
                    bcx.switch_to_block(ok);
                    bcx.def_var(vars[dst as usize], p);
                }
                Inst::RopeAdd { acc, src, dst } => {
                    let a = bcx.use_var(vars[acc as usize]);
                    let z = read(&mut bcx, src);
                    let t = value_tag(&mut bcx, &kinds, i, src, tag_at);
                    let grow = c.grow[i];
                    let v = str_append(&mut bcx, &rt, conversion_exit, a, z, t, grow);
                    bcx.def_var(vars[dst as usize], v);
                }
                Inst::FeReset { it, .. } => {
                    let z = bcx.ins().iconst(types::I64, 0);
                    bcx.def_var(vars[it as usize], z);
                }
                Inst::FeFetch {
                    arr,
                    it,
                    key,
                    val,
                    end,
                } => {
                    let p = read(&mut bcx, arr);
                    // a cursor is a position in the array's bucket list
                    let st = bcx.create_sized_stack_slot(StackSlotData::new(
                        StackSlotKind::ExplicitSlot,
                        24,
                        3,
                    ));
                    let pos = bcx.ins().stack_addr(ptr_ty, st, 0);
                    let out = bcx.ins().stack_addr(ptr_ty, st, 8);
                    // a foreach that does not name the key takes any key kind
                    let out_key = if key.is_some() {
                        bcx.ins().stack_addr(ptr_ty, st, 16)
                    } else {
                        bcx.ins().iconst(ptr_ty, 0)
                    };
                    let cur = bcx.use_var(vars[it as usize]);
                    let f = MemFlagsData::new();
                    bcx.ins().store(f, cur, pos, 0);
                    let call = bcx.ins().call(rt.arr_next, &[p, pos, out, out_key]);
                    let status = bcx.inst_results(call)[0];
                    let more = bcx.ins().icmp_imm_s(IntCC::Equal, status, 1);
                    let cont = bcx.create_block();
                    let check = bcx.create_block();
                    bcx.ins().brif(more, cont, &[], check, &[]);
                    bcx.switch_to_block(check);
                    // 2 is an element (or key) the subset cannot hold
                    let bad = bcx.ins().icmp_imm_s(IntCC::Equal, status, 2);
                    let done = block_at(&mut blocks, &mut bcx, end as usize);
                    let mut pending = Vec::new();
                    let done = mark_edge(&mut bcx, done, mark_for(i, end as usize), &mut pending);
                    bcx.ins().brif(bad, access_exit, &[], done, &[]);
                    fill_edges(&mut bcx, &rt, ptr_ty, &mut pending);
                    bcx.switch_to_block(cont);
                    if let Some(st) = mark_for(i, next) {
                        let addr = bcx.ins().stack_addr(ptr_ty, st, 0);
                        bcx.ins().call(rt.mark, &[arena, addr]);
                    }
                    let next_pos = bcx.ins().stack_load(ptr_ty, types::I64, st, 0);
                    bcx.def_var(vars[it as usize], next_pos);
                    // a string element is shared, not copied: a body that
                    // rewrites the loop variable stores a new string
                    let v = bcx.ins().stack_load(ptr_ty, types::I64, st, 8);
                    bcx.def_var(vars[val as usize], v);
                    if let Some(k) = key {
                        let kv = bcx.ins().stack_load(ptr_ty, types::I64, st, 16);
                        bcx.def_var(vars[k as usize], kv);
                    }
                }
                Inst::ObjNew { dst } => {
                    let call = bcx.ins().call(rt.obj_new, &[rt.arena]);
                    let p = bcx.inst_results(call)[0];
                    let bad = bcx.ins().icmp_imm_s(IntCC::Equal, p, 0);
                    let ok = bcx.create_block();
                    bcx.ins().brif(bad, access_exit, &[], ok, &[]);
                    bcx.switch_to_block(ok);
                    // the declared property defaults, in slot order
                    for (k, w) in c.defaults.iter().enumerate() {
                        let v = bcx.ins().iconst(types::I64, *w);
                        bcx.ins().store(flags, v, p, (k * 8) as i32);
                    }
                    bcx.def_var(vars[dst as usize], p);
                }
                Inst::ObjGet { obj, slot, dst } => {
                    let p = read(&mut bcx, obj);
                    // a read through null warns in the interpreter
                    let null = bcx.ins().icmp_imm_s(IntCC::Equal, p, 0);
                    let ok = bcx.create_block();
                    bcx.ins().brif(null, access_exit, &[], ok, &[]);
                    bcx.switch_to_block(ok);
                    let v = bcx.ins().load(types::I64, flags, p, (slot * 8) as i32);
                    bcx.def_var(vars[dst as usize], v);
                }
                Inst::ObjSet {
                    obj,
                    slot,
                    val,
                    res,
                } => {
                    let p = read(&mut bcx, obj);
                    let v = read(&mut bcx, val);
                    let null = bcx.ins().icmp_imm_s(IntCC::Equal, p, 0);
                    let ok = bcx.create_block();
                    bcx.ins().brif(null, access_exit, &[], ok, &[]);
                    bcx.switch_to_block(ok);
                    bcx.ins().store(flags, v, p, (slot * 8) as i32);
                    if let Some(r) = res {
                        bcx.def_var(vars[r as usize], v);
                    }
                }
                Inst::ArgvN { index, dst } => {
                    let o = bcx.ins().stack_addr(ptr_ty, out_slot, 0);
                    let k = bcx.ins().iconst(types::I64, index);
                    let call = bcx.ins().call(rt.argv, &[rt.arena, k, o]);
                    let status = bcx.inst_results(call)[0];
                    let bad = bcx.ins().icmp_imm_s(IntCC::NotEqual, status, 0);
                    let ok = bcx.create_block();
                    bcx.ins().brif(bad, access_exit, &[], ok, &[]);
                    bcx.switch_to_block(ok);
                    let v = bcx.ins().stack_load(ptr_ty, types::I64, out_slot, 0);
                    bcx.def_var(vars[dst as usize], v);
                }
                Inst::FetchConst { name, tag, dst } => {
                    let o = bcx.ins().stack_addr(ptr_ty, out_slot, 0);
                    let p = bcx.ins().iconst(ptr_ty, name);
                    let t = bcx.ins().iconst(types::I32, tag as i64);
                    let call = bcx.ins().call(rt.fetch_const, &[rt.vm, rt.arena, p, t, o]);
                    let status = bcx.inst_results(call)[0];
                    let bad = bcx.ins().icmp_imm_s(IntCC::NotEqual, status, 0);
                    let ok = bcx.create_block();
                    bcx.ins().brif(bad, access_exit, &[], ok, &[]);
                    bcx.switch_to_block(ok);
                    let v = bcx.ins().stack_load(ptr_ty, types::I64, out_slot, 0);
                    bcx.def_var(vars[dst as usize], v);
                }
                Inst::BindGlobal { name, tag, dst } => {
                    let o = bcx.ins().stack_addr(ptr_ty, out_slot, 0);
                    let p = bcx.ins().iconst(ptr_ty, name);
                    let t = bcx.ins().iconst(types::I32, tag as i64);
                    let call = bcx.ins().call(rt.bind_global, &[rt.vm, rt.arena, p, t, o]);
                    let status = bcx.inst_results(call)[0];
                    let bad = bcx.ins().icmp_imm_s(IntCC::NotEqual, status, 0);
                    let ok = bcx.create_block();
                    bcx.ins().brif(bad, access_exit, &[], ok, &[]);
                    bcx.switch_to_block(ok);
                    let v = bcx.ins().stack_load(ptr_ty, types::I64, out_slot, 0);
                    bcx.def_var(vars[dst as usize], v);
                }
                Inst::IssetDim {
                    empty,
                    arr,
                    key,
                    dst,
                } => {
                    let a = bcx.use_var(vars[arr as usize]);
                    let k = read(&mut bcx, key);
                    let kt = bcx.ins().iconst(types::I32, tag_at(i, key) as i64);
                    let e = bcx.ins().iconst(types::I32, empty as i64);
                    let o = bcx.ins().stack_addr(ptr_ty, out_slot, 0);
                    let call = bcx.ins().call(rt.isset_dim, &[a, k, kt, e, o]);
                    let status = bcx.inst_results(call)[0];
                    let bad = bcx.ins().icmp_imm_s(IntCC::NotEqual, status, 0);
                    let ok = bcx.create_block();
                    bcx.ins().brif(bad, access_exit, &[], ok, &[]);
                    bcx.switch_to_block(ok);
                    let v = bcx.ins().stack_load(ptr_ty, types::I64, out_slot, 0);
                    if let Some(d) = dst {
                        bcx.def_var(vars[d as usize], v);
                    }
                }
                // zero makes any later read of the slot deopt
                Inst::Unset { slot } => {
                    let zero = bcx.ins().iconst(types::I64, 0);
                    bcx.def_var(vars[slot as usize], zero);
                }
                Inst::Bin { op, a, b, dst } => {
                    let x = read(&mut bcx, a);
                    let z = read(&mut bcx, b);
                    let (ta, tb) = (tag_at(i, a), tag_at(i, b));
                    let raw_a = tag_of_src(i, a);
                    let raw_b = tag_of_src(i, b);
                    // a null-capable scalar is the null word; PHP's loose
                    // comparison of it with null is exactly that word test
                    let nullish_eq = matches!(op, Opcode::IsEqual | Opcode::IsNotEqual)
                        && ((ta == M_NULL && raw_b & M_NULLISH != 0)
                            || (tb == M_NULL && raw_a & M_NULLISH != 0));
                    let v = if nullish_eq {
                        let w = if ta == M_NULL { z } else { x };
                        let zero = bcx.ins().icmp_imm_s(IntCC::Equal, w, 0);
                        let eq = bcx.ins().uextend(types::I64, zero);
                        if op == Opcode::IsNotEqual {
                            let one = bcx.ins().iconst(types::I64, 1);
                            bcx.ins().bxor(eq, one)
                        } else {
                            eq
                        }
                    } else if let Some(s) = c.reuse[i] {
                        // the concatenation builds into the string the target
                        // slot already holds, when that one is the slot's own
                        let old = bcx.use_var(vars[s as usize]);
                        let (ta, tb) = (
                            value_tag(&mut bcx, &kinds, i, a, tag_at),
                            value_tag(&mut bcx, &kinds, i, b, tag_at),
                        );
                        let call = bcx
                            .ins()
                            .call(rt.concat_into, &[rt.vm, rt.arena, old, x, ta, z, tb]);
                        let w = bcx.inst_results(call)[0];
                        let bad = bcx.ins().icmp_imm_s(IntCC::Equal, w, 0);
                        let ok = bcx.create_block();
                        bcx.ins().brif(bad, arithmetic_exit, &[], ok, &[]);
                        bcx.switch_to_block(ok);
                        w
                    } else if bin_result(op, ta, tb, c.num) == M_NUM && dst.is_some() {
                        // the kind of an int quotient is only known at run time
                        let d = dst.unwrap();
                        let (w, k) = num_div(&mut bcx, &rt, arithmetic_exit, ptr_ty, x, z);
                        bcx.def_var(kinds[d as usize], k);
                        w
                    } else {
                        binop(&mut bcx, arithmetic_exit, &rt, op, x, z, ta, tb)
                    };
                    if let Some(d) = dst {
                        bcx.def_var(vars[d as usize], v);
                    }
                }
                Inst::Un { op, a, dst } => {
                    let x = read(&mut bcx, a);
                    let v = if op == Opcode::BwNot {
                        bcx.ins().bnot(x)
                    } else {
                        let t = truthy(&mut bcx, conversion_exit, &rt, x, tag_at(i, a));
                        if op == Opcode::BoolNot {
                            let one = bcx.ins().iconst(types::I64, 1);
                            bcx.ins().bxor(t, one)
                        } else {
                            t
                        }
                    };
                    if let Some(d) = dst {
                        bcx.def_var(vars[d as usize], v);
                    }
                }
                Inst::Inc {
                    dec,
                    post,
                    slot,
                    res,
                } => {
                    let old = bcx.use_var(vars[slot as usize]);
                    if mask_at(i, slot) == M_BOOL {
                        // ++/-- leaves booleans untouched
                        if let Some(r) = res {
                            bcx.def_var(vars[r as usize], old);
                        }
                    } else if mask_at(i, slot) == M_FLOAT {
                        let f = to_f64(&mut bcx, old, M_FLOAT);
                        let one = bcx.ins().f64const(1.0);
                        let f = if dec {
                            bcx.ins().fsub(f, one)
                        } else {
                            bcx.ins().fadd(f, one)
                        };
                        let new = from_f64(&mut bcx, f);
                        bcx.def_var(vars[slot as usize], new);
                        if let Some(r) = res {
                            bcx.def_var(vars[r as usize], if post { old } else { new });
                        }
                    } else {
                        let one = bcx.ins().iconst(types::I64, 1);
                        let (new, of) = if dec {
                            bcx.ins().ssub_overflow(old, one)
                        } else {
                            bcx.ins().sadd_overflow(old, one)
                        };
                        let cont = bcx.create_block();
                        bcx.ins().brif(of, arithmetic_exit, &[], cont, &[]);
                        bcx.switch_to_block(cont);
                        bcx.def_var(vars[slot as usize], new);
                        if let Some(r) = res {
                            bcx.def_var(vars[r as usize], if post { old } else { new });
                        }
                    }
                }
                Inst::Cast { kind, a, dst } => {
                    let x = read(&mut bcx, a);
                    let t = tag_at(i, a);
                    let v = match kind {
                        1 => truthy(&mut bcx, conversion_exit, &rt, x, t),
                        2 if t == M_FLOAT => {
                            let f = bcx.ins().bitcast(types::F64, flags, x);
                            float_to_int(&mut bcx, conversion_exit, &rt, ptr_ty, f)
                        }
                        3 if t == M_INT || t == M_BOOL => {
                            let f = to_f64(&mut bcx, x, t);
                            bcx.ins().bitcast(types::I64, flags, f)
                        }
                        4 if t == M_STR => x,
                        4 => {
                            let tg = bcx.ins().iconst(types::I32, t as i64);
                            // the slot's own string takes the text in place
                            let call = match c.reuse[i] {
                                Some(s) => {
                                    let old = bcx.use_var(vars[s as usize]);
                                    bcx.ins().call(rt.text_into, &[rt.arena, old, x, tg])
                                }
                                None => bcx.ins().call(rt.rope, &[rt.vm, rt.arena, x, tg]),
                            };
                            let p = bcx.inst_results(call)[0];
                            let bad = bcx.ins().icmp_imm_s(IntCC::Equal, p, 0);
                            let ok = bcx.create_block();
                            bcx.ins().brif(bad, conversion_exit, &[], ok, &[]);
                            bcx.switch_to_block(ok);
                            p
                        }
                        _ => x,
                    };
                    if let Some(d) = dst {
                        bcx.def_var(vars[d as usize], v);
                    }
                }
                Inst::Jmp { target } => {
                    let t = block_at(&mut blocks, &mut bcx, target as usize);
                    if let Some(st) = mark_for(i, target as usize) {
                        let addr = bcx.ins().stack_addr(ptr_ty, st, 0);
                        bcx.ins().call(rt.mark, &[arena, addr]);
                    }
                    bcx.ins().jump(t, &[]);
                    terminated = true;
                }
                Inst::JmpIf { nz, a, target } => {
                    let v = read(&mut bcx, a);
                    let v = truthy(&mut bcx, conversion_exit, &rt, v, tag_at(i, a));
                    let cc = if nz { IntCC::NotEqual } else { IntCC::Equal };
                    let t = bcx.ins().icmp_imm_s(cc, v, 0);
                    let taken = block_at(&mut blocks, &mut bcx, target as usize);
                    let fall = if next < n {
                        block_at(&mut blocks, &mut bcx, next)
                    } else {
                        deopt
                    };
                    let mut pending = Vec::new();
                    let taken =
                        mark_edge(&mut bcx, taken, mark_for(i, target as usize), &mut pending);
                    let fall = mark_edge(&mut bcx, fall, mark_for(i, next), &mut pending);
                    bcx.ins().brif(t, taken, &[], fall, &[]);
                    fill_edges(&mut bcx, &rt, ptr_ty, &mut pending);
                    terminated = true;
                }
                Inst::JmpEx { nz, a, target, res } => {
                    let v = read(&mut bcx, a);
                    let v = truthy(&mut bcx, conversion_exit, &rt, v, tag_at(i, a));
                    if let Some(r) = res {
                        bcx.def_var(vars[r as usize], v);
                    }
                    let cc = if nz { IntCC::NotEqual } else { IntCC::Equal };
                    let t = bcx.ins().icmp_imm_s(cc, v, 0);
                    let taken = block_at(&mut blocks, &mut bcx, target as usize);
                    let fall = if next < n {
                        block_at(&mut blocks, &mut bcx, next)
                    } else {
                        deopt
                    };
                    let mut pending = Vec::new();
                    let taken =
                        mark_edge(&mut bcx, taken, mark_for(i, target as usize), &mut pending);
                    let fall = mark_edge(&mut bcx, fall, mark_for(i, next), &mut pending);
                    bcx.ins().brif(t, taken, &[], fall, &[]);
                    fill_edges(&mut bcx, &rt, ptr_ty, &mut pending);
                    terminated = true;
                }
                Inst::JmpSet { a, target, res } => {
                    let v = read(&mut bcx, a);
                    let c = truthy(&mut bcx, conversion_exit, &rt, v, tag_at(i, a));
                    let t = bcx.ins().icmp_imm_s(IntCC::NotEqual, c, 0);
                    let then_block = bcx.create_block();
                    let fall = if next < n {
                        block_at(&mut blocks, &mut bcx, next)
                    } else {
                        deopt
                    };
                    let mut pending = Vec::new();
                    let fall = mark_edge(&mut bcx, fall, mark_for(i, next), &mut pending);
                    bcx.ins().brif(t, then_block, &[], fall, &[]);
                    fill_edges(&mut bcx, &rt, ptr_ty, &mut pending);
                    bcx.switch_to_block(then_block);
                    if let Some(r) = res {
                        let w = copy_val(&mut bcx, &rt, v, tag_at(i, a));
                        bcx.def_var(vars[r as usize], w);
                    }
                    let to = block_at(&mut blocks, &mut bcx, target as usize);
                    if let Some(st) = mark_for(i, target as usize) {
                        let addr = bcx.ins().stack_addr(ptr_ty, st, 0);
                        bcx.ins().call(rt.mark, &[arena, addr]);
                    }
                    bcx.ins().jump(to, &[]);
                    terminated = true;
                }
                Inst::Coalesce { a, target, res } => {
                    // the operand is never null in the compiled subset
                    let v = read(&mut bcx, a);
                    if let Some(r) = res {
                        let w = copy_val(&mut bcx, &rt, v, tag_at(i, a));
                        bcx.def_var(vars[r as usize], w);
                    }
                    let to = block_at(&mut blocks, &mut bcx, target as usize);
                    if let Some(st) = mark_for(i, target as usize) {
                        let addr = bcx.ins().stack_addr(ptr_ty, st, 0);
                        bcx.ins().call(rt.mark, &[arena, addr]);
                    }
                    bcx.ins().jump(to, &[]);
                    terminated = true;
                }
                Inst::Return { src } => {
                    let (status, value) = match src {
                        None => (ST_NULL, None),
                        Some(s) => {
                            let tag = match s {
                                Src::Const(_, t) => t,
                                Src::Slot(k) => mask_at(i, k),
                            };
                            let status = match tag {
                                M_BOOL => ST_BOOL,
                                M_FLOAT => ST_FLOAT,
                                M_STR => ST_STR,
                                M_NULL => ST_NULL,
                                M_ARR | M_ARR_STR | M_ARR_ANY => ST_ARR,
                                _ => ST_INT,
                            };
                            (status, Some(s))
                        }
                    };
                    if let Some(s) = value {
                        let v = read(&mut bcx, s);
                        let v = copy_val(&mut bcx, &rt, v, tag_at(i, s));
                        bcx.ins().store(flags, v, out_ptr, 0);
                    }
                    let r = bcx.ins().iconst(types::I32, status as i64);
                    bcx.ins().return_(&[r]);
                    terminated = true;
                }
                Inst::Send { argno, src, buf } => {
                    let v = read(&mut bcx, src);
                    let v = copy_val(&mut bcx, &rt, v, tag_at(i, src));
                    let base = args_bases[buf as usize];
                    bcx.ins().store(flags, v, base, ((argno - 1) * 8) as i32);
                }
                Inst::SendThis { src, buf } => {
                    let v = read(&mut bcx, src);
                    // calling a method on null throws before the body runs
                    let null = bcx.ins().icmp_imm_s(IntCC::Equal, v, 0);
                    let ok = bcx.create_block();
                    bcx.ins().brif(null, callee_exit, &[], ok, &[]);
                    bcx.switch_to_block(ok);
                    let base = args_bases[buf as usize];
                    bcx.ins().store(flags, v, base, ((MAX_ARGS - 1) * 8) as i32);
                }
                Inst::Call { dst, callee, buf } => {
                    let args_base = args_bases[buf as usize];
                    // a compiled call never returns to the dispatch loop, so
                    // it polls here as well as at a loop back edge
                    poll_call(&mut bcx, safepoint_exit, counter, safep, vm_ptr, arena);
                    let o = bcx.ins().stack_addr(ptr_ty, out_slot, 0);
                    let deeper = bcx.ins().iadd_imm_s(depth, 1);
                    let call = match callee {
                        None => bcx.ins().call(
                            self_ref,
                            &[args_base, o, deeper, vm_ptr, counter, callees, arena],
                        ),
                        Some(k) => {
                            // a table entry is 16 bytes: entry, then the
                            // callee's own table
                            let at = bcx.ins().iadd_imm_s(callees, k as i64 * 16);
                            let target = bcx.ins().load(ptr_ty, flags, at, 0);
                            let table = bcx.ins().load(ptr_ty, flags, at, 8);
                            // unresolved sites keep the EMPTY entry
                            let empty = bcx.ins().icmp_imm_u(
                                IntCC::UnsignedLessThanOrEqual,
                                target,
                                INELIGIBLE as i64,
                            );
                            let ok = bcx.create_block();
                            bcx.ins().brif(empty, callee_exit, &[], ok, &[]);
                            bcx.switch_to_block(ok);
                            bcx.ins().call_indirect(
                                call_sig,
                                target,
                                &[args_base, o, deeper, vm_ptr, counter, table, arena],
                            )
                        }
                    };
                    let status = bcx.inst_results(call)[0];
                    let bad = bcx.ins().icmp_imm_u(
                        IntCC::UnsignedGreaterThanOrEqual,
                        status,
                        ST_DEOPT as i64,
                    );
                    let cont = bcx.create_block();
                    bcx.ins().brif(bad, propagate, &[status.into()], cont, &[]);
                    bcx.switch_to_block(cont);
                    if let Some(d) = dst {
                        let v = bcx.ins().stack_load(ptr_ty, types::I64, out_slot, 0);
                        bcx.def_var(vars[d as usize], v);
                    }
                }
                Inst::Intrinsic { id, args, dst } => {
                    // no frame and no dispatch: one helper call per pure
                    // internal op. The arguments are re-read here rather than
                    // taken from the call's SEND buffer, so the dedicated
                    // COUNT opcode (which has no SENDs) lowers the same way.
                    // A deopt is replayed from the call's start, which is
                    // sound because intrinsics are pure.
                    let base = bcx.ins().stack_addr(ptr_ty, pair_slot, 0);
                    for (n, a) in args.iter().enumerate() {
                        let Some(s) = *a else { continue };
                        // the helpers only read their arguments, so an array
                        // is not copied into the arena here
                        let v = read(&mut bcx, s);
                        bcx.ins().store(flags, v, base, (n * 8) as i32);
                    }
                    let idv = bcx.ins().iconst(types::I32, id.id());
                    let o = bcx.ins().stack_addr(ptr_ty, out_slot, 0);
                    let call = bcx
                        .ins()
                        .call(rt.intrinsic, &[rt.vm, rt.arena, idv, base, o]);
                    let status = bcx.inst_results(call)[0];
                    let bad = bcx.ins().icmp_imm_s(IntCC::NotEqual, status, 0);
                    let ok = bcx.create_block();
                    bcx.ins().brif(bad, arithmetic_exit, &[], ok, &[]);
                    bcx.switch_to_block(ok);
                    if let Some(d) = dst {
                        let v = bcx.ins().stack_load(ptr_ty, types::I64, out_slot, 0);
                        bcx.def_var(vars[d as usize], v);
                    }
                }
            }
            if !terminated {
                if next < n {
                    let t = block_at(&mut blocks, &mut bcx, next);
                    if let Some(st) = mark_for(i, next) {
                        let addr = bcx.ins().stack_addr(ptr_ty, st, 0);
                        bcx.ins().call(rt.mark, &[arena, addr]);
                    }
                    bcx.ins().jump(t, &[]);
                } else {
                    // falling off the end returns null, as in the interpreter
                    bcx.ins().jump(deopt, &[]);
                }
            }
            i = next;
        }

        for (exit, reason) in exits.into_iter().zip(DEOPT_CODES) {
            bcx.switch_to_block(exit);
            bcx.set_cold_block(exit);
            let reason = bcx.ins().iconst(types::I32, reason as i64);
            bcx.ins().return_(&[reason]);
        }
        bcx.switch_to_block(propagate);
        bcx.set_cold_block(propagate);
        let reason = bcx.block_params(propagate)[0];
        bcx.ins().return_(&[reason]);

        bcx.seal_all_blocks();
        bcx.finalize(module.target_config());
    }

    module.define_function(fid, ctx).ok()?;
    module.finalize_definitions().ok()?;
    Some(module.get_finalized_function(fid) as usize)
}

/// A branch target for an edge that enters a rewindable loop: the edge gets
/// its own block so it can record the loop's arena mark before jumping.
fn mark_edge(
    bcx: &mut FunctionBuilder,
    target: Block,
    slot: Option<StackSlot>,
    pending: &mut Vec<(Block, Block, StackSlot)>,
) -> Block {
    match slot {
        None => target,
        Some(st) => {
            let e = bcx.create_block();
            pending.push((e, target, st));
            e
        }
    }
}

/// Emit the mark calls of the edge blocks [`mark_edge`] created.
fn fill_edges(
    bcx: &mut FunctionBuilder,
    rt: &Rt,
    ptr_ty: Type,
    pending: &mut Vec<(Block, Block, StackSlot)>,
) {
    for (e, target, st) in pending.drain(..) {
        bcx.switch_to_block(e);
        let addr = bcx.ins().stack_addr(ptr_ty, st, 0);
        bcx.ins().call(rt.mark, &[rt.arena, addr]);
        bcx.ins().jump(target, &[]);
    }
}

/// Poll the interpreter safepoint every `POLL_INTERVAL` calls or loop
/// iterations, and deoptimise when it reports a pending signal or deadline.
fn poll_point(
    bcx: &mut FunctionBuilder,
    deopt: Block,
    poll: Variable,
    safep: cranelift::codegen::ir::FuncRef,
    vm_ptr: Value,
    arena: Value,
) {
    let left = bcx.use_var(poll);
    let left = bcx.ins().iadd_imm_s(left, -1);
    bcx.def_var(poll, left);
    let due = bcx.ins().icmp_imm_s(IntCC::Equal, left, 0);
    let check = bcx.create_block();
    let body = bcx.create_block();
    bcx.ins().brif(due, check, &[], body, &[]);
    bcx.switch_to_block(check);
    let interval = bcx
        .ins()
        .iconst(types::I64, crate::timer::POLL_INTERVAL as i64);
    bcx.def_var(poll, interval);
    let call = bcx.ins().call(safep, &[vm_ptr, arena]);
    let hit = bcx.inst_results(call)[0];
    let hit = bcx.ins().icmp_imm_s(IntCC::NotEqual, hit, 0);
    bcx.ins().brif(hit, deopt, &[], body, &[]);
    bcx.switch_to_block(body);
}

/// The call-site poll: the counter lives in the caller's stack frame and a
/// compiled recursion passes its address down, so a deep recursion keeps
/// counting (`depth` cannot serve - it only grows past the poll interval for
/// a recursion deeper than the native cap). Loops keep the counter in a
/// register instead: their iterations are the hot path.
fn poll_call(
    bcx: &mut FunctionBuilder,
    deopt: Block,
    counter: Value,
    safep: cranelift::codegen::ir::FuncRef,
    vm_ptr: Value,
    arena: Value,
) {
    let flags = MemFlagsData::new();
    let left = bcx.ins().load(types::I32, flags, counter, 0);
    let left = bcx.ins().iadd_imm_s(left, -1);
    bcx.ins().store(flags, left, counter, 0);
    let due = bcx.ins().icmp_imm_s(IntCC::Equal, left, 0);
    let check = bcx.create_block();
    let body = bcx.create_block();
    bcx.ins().brif(due, check, &[], body, &[]);
    bcx.switch_to_block(check);
    let reset = bcx
        .ins()
        .iconst(types::I32, crate::timer::POLL_INTERVAL as i64);
    bcx.ins().store(flags, reset, counter, 0);
    let call = bcx.ins().call(safep, &[vm_ptr, arena]);
    let hit = bcx.inst_results(call)[0];
    let hit = bcx.ins().icmp_imm_s(IntCC::NotEqual, hit, 0);
    bcx.ins().brif(hit, deopt, &[], body, &[]);
    bcx.switch_to_block(body);
}

/// The operand as an f64; a float slot holds the double's bits.
fn to_f64(bcx: &mut FunctionBuilder, v: Value, tag: u16) -> Value {
    if tag == M_FLOAT {
        bcx.ins().bitcast(types::F64, MemFlagsData::new(), v)
    } else {
        bcx.ins().fcvt_from_sint(types::F64, v)
    }
}

fn from_f64(bcx: &mut FunctionBuilder, v: Value) -> Value {
    bcx.ins().bitcast(types::I64, MemFlagsData::new(), v)
}

/// `(int) $f`, deoptimising when PHP's conversion leaves the int range (or
/// meets a NaN) so the interpreter produces the value and any warning.
fn float_to_int(bcx: &mut FunctionBuilder, deopt: Block, rt: &Rt, ptr_ty: Type, f: Value) -> Value {
    let out = bcx.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
    let o = bcx.ins().stack_addr(ptr_ty, out, 0);
    let call = bcx.ins().call(rt.dtoi, &[f, o]);
    let bad = bcx.inst_results(call)[0];
    let bad = bcx.ins().icmp_imm_s(IntCC::NotEqual, bad, 0);
    let ok = bcx.create_block();
    bcx.ins().brif(bad, deopt, &[], ok, &[]);
    bcx.switch_to_block(ok);
    bcx.ins().stack_load(ptr_ty, types::I64, out, 0)
}

/// `int / int` with its result kind: the value word and the tag word
/// `M_INT`/`M_FLOAT` PHP gives the quotient. A zero divisor deopts, because
/// the interpreter is the one that throws.
fn num_div(
    bcx: &mut FunctionBuilder,
    rt: &Rt,
    deopt: Block,
    ptr_ty: Type,
    a: Value,
    b: Value,
) -> (Value, Value) {
    let out = bcx.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
    let o = bcx.ins().stack_addr(ptr_ty, out, 0);
    let call = bcx.ins().call(rt.num_div, &[a, b, o]);
    let bad = bcx.inst_results(call)[0];
    let bad = bcx.ins().icmp_imm_s(IntCC::NotEqual, bad, 0);
    let ok = bcx.create_block();
    bcx.ins().brif(bad, deopt, &[], ok, &[]);
    bcx.switch_to_block(ok);
    let w = bcx.ins().stack_load(ptr_ty, types::I64, out, 0);
    let k = bcx.ins().stack_load(ptr_ty, types::I32, out, 8);
    (w, k)
}

/// The operand's truthiness as a 0/1 word. Casting a NaN to bool warns in
/// PHP, which native code cannot do, so it deoptimises instead.
fn truthy(bcx: &mut FunctionBuilder, deopt: Block, rt: &Rt, v: Value, tag: u16) -> Value {
    if tag == M_NULL {
        return bcx.ins().iconst(types::I64, 0);
    }
    if tag == M_STR {
        let call = bcx.ins().call(rt.truthy, &[v]);
        let t = bcx.inst_results(call)[0];
        return bcx.ins().uextend(types::I64, t);
    }
    if tag == M_FLOAT {
        let f = to_f64(bcx, v, M_FLOAT);
        let nan = bcx.ins().fcmp(FloatCC::Unordered, f, f);
        let cont = bcx.create_block();
        bcx.ins().brif(nan, deopt, &[], cont, &[]);
        bcx.switch_to_block(cont);
        let zero = bcx.ins().f64const(0.0);
        let t = bcx.ins().fcmp(FloatCC::NotEqual, f, zero);
        return bcx.ins().uextend(types::I64, t);
    }
    let t = bcx.ins().icmp_imm_s(IntCC::NotEqual, v, 0);
    bcx.ins().uextend(types::I64, t)
}

/// PHP compares a bool against anything by casting the other side to bool, so
/// a comparison with a bool operand compares truthiness (the tags are single,
/// as `run` requires).
fn as_bools(
    bcx: &mut FunctionBuilder,
    deopt: Block,
    rt: &Rt,
    a: Value,
    b: Value,
    ta: u16,
    tb: u16,
) -> (Value, Value) {
    if ta != M_BOOL && tb != M_BOOL {
        return (a, b);
    }
    (truthy(bcx, deopt, rt, a, ta), truthy(bcx, deopt, rt, b, tb))
}

/// `$a[$k] = $v`, or `$a[] = $v` when the key is absent. `vtag` says whether
/// the word is an int or a string pointer.
fn arr_set(
    bcx: &mut FunctionBuilder,
    rt: &Rt,
    p: Value,
    key: Option<(Value, u16)>,
    v: Value,
    vtag: u16,
) {
    // the key tag doubles as "is there a key" (0 is an append)
    let (has, k) = match key {
        Some((k, t)) => (bcx.ins().iconst(types::I32, t as i64), k),
        None => (
            bcx.ins().iconst(types::I32, 0),
            bcx.ins().iconst(types::I64, 0),
        ),
    };
    let vt = bcx.ins().iconst(types::I32, vtag as i64);
    bcx.ins().call(rt.arr_set, &[rt.arena, p, has, k, v, vt]);
}

/// The array a store addresses. A slot that may still be unset becomes a fresh
/// empty array here, which is PHP's auto-vivification; slots are zeroed on
/// entry, so an unset slot is the word 0.
fn container(bcx: &mut FunctionBuilder, rt: &Rt, vars: &[Variable], arr: u32, tag: u16) -> Value {
    let p = bcx.use_var(vars[arr as usize]);
    if tag & M_UNDEF == 0 {
        return p;
    }
    let fresh = bcx.create_block();
    let done = bcx.create_block();
    let unset = bcx.ins().icmp_imm_s(IntCC::Equal, p, 0);
    bcx.ins().brif(unset, fresh, &[], done, &[]);
    bcx.switch_to_block(fresh);
    let call = bcx.ins().call(rt.arr_new, &[rt.arena]);
    let empty = bcx.inst_results(call)[0];
    bcx.def_var(vars[arr as usize], empty);
    bcx.ins().jump(done, &[]);
    bcx.switch_to_block(done);
    bcx.use_var(vars[arr as usize])
}

/// `$s[$k]` on a string: a one-byte string. A negative or out-of-range
/// offset deoptimises so the interpreter prints the uninitialized-offset
/// warning and returns the empty string.
unsafe extern "C" fn rt_str_get(arena: *mut Arena, p: *const ZStr, key: i64, out: *mut i64) -> i32 {
    let s = unsafe { &*p };
    if key < 0 || key as usize >= s.len() {
        return 1;
    }
    let b = s.as_bytes()[key as usize];
    let z = unsafe { &mut *arena }.alloc(ZStr::new(vec![b]));
    unsafe { *out = z as *const ZStr as i64 };
    0
}

/// `$s[$k]`: a one-byte string, or a deopt to replay the warning for an
/// out-of-range offset.
fn str_get(bcx: &mut FunctionBuilder, rt: &Rt, deopt: Block, p: Value, k: Value) -> Value {
    let ptr_ty = bcx.func.dfg.value_type(p);
    let out = bcx.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
    let o = bcx.ins().stack_addr(ptr_ty, out, 0);
    let call = bcx.ins().call(rt.str_get, &[rt.arena, p, k, o]);
    let status = bcx.inst_results(call)[0];
    let miss = bcx.ins().icmp_imm_s(IntCC::NotEqual, status, 0);
    let ok = bcx.create_block();
    bcx.ins().brif(miss, deopt, &[], ok, &[]);
    bcx.switch_to_block(ok);
    bcx.ins().stack_load(ptr_ty, types::I64, out, 0)
}

/// A positional read. A missing key deoptimises so the interpreter replays the
/// read and its warning.
fn arr_get(
    bcx: &mut FunctionBuilder,
    rt: &Rt,
    deopt: Block,
    p: Value,
    k: Value,
    ktag: u16,
) -> Value {
    let ptr_ty = bcx.func.dfg.value_type(p);
    let out = bcx.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
    let o = bcx.ins().stack_addr(ptr_ty, out, 0);
    let kt = bcx.ins().iconst(types::I32, ktag as i64);
    let call = bcx.ins().call(rt.arr_get, &[p, k, kt, o]);
    let status = bcx.inst_results(call)[0];
    let miss = bcx.ins().icmp_imm_s(IntCC::NotEqual, status, 0);
    let ok = bcx.create_block();
    bcx.ins().brif(miss, deopt, &[], ok, &[]);
    bcx.switch_to_block(ok);
    bcx.ins().stack_load(ptr_ty, types::I64, out, 0)
}

/// A slot's own reference to an array value, so writing into one slot is not
/// seen through another. Strings need no copy: nothing in compiled code
/// mutates one in place, so two slots may share the same `ZStr`. Scalars copy
/// by value.
fn copy_val(bcx: &mut FunctionBuilder, rt: &Rt, v: Value, tag: u16) -> Value {
    match tag {
        M_ARR | M_ARR_STR | M_ARR_ANY => {
            let call = bcx.ins().call(rt.arr_copy, &[rt.arena, v]);
            bcx.inst_results(call)[0]
        }
        _ => v,
    }
}

/// The tag word for an operand that a helper takes at run time: an `M_NUM`
/// slot's companion kind, or the static tag the analysis gave the operand.
fn value_tag(
    bcx: &mut FunctionBuilder,
    kinds: &[Variable],
    i: usize,
    s: Src,
    tag_at: impl Fn(usize, Src) -> u16,
) -> Value {
    match s.slot() {
        Some(k) if tag_at(i, s) == M_NUM => bcx.use_var(kinds[k as usize]),
        _ => bcx.ins().iconst(types::I32, tag_at(i, s) as i64),
    }
}

/// `slot .= rhs`, appending in place when this slot owns the only reference.
fn str_append(
    bcx: &mut FunctionBuilder,
    rt: &Rt,
    deopt: Block,
    p: Value,
    b: Value,
    t: Value,
    grow: bool,
) -> Value {
    let f = if grow { rt.append_grow } else { rt.append };
    let call = bcx.ins().call(f, &[rt.vm, rt.arena, p, b, t]);
    let v = bcx.inst_results(call)[0];
    let fail = bcx.ins().icmp_imm_s(IntCC::Equal, v, 0);
    let ok = bcx.create_block();
    bcx.ins().brif(fail, deopt, &[], ok, &[]);
    bcx.switch_to_block(ok);
    v
}

/// `zend_compare` on two scalar words, as the interpreter would.
fn cmp_scalars(bcx: &mut FunctionBuilder, rt: &Rt, a: Value, ta: u16, b: Value, tb: u16) -> Value {
    let x = bcx.ins().iconst(types::I32, ta as i64);
    let y = bcx.ins().iconst(types::I32, tb as i64);
    let call = bcx.ins().call(rt.compare, &[rt.vm, a, x, b, y]);
    bcx.inst_results(call)[0]
}

/// Emit `res`, continuing in a new block, and deoptimise when `of` is set.
fn checked(bcx: &mut FunctionBuilder, deopt: Block, res: Value, of: Value) -> Value {
    let cont = bcx.create_block();
    bcx.ins().brif(of, deopt, &[], cont, &[]);
    bcx.switch_to_block(cont);
    res
}

/// An integer/boolean binary op. `ta`/`tb` are the operands' static tags,
/// which only `===`/`!==` look at. Division, modulo, shifts and overflow jump
/// to `deopt`, where the interpreter produces the float/exception PHP would.
fn binop(
    bcx: &mut FunctionBuilder,
    deopt: Block,
    rt: &Rt,
    op: Opcode,
    a: Value,
    b: Value,
    ta: u16,
    tb: u16,
) -> Value {
    match op {
        Opcode::Add | Opcode::Sub | Opcode::Mul => {
            if ta == M_FLOAT || tb == M_FLOAT {
                let x = to_f64(bcx, a, ta);
                let y = to_f64(bcx, b, tb);
                let r = match op {
                    Opcode::Add => bcx.ins().fadd(x, y),
                    Opcode::Sub => bcx.ins().fsub(x, y),
                    _ => bcx.ins().fmul(x, y),
                };
                return from_f64(bcx, r);
            }
            let (res, of) = match op {
                Opcode::Add => bcx.ins().sadd_overflow(a, b),
                Opcode::Sub => bcx.ins().ssub_overflow(a, b),
                _ => bcx.ins().smul_overflow(a, b),
            };
            checked(bcx, deopt, res, of)
        }
        Opcode::Div => {
            if ta == M_FLOAT || tb == M_FLOAT {
                // PHP 8 throws on a zero divisor, float or not
                let x = to_f64(bcx, a, ta);
                let y = to_f64(bcx, b, tb);
                let z = bcx.ins().f64const(0.0);
                let zero = bcx.ins().fcmp(FloatCC::Equal, y, z);
                let c = bcx.create_block();
                bcx.ins().brif(zero, deopt, &[], c, &[]);
                bcx.switch_to_block(c);
                let q = bcx.ins().fdiv(x, y);
                return from_f64(bcx, q);
            }
            let zero = bcx.ins().icmp_imm_s(IntCC::Equal, b, 0);
            let c1 = bcx.create_block();
            bcx.ins().brif(zero, deopt, &[], c1, &[]);
            bcx.switch_to_block(c1);
            // INT_MIN / -1 is a float in PHP and traps in hardware
            let amin = bcx.ins().icmp_imm_s(IntCC::Equal, a, i64::MIN);
            let m1 = bcx.ins().icmp_imm_s(IntCC::Equal, b, -1);
            let both = bcx.ins().band(amin, m1);
            let c2 = bcx.create_block();
            bcx.ins().brif(both, deopt, &[], c2, &[]);
            bcx.switch_to_block(c2);
            let r = bcx.ins().srem(a, b);
            let inexact = bcx.ins().icmp_imm_s(IntCC::NotEqual, r, 0);
            let c3 = bcx.create_block();
            bcx.ins().brif(inexact, deopt, &[], c3, &[]);
            bcx.switch_to_block(c3);
            bcx.ins().sdiv(a, b)
        }
        Opcode::Mod => {
            let zero = bcx.ins().icmp_imm_s(IntCC::Equal, b, 0);
            let c1 = bcx.create_block();
            bcx.ins().brif(zero, deopt, &[], c1, &[]);
            bcx.switch_to_block(c1);
            // `x % -1` is 0, and srem would trap for INT_MIN
            let m1 = bcx.ins().icmp_imm_s(IntCC::Equal, b, -1);
            let neg = bcx.create_block();
            let pos = bcx.create_block();
            let join = bcx.create_block();
            let jp = bcx.append_block_param(join, types::I64);
            bcx.ins().brif(m1, neg, &[], pos, &[]);
            bcx.switch_to_block(neg);
            let zero = bcx.ins().iconst(types::I64, 0);
            bcx.ins().jump(join, &[zero.into()]);
            bcx.switch_to_block(pos);
            let r = bcx.ins().srem(a, b);
            bcx.ins().jump(join, &[r.into()]);
            bcx.switch_to_block(join);
            jp
        }
        Opcode::Sl | Opcode::Sr => {
            let neg = bcx.ins().icmp_imm_s(IntCC::SignedLessThan, b, 0);
            let c1 = bcx.create_block();
            bcx.ins().brif(neg, deopt, &[], c1, &[]);
            bcx.switch_to_block(c1);
            let big = bcx
                .ins()
                .icmp_imm_u(IntCC::UnsignedGreaterThanOrEqual, b, 64);
            // ishl/sshr mask the count, so both are defined for any b
            let (shifted, wide) = if op == Opcode::Sl {
                let z = bcx.ins().iconst(types::I64, 0);
                (bcx.ins().ishl(a, b), z)
            } else {
                // PHP fills with the sign bit: all ones or all zeros
                let c63 = bcx.ins().iconst(types::I64, 63);
                (bcx.ins().sshr(a, b), bcx.ins().sshr(a, c63))
            };
            bcx.ins().select(big, wide, shifted)
        }
        Opcode::BwOr | Opcode::BwAnd | Opcode::BwXor => match op {
            Opcode::BwOr => bcx.ins().bor(a, b),
            Opcode::BwAnd => bcx.ins().band(a, b),
            _ => bcx.ins().bxor(a, b),
        },
        Opcode::Concat => {
            let x = bcx.ins().iconst(types::I32, ta as i64);
            let y = bcx.ins().iconst(types::I32, tb as i64);
            let call = bcx.ins().call(rt.concat, &[rt.vm, rt.arena, a, x, b, y]);
            let s = bcx.inst_results(call)[0];
            // a null answer means "replay this in the interpreter", so that
            // any conversion warning is the interpreter's to print
            let fail = bcx.ins().icmp_imm_s(IntCC::Equal, s, 0);
            let ok = bcx.create_block();
            bcx.ins().brif(fail, deopt, &[], ok, &[]);
            bcx.switch_to_block(ok);
            s
        }
        Opcode::BoolXor => {
            let x = truthy(bcx, deopt, rt, a, ta);
            let y = truthy(bcx, deopt, rt, b, tb);
            bcx.ins().bxor(x, y)
        }
        Opcode::IsEqual | Opcode::IsNotEqual | Opcode::Case => {
            let t = if ta == M_NULL || tb == M_NULL {
                let c = cmp_scalars(bcx, rt, a, ta, b, tb);
                let cc = if op == Opcode::IsNotEqual {
                    IntCC::NotEqual
                } else {
                    IntCC::Equal
                };
                bcx.ins().icmp_imm_s(cc, c, 0)
            } else if ta == M_BOOL || tb == M_BOOL {
                let (a, b) = as_bools(bcx, deopt, rt, a, b, ta, tb);
                let cc = if op == Opcode::IsNotEqual {
                    IntCC::NotEqual
                } else {
                    IntCC::Equal
                };
                bcx.ins().icmp(cc, a, b)
            } else if ta == M_STR || tb == M_STR {
                let c = cmp_scalars(bcx, rt, a, ta, b, tb);
                let cc = if op == Opcode::IsNotEqual {
                    IntCC::NotEqual
                } else {
                    IntCC::Equal
                };
                bcx.ins().icmp_imm_s(cc, c, 0)
            } else if ta == M_FLOAT || tb == M_FLOAT {
                let x = to_f64(bcx, a, ta);
                let y = to_f64(bcx, b, tb);
                // `!=` is true for a NaN, as `compare` is never 0 there
                let cc = if op == Opcode::IsNotEqual {
                    FloatCC::NotEqual
                } else {
                    FloatCC::Equal
                };
                bcx.ins().fcmp(cc, x, y)
            } else {
                let cc = if op == Opcode::IsNotEqual {
                    IntCC::NotEqual
                } else {
                    IntCC::Equal
                };
                bcx.ins().icmp(cc, a, b)
            };
            bcx.ins().uextend(types::I64, t)
        }
        Opcode::IsIdentical | Opcode::IsNotIdentical | Opcode::CaseStrict => {
            let eq = matches!(op, Opcode::IsIdentical | Opcode::CaseStrict);
            // a node word of 0 is null, any other word an object
            if ta == M_OBJ || tb == M_OBJ {
                let (v, other) = if ta == M_OBJ { (a, tb) } else { (b, ta) };
                let cc = if eq { IntCC::Equal } else { IntCC::NotEqual };
                if other == M_NULL {
                    let zero = bcx.ins().iconst(types::I64, 0);
                    let t = bcx.ins().icmp(cc, v, zero);
                    return bcx.ins().uextend(types::I64, t);
                }
                if other == M_OBJ {
                    let t = bcx.ins().icmp(cc, a, b);
                    return bcx.ins().uextend(types::I64, t);
                }
                return bcx.ins().iconst(types::I64, !eq as i64);
            }
            if ta == M_NULL || tb == M_NULL {
                return bcx.ins().iconst(types::I64, ((ta == tb) == eq) as i64);
            }
            if ta != tb {
                // values of different types are never identical
                bcx.ins().iconst(types::I64, !eq as i64)
            } else if ta == M_STR {
                // `zend_string_equal_content`, not the bytes-as-number compare
                let call = bcx.ins().call(rt.ident, &[a, b]);
                let t = bcx.inst_results(call)[0];
                let t = bcx.ins().uextend(types::I64, t);
                if eq {
                    t
                } else {
                    let one = bcx.ins().iconst(types::I64, 1);
                    bcx.ins().bxor(t, one)
                }
            } else if ta == M_FLOAT {
                // IEEE equality: -0.0 is 0.0, but a NaN is not itself
                let x = to_f64(bcx, a, ta);
                let y = to_f64(bcx, b, tb);
                let cc = if eq {
                    FloatCC::Equal
                } else {
                    FloatCC::NotEqual
                };
                let t = bcx.ins().fcmp(cc, x, y);
                bcx.ins().uextend(types::I64, t)
            } else {
                let cc = if eq { IntCC::Equal } else { IntCC::NotEqual };
                let t = bcx.ins().icmp(cc, a, b);
                bcx.ins().uextend(types::I64, t)
            }
        }
        Opcode::IsSmaller | Opcode::IsSmallerOrEqual => {
            let t = if ta == M_NULL || tb == M_NULL {
                let c = cmp_scalars(bcx, rt, a, ta, b, tb);
                let cc = if op == Opcode::IsSmaller {
                    IntCC::SignedLessThan
                } else {
                    IntCC::SignedLessThanOrEqual
                };
                bcx.ins().icmp_imm_s(cc, c, 0)
            } else if ta == M_BOOL || tb == M_BOOL {
                let (a, b) = as_bools(bcx, deopt, rt, a, b, ta, tb);
                let cc = if op == Opcode::IsSmaller {
                    IntCC::SignedLessThan
                } else {
                    IntCC::SignedLessThanOrEqual
                };
                bcx.ins().icmp(cc, a, b)
            } else if ta == M_STR || tb == M_STR {
                // the interpreter compares `compare(...) < 0`
                let c = cmp_scalars(bcx, rt, a, ta, b, tb);
                let cc = if op == Opcode::IsSmaller {
                    IntCC::SignedLessThan
                } else {
                    IntCC::SignedLessThanOrEqual
                };
                bcx.ins().icmp_imm_s(cc, c, 0)
            } else if ta == M_FLOAT || tb == M_FLOAT {
                let x = to_f64(bcx, a, ta);
                let y = to_f64(bcx, b, tb);
                // a NaN comparison is false, as `compare` returns 1 there
                let cc = if op == Opcode::IsSmaller {
                    FloatCC::LessThan
                } else {
                    FloatCC::LessThanOrEqual
                };
                bcx.ins().fcmp(cc, x, y)
            } else {
                let cc = if op == Opcode::IsSmaller {
                    IntCC::SignedLessThan
                } else {
                    IntCC::SignedLessThanOrEqual
                };
                bcx.ins().icmp(cc, a, b)
            };
            bcx.ins().uextend(types::I64, t)
        }
        Opcode::Spaceship => {
            if ta == M_NULL || tb == M_NULL {
                let c = cmp_scalars(bcx, rt, a, ta, b, tb);
                return bcx.ins().sextend(types::I64, c);
            }
            if ta == M_BOOL || tb == M_BOOL {
                let (a, b) = as_bools(bcx, deopt, rt, a, b, ta, tb);
                let lt = bcx.ins().icmp(IntCC::SignedLessThan, a, b);
                let gt = bcx.ins().icmp(IntCC::SignedGreaterThan, a, b);
                let lt = bcx.ins().uextend(types::I64, lt);
                let gt = bcx.ins().uextend(types::I64, gt);
                return bcx.ins().isub(gt, lt);
            }
            if ta == M_STR || tb == M_STR {
                let c = cmp_scalars(bcx, rt, a, ta, b, tb);
                return bcx.ins().sextend(types::I64, c);
            }
            if ta == M_FLOAT || tb == M_FLOAT {
                // ZEND_THREEWAY_COMPARE: equal, else less, else 1 - so a NaN
                // (neither) is 1
                let x = to_f64(bcx, a, ta);
                let y = to_f64(bcx, b, tb);
                let eq = bcx.ins().fcmp(FloatCC::Equal, x, y);
                let lt = bcx.ins().fcmp(FloatCC::LessThan, x, y);
                let zero = bcx.ins().iconst(types::I64, 0);
                let m1 = bcx.ins().iconst(types::I64, -1);
                let one = bcx.ins().iconst(types::I64, 1);
                let r = bcx.ins().select(lt, m1, one);
                return bcx.ins().select(eq, zero, r);
            }
            let lt = bcx.ins().icmp(IntCC::SignedLessThan, a, b);
            let gt = bcx.ins().icmp(IntCC::SignedGreaterThan, a, b);
            let lt = bcx.ins().uextend(types::I64, lt);
            let gt = bcx.ins().uextend(types::I64, gt);
            bcx.ins().isub(gt, lt)
        }
        _ => unreachable!("eligible binop"),
    }
}

/// The native tier is opt-in while validating its PHP and VM semantics.
pub(crate) fn enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("PHPRS_JIT").is_some_and(|value| value == "1"))
}
