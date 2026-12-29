//! Block parameters are simultaneous assignments on incoming edges. Every
//! ordinary definition dominates its uses, including recovery snapshots.

use crate::opcode::{Opcode, Operand};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct ValueId(pub usize);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BlockId(pub usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Type {
    Int,
    Float,
    Bool,
    /// Pointer to a borrowed string Zval (including buffered strings).
    StrPtr,
    /// A borrowed substring descriptor in the native frame.
    Slice,
    /// A one-byte PHP string, represented by its unsigned byte.
    Byte,
    /// Opaque address or a non-owning scratch slot guard.
    Any,
}

impl Type {
    pub fn is_string(self) -> bool {
        matches!(self, Self::StrPtr | Self::Byte | Self::Slice)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Slot {
    Local(u32),
    /// The preheader value whose spill area holds the guarded slot address.
    Property(ValueId),
    /// Iterator state is committed only on an exit. An active iterator
    /// already owns its array, a nested reset borrows an invariant CV.
    Cursor(u32, Cursor),
    BorrowedObject(u32),
    Prefix(u32, u32),
    PrefixWritten(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Cursor {
    Active(Option<u32>),
    Nested(u32),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Snapshot {
    pub ip: usize,
    pub slots: Vec<(Slot, ValueId)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Search {
    Position,
    /// A strict false test consumes the result without boxing int|false.
    Found,
    Compare {
        insensitive: Option<ValueId>,
    },
    /// One to three distinct literal bytes packed with their count.
    AcceptBytes,
    StopBytes,
    Span {
        accept: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub(super) enum StringPredicate {
    Contains,
    Prefix,
    Equal,
    NotEqual,
    Less,
    LessEqual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Bytes {
    Byte(ValueId),
    View { data: ValueId, len: ValueId },
}

impl Bytes {
    fn operands(&mut self, visit: &mut impl FnMut(&mut ValueId)) {
        match self {
            Self::Byte(x) => visit(x),
            Self::View { data, len } => {
                visit(data);
                visit(len);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ArraySource {
    Local(u32),
    Property(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Param,
    /// Unboxed function ABI word following the two budgets.
    FuncArg(u8),
    /// Captured SEND values and an optional owned parent to release on failure.
    CallSelf([Option<ValueId>; 4], Option<ValueId>),
    CallMethod(ValueId, usize),
    /// Guarded address of a declared Zval, borrowed for this activation.
    ObjectSlot(ValueId, u32),
    SlotLong(ValueId),
    SlotNull(ValueId),
    PackedObject(ValueId, ValueId, ValueId, crate::class::ClassId),
    /// Allocate a private object with two null slots before evaluating children.
    NewPair(usize),
    /// Move one owned child into its proven empty slot.
    InitChild(ValueId, ValueId, u32),
    /// Budget check at an inner cycle entry. The outer poll precedes block 0.
    Poll,
    /// Unique, fixed-size packed storage. Stores cannot resize or release owners.
    WritableData(ArraySource),
    Store {
        data: ValueId,
        len: ValueId,
        index: ValueId,
        value: ValueId,
    },
    StringBool(Bytes),
    IssetLocal(u32, bool),
    PackedTest {
        data: ValueId,
        len: ValueId,
        index: ValueId,
        empty: bool,
    },
    Const(u64),
    Copy(ValueId),
    GuardTag(u32, Type),
    /// A CV overwritten before its first read may also own a string.
    GuardWritable(u32),
    /// A one-byte substring must be shorter than its source.
    GuardSubstring(ValueId),
    LoadSlot(u32),
    LoadByte(u32),
    Literal(u32),
    Property(usize, u32),
    ToFloat(ValueId),
    ToInt(ValueId),
    AsciiCase {
        byte: ValueId,
        upper: bool,
    },
    StringTest {
        haystack: Bytes,
        needle: Bytes,
        predicate: StringPredicate,
    },
    Ord(Bytes),
    Slice(ValueId, ValueId, Option<ValueId>),
    StringEq(Bytes, Bytes),
    LiteralEq {
        data: ValueId,
        len: ValueId,
        width: u8,
        bits: u64,
    },
    VerifyCall(usize, usize),
    VerifyClosure(u32, usize, Option<(usize, u8, u64)>),
    Receiver(Option<u32>, u32, Option<u32>),
    /// An active packed iterator supplies data, length and initial position.
    CursorData(u32, Option<u32>, Option<u32>),
    CursorPos(ValueId),
    BindRow {
        data: ValueId,
        len: ValueId,
        index: ValueId,
        cv: u32,
        column: Option<Operand>,
    },
    Counter {
        array: u32,
        prefix: u32,
        suffix: ValueId,
        default: i64,
        delta: i64,
    },
    CheckCounter(ValueId),
    Len(ValueId),
    Data(ValueId),
    Mask([u64; 4]),
    ArrayCount(ArraySource),
    PackedData(ArraySource),
    PackedLen(ValueId),
    IssetOffset {
        len: ValueId,
        index: ValueId,
    },
    /// Return a nonnegative byte index or take the attached exit.
    CheckedOffset {
        len: ValueId,
        index: ValueId,
    },
    /// A byte fetch without an exit receives a checked, normalized index.
    Fetch {
        data: ValueId,
        len: ValueId,
        index: ValueId,
    },
    Binary(Opcode, ValueId, ValueId),
    Unary(Opcode, ValueId),
    Scan(Search, ValueId, ValueId, Option<ValueId>, Option<ValueId>),
}

impl Kind {
    pub fn operands(&mut self, mut visit: impl FnMut(&mut ValueId)) {
        match self {
            Self::CallSelf(args, cleanup) => {
                for v in args.iter_mut().flatten().chain(cleanup) {
                    visit(v);
                }
            }
            Self::CallMethod(x, _)
            | Self::ObjectSlot(x, _)
            | Self::CursorPos(x)
            | Self::CheckCounter(x)
            | Self::Counter { suffix: x, .. }
            | Self::SlotLong(x)
            | Self::SlotNull(x)
            | Self::Copy(x)
            | Self::ToFloat(x)
            | Self::ToInt(x)
            | Self::AsciiCase { byte: x, .. }
            | Self::GuardSubstring(x)
            | Self::Len(x)
            | Self::PackedLen(x)
            | Self::Data(x)
            | Self::Unary(_, x) => visit(x),
            Self::Slice(s, start, len) => {
                visit(s);
                visit(start);
                if let Some(len) = len {
                    visit(len);
                }
            }
            Self::Ord(x) | Self::StringBool(x) => x.operands(&mut visit),
            Self::StringTest {
                haystack: x,
                needle: y,
                ..
            }
            | Self::StringEq(x, y) => {
                x.operands(&mut visit);
                y.operands(&mut visit);
            }
            Self::InitChild(x, y, _)
            | Self::Binary(_, x, y)
            | Self::IssetOffset { len: x, index: y }
            | Self::CheckedOffset { len: x, index: y } => {
                visit(x);
                visit(y);
            }
            Self::LiteralEq { data, len, .. } => {
                visit(data);
                visit(len);
            }
            Self::Store {
                data,
                len,
                index,
                value,
            } => {
                visit(data);
                visit(len);
                visit(index);
                visit(value);
            }
            Self::PackedObject(data, len, index, _)
            | Self::BindRow {
                data, len, index, ..
            }
            | Self::Fetch { data, len, index }
            | Self::PackedTest {
                data, len, index, ..
            } => {
                visit(data);
                visit(len);
                visit(index);
            }
            Self::Scan(search, s, pattern, off, len) => {
                if let Search::Compare {
                    insensitive: Some(ci),
                } = search
                {
                    visit(ci);
                }
                visit(s);
                visit(pattern);
                for x in off.iter_mut().chain(len) {
                    visit(x);
                }
            }
            Self::Param
            | Self::NewPair(_)
            | Self::FuncArg(_)
            | Self::Poll
            | Self::IssetLocal(..)
            | Self::WritableData(_)
            | Self::Const(_)
            | Self::GuardTag(..)
            | Self::GuardWritable(_)
            | Self::LoadSlot(_)
            | Self::ArrayCount(_)
            | Self::PackedData(_)
            | Self::LoadByte(_)
            | Self::Literal(_)
            | Self::Property(..)
            | Self::VerifyClosure(..)
            | Self::Receiver(..)
            | Self::CursorData(..)
            | Self::VerifyCall(..)
            | Self::Mask(_) => {}
        }
    }

    pub fn calls(self) -> bool {
        matches!(
            self,
            Self::CallSelf(..)
                | Self::CallMethod(..)
                | Self::NewPair(..)
                | Self::Counter { .. }
                | Self::BindRow { .. }
                | Self::Scan(..)
                | Self::WritableData(_)
                | Self::IssetLocal(..)
                | Self::PackedTest { .. }
                | Self::ArrayCount(_)
                | Self::PackedData(_)
                | Self::LoadByte(_)
                | Self::VerifyClosure(..)
                | Self::Receiver(..)
                | Self::CursorData(..)
                | Self::VerifyCall(..)
                | Self::Property(..)
                | Self::Slice(..)
                | Self::StringTest { .. }
                | Self::StringEq(Bytes::View { .. }, Bytes::View { .. })
                | Self::Data(_)
        )
    }
}

#[derive(Clone, Debug)]
pub(super) struct Value {
    pub kind: Kind,
    pub ty: Type,
    /// State immediately before an instruction with a slow path.
    pub exit: Option<Snapshot>,
}

impl Value {
    pub fn uses(&self, mut visit: impl FnMut(ValueId)) {
        let mut kind = self.kind;
        kind.operands(|v| visit(*v));
        if let Some(state) = &self.exit {
            for &(_, v) in &state.slots {
                visit(v);
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(super) enum Edge {
    Jump(BlockId, Vec<ValueId>),
    Exit(Snapshot),
    FuncRet(ValueId),
}

#[derive(Default, Debug)]
pub(super) struct Block {
    pub params: Vec<ValueId>,
    pub body: Vec<ValueId>,
    /// A conditional edge followed by an unconditional fallback.
    pub branch: Option<(ValueId, bool, Edge)>,
    pub next: Option<Edge>,
}

impl Block {
    pub fn edges(&self) -> impl Iterator<Item = &Edge> {
        self.branch.iter().map(|b| &b.2).chain(&self.next)
    }
    pub fn terminator_uses(&self, mut visit: impl FnMut(ValueId)) {
        if let Some((test, ..)) = self.branch {
            visit(test);
        }
        for edge in self.edges() {
            match edge {
                Edge::Jump(_, args) => args.iter().copied().for_each(&mut visit),
                Edge::FuncRet(v) => visit(*v),
                Edge::Exit(s) => s.slots.iter().for_each(|&(_, v)| visit(v)),
            }
        }
    }
}

#[derive(Default, Debug)]
pub(super) struct Graph {
    pub function: Option<super::func::Function>,
    #[cfg(feature = "jit-profile")]
    pub starts: Vec<usize>,
    pub values: Vec<Value>,
    pub entry: Block,
    pub blocks: Vec<Block>,
    pub poll: Snapshot,
    /// These block parameters are only used to recover the previous iteration
    /// on an early exit. On the first trip the frame still holds the original.
    pub previous: Vec<ValueId>,
}

impl Graph {
    pub fn value(&mut self, kind: Kind, ty: Type, exit: Option<Snapshot>) -> ValueId {
        let id = ValueId(self.values.len());
        self.values.push(Value { kind, ty, exit });
        id
    }

    pub fn ty(&self, v: ValueId) -> Type {
        self.values[v.0].ty
    }
}
