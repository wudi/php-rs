//! Retained storage for an immutable syntax tree.

#![forbid(unsafe_code)]

use super::*;
use std::mem::{align_of, size_of};

/// Byte charge for the program's owned allocations, excluding its cache entry.
///
/// Include the cache budget's per-allocation overhead. This preserves the
/// existing admission units while deriving charges from the live owners.
pub fn retained_program_bytes(program: &Program) -> usize {
    retained_bytes(program)
}

/// Count heap storage retained by an owned tree, excluding its inline root.
pub fn retained_bytes<T: Measure + ?Sized>(value: &T) -> usize {
    let mut heap = Footprint {
        bytes: 0,
        pending: Vec::new(),
    };
    value.measure(&mut heap);
    while let Some(node) = heap.pending.pop() {
        node.measure(&mut heap);
    }
    heap.bytes
}

/// State of the iterative walk. Box and Vec edges enqueue children so deep
/// syntax or constant-expression trees cannot consume the Rust call stack.
pub struct Footprint<'tree> {
    bytes: usize,
    pending: Vec<&'tree dyn Measure>,
}

impl Footprint<'_> {
    /// Add storage owned by an opaque retained node.
    pub fn add_bytes(&mut self, bytes: usize) {
        self.bytes = self.bytes.saturating_add(bytes);
    }
}

/// Visit the live owned allocations below this value.
pub trait Measure {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>);

    /// Queue each child in allocated slice storage. Leaf types can skip this
    /// loop because their parent already charges the storage itself.
    fn measure_elements<'tree>(elements: &'tree [Self], heap: &mut Footprint<'tree>)
    where
        Self: Sized,
    {
        heap.pending
            .extend(elements.iter().map(|value| value as &dyn Measure));
    }
}

impl<T: Measure> Measure for std::sync::Arc<[T]> {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        // ArcInner header (2 atomic counts) + slice payload + allocator overhead
        let payload = size_of::<T>()
            .saturating_mul(self.len())
            .saturating_add(2 * size_of::<usize>());
        let overhead = align_of::<T>().max(16);
        heap.bytes = heap.bytes.saturating_add(payload.saturating_add(overhead));
        T::measure_elements(self, heap);
    }
}

impl<T: Measure> Measure for std::sync::Arc<T> {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        let before = heap.bytes;
        self.as_ref().measure(heap);
        if heap.bytes != before {
            let payload = size_of::<T>().saturating_add(2 * size_of::<usize>());
            heap.bytes = heap
                .bytes
                .saturating_add(payload.saturating_add(align_of::<T>().max(16)));
        }
    }
}

impl Footprint<'_> {
    fn buffer<T>(&mut self, capacity: usize) {
        let payload = size_of::<T>().saturating_mul(capacity);
        if payload != 0 {
            let overhead = align_of::<T>().max(16);
            self.bytes = self.bytes.saturating_add(payload.saturating_add(overhead));
        }
    }
}

macro_rules! inline_storage {
    ($($ty:ty),+ $(,)?) => {
        $(impl Measure for $ty {
            fn measure<'tree>(&'tree self, _: &mut Footprint<'tree>) {}
            fn measure_elements<'tree>(_: &'tree [Self], _: &mut Footprint<'tree>) {}
        })+
    };
}

inline_storage!(bool, u8, u32, usize);

impl<T: Measure> Measure for Vec<T> {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        heap.buffer::<T>(self.capacity());
        T::measure_elements(self, heap);
    }
}

impl Measure for String {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        heap.buffer::<u8>(self.capacity());
    }
}

impl<T: Measure> Measure for Box<T> {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        heap.buffer::<T>(1);
        heap.pending.push(self.as_ref());
    }
}

impl<T: Measure> Measure for Option<T> {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        if let Some(value) = self {
            value.measure(heap);
        }
    }
}

impl<A: Measure, B: Measure> Measure for (A, B) {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        self.0.measure(heap);
        self.1.measure(heap);
    }
}

impl<A: Measure, B: Measure, C: Measure> Measure for (A, B, C) {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        self.0.measure(heap);
        self.1.measure(heap);
        self.2.measure(heap);
    }
}

impl<A: Measure, B: Measure, C: Measure, D: Measure> Measure for (A, B, C, D) {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        self.0.measure(heap);
        self.1.measure(heap);
        self.2.measure(heap);
        self.3.measure(heap);
    }
}

// List inline fields as well so a change to an AST layout must be audited.
macro_rules! measure_fields {
    ($node:ident { $($owned:ident),+ $(; $($inline:ident),+)? }) => {
        impl Measure for $node {
            fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
                let Self { $($owned,)+ $($($inline: _,)+)? } = self;
                $($owned.measure(heap);)+
            }
        }
    };
}

impl Measure for Expr {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        let Self {
            kind,
            line: _,
            span: _,
        } = self;
        kind.measure(heap);
    }
}

impl Measure for MemberName {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        match self {
            Self::Ident(first) => first.measure(heap),
            Self::Expr(first) => first.measure(heap),
        }
    }
}

impl Measure for EncapsPart {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        match self {
            Self::Lit(first) => first.measure(heap),
            Self::Expr(first) | Self::DollarCurly(first, _) => first.measure(heap),
        }
    }
}

measure_fields!(Arg { name, value; unpack, span });

measure_fields!(ArrayItem { key, value; by_ref, unpack });

measure_fields!(MatchArm { conds, body });

measure_fields!(ClosureUse { name; by_ref, name_span, span });

measure_fields!(Closure {
    params, uses, return_type, body, attrs, doc;
    is_static, by_ref, doc_span, kw_line, end_line
});

measure_fields!(ArrowFn {
    params, return_type, body, attrs, doc;
    is_static, by_ref, doc_span, kw_line
});

impl Measure for ExprKind {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        match self {
            Self::Int(_) | Self::Float(_) | Self::Magic(_) => {}
            Self::Str(first) | Self::Var(first) => first.measure(heap),
            Self::Encaps(first) | Self::ShellExec(first) => first.measure(heap),
            Self::Array(_, first) => first.measure(heap),
            Self::Const(first) | Self::Name(first) => first.measure(heap),
            Self::VarVar(first)
            | Self::Unary(_, first)
            | Self::PreInc(first)
            | Self::PreDec(first)
            | Self::PostInc(first)
            | Self::PostDec(first)
            | Self::Cast(_, first)
            | Self::VoidCast(first)
            | Self::Silence(first)
            | Self::Clone(first)
            | Self::Print(first)
            | Self::Throw(first)
            | Self::Empty(first)
            | Self::Include(_, first)
            | Self::YieldFrom(first)
            | Self::Parenthesized(first) => first.measure(heap),
            Self::Dim(first, second) => {
                first.measure(heap);
                second.measure(heap);
            }
            Self::Prop(first, second)
            | Self::NullsafeProp(first, second)
            | Self::ClassConst(first, second) => {
                first.measure(heap);
                second.measure(heap);
            }
            Self::StaticProp(first, second)
            | Self::Assign(first, second)
            | Self::AssignRef(first, second)
            | Self::AssignOp(_, first, second)
            | Self::AssignCoalesce(first, second)
            | Self::Binary(_, first, second)
            | Self::And(first, second)
            | Self::Or(first, second)
            | Self::Coalesce(first, second)
            | Self::Pipe(first, second)
            | Self::Instanceof(first, second) => {
                first.measure(heap);
                second.measure(heap);
            }
            Self::Call(first, second) | Self::New(first, second) => {
                first.measure(heap);
                second.measure(heap);
            }
            Self::MethodCall(first, second, third)
            | Self::NullsafeMethodCall(first, second, third)
            | Self::StaticCall(first, second, third) => {
                first.measure(heap);
                second.measure(heap);
                third.measure(heap);
            }
            Self::NewAnon(first, second) => {
                first.measure(heap);
                second.measure(heap);
            }
            Self::Conditional(first, second, third) => {
                first.measure(heap);
                second.measure(heap);
                third.measure(heap);
            }
            Self::CloneWith(first) => first.measure(heap),
            Self::Exit(first) => first.measure(heap),
            Self::Isset(first) => first.measure(heap),
            Self::Yield(first, second) => {
                first.measure(heap);
                second.measure(heap);
            }
            Self::Match(first, second) => {
                first.measure(heap);
                second.measure(heap);
            }
            Self::Closure(first) => first.measure(heap),
            Self::ArrowFn(first) => first.measure(heap),
        }
    }
}

measure_fields!(Name { text; kind, span });

impl Measure for Type {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        match self {
            Self::Named(name) => name.measure(heap),
            Self::Nullable(ty) => ty.measure(heap),
            Self::Union(types) | Self::Intersection(types) => types.measure(heap),
        }
    }
}

measure_fields!(Attribute { name, args; fcc, line, span });

measure_fields!(Param {
    attrs, ty, name, default, hooks, doc;
    modifiers, by_ref, variadic, line, name_span, span
});

impl Measure for HookBody {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        match self {
            Self::None => {}
            Self::Block(first) => first.measure(heap),
            Self::Short(first) => first.measure(heap),
        }
    }
}

measure_fields!(PropertyHook {
    attrs, name, params, body;
    modifiers, by_ref, line, end_line, name_span, span
});

impl Measure for Stmt {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        let Self {
            kind,
            line: _,
            span: _,
        } = self;
        kind.measure(heap);
    }
}

measure_fields!(UseItem { name, alias; kind, name_span, span });

measure_fields!(ConstItem { name, value, attrs; name_span, span });

measure_fields!(IfBranch { cond, body });

measure_fields!(SwitchCase { cond, body; semicolon, line });

measure_fields!(CatchClause { types, var, body; line, name_span, span });

measure_fields!(StaticVar { name, init; name_span, span });

measure_fields!(FuncDecl {
    attrs, doc, name, params, return_type, body;
    doc_span, by_ref, end_line, name_span, span
});

measure_fields!(ClassDecl {
    attrs, doc, name, extends, implements, backing_type, members;
    kind, is_abstract, is_final, readonly, line, kw_line, end_line, mod_err, mod_err_line, name_span, span
});

measure_fields!(PropDecl { name, doc, default, hooks; line, name_span, span });

measure_fields!(ClassConstDecl { name, doc, value; name_span, span });

impl Measure for TraitAdaptation {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        match self {
            Self::Precedence {
                trait_name,
                method,
                instead_of,
                name_span: _,
                span: _,
            } => {
                trait_name.measure(heap);
                method.measure(heap);
                instead_of.measure(heap);
            }
            Self::Alias {
                trait_name,
                method,
                modifiers: _,
                alias,
                alias_span: _,
                name_span: _,
                span: _,
            } => {
                trait_name.measure(heap);
                method.measure(heap);
                alias.measure(heap);
            }
        }
    }
}

measure_fields!(Method {
    attrs, doc, name, params, return_type, body;
    doc_span, modifiers, by_ref, line, end_line, name_span, span
});

impl Measure for Member {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        match self {
            Self::Properties {
                attrs,
                modifiers: _,
                ty,
                props,
            } => {
                attrs.measure(heap);
                ty.measure(heap);
                props.measure(heap);
            }
            Self::Consts {
                attrs,
                modifiers: _,
                ty,
                consts,
            } => {
                attrs.measure(heap);
                ty.measure(heap);
                consts.measure(heap);
            }
            Self::Method(first) => first.measure(heap),
            Self::UseTrait {
                traits,
                adaptations,
                line: _,
            } => {
                traits.measure(heap);
                adaptations.measure(heap);
            }
            Self::EnumCase {
                attrs,
                doc,
                name,
                value,
                line: _,
                name_span: _,
                span: _,
            } => {
                attrs.measure(heap);
                doc.measure(heap);
                name.measure(heap);
                value.measure(heap);
            }
        }
    }
}

impl Measure for StmtKind {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        match self {
            Self::Expr(first) => first.measure(heap),
            Self::Echo(first) | Self::Global(first) | Self::Unset(first) => first.measure(heap),
            Self::InlineHtml(first) | Self::Goto(first) | Self::Label(first) => first.measure(heap),
            Self::Block(first) => first.measure(heap),
            Self::If {
                branches,
                else_body,
            } => {
                branches.measure(heap);
                else_body.measure(heap);
            }
            Self::While(first, second) => {
                first.measure(heap);
                second.measure(heap);
            }
            Self::DoWhile(first, second) => {
                first.measure(heap);
                second.measure(heap);
            }
            Self::For {
                init,
                cond,
                step,
                body,
            } => {
                init.measure(heap);
                cond.measure(heap);
                step.measure(heap);
                body.measure(heap);
            }
            Self::Foreach {
                subject,
                key,
                key_by_ref: _,
                value,
                by_ref: _,
                body,
            } => {
                subject.measure(heap);
                key.measure(heap);
                value.measure(heap);
                body.measure(heap);
            }
            Self::Switch(first, second) => {
                first.measure(heap);
                second.measure(heap);
            }
            Self::Break(first) | Self::Continue(first) | Self::Return(first) => first.measure(heap),
            Self::Static(first) => first.measure(heap),
            Self::Try {
                body,
                catches,
                finally,
            } => {
                body.measure(heap);
                catches.measure(heap);
                finally.measure(heap);
            }
            Self::Declare(first, second) => {
                first.measure(heap);
                second.measure(heap);
            }
            Self::Function(first) => first.measure(heap),
            Self::Class(first) => first.measure(heap),
            Self::Const(first) => first.measure(heap),
            Self::Namespace { name, body } => {
                name.measure(heap);
                body.measure(heap);
            }
            Self::Use(first) => first.measure(heap),
            Self::HaltCompiler(_) | Self::Nop => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_deep_expressions_and_spare_capacity() {
        const DEPTH: usize = 20_000;
        let mut bytes = Vec::with_capacity(17);
        bytes.extend_from_slice(b"php");
        let bytes_capacity = bytes.capacity();
        let mut expression = Expr {
            kind: ExprKind::Str(bytes),
            line: 1,
            span: Span::default(),
        };
        for _ in 0..DEPTH {
            expression = Expr {
                kind: ExprKind::Parenthesized(Box::new(expression)),
                line: 1,
                span: Span::default(),
            };
        }
        let mut program = vec![Stmt {
            kind: StmtKind::Expr(expression),
            line: 1,
            span: Span::default(),
        }];
        let actual = retained_program_bytes(&program);
        let expected = program.capacity() * size_of::<Stmt>()
            + align_of::<Stmt>().max(16)
            + DEPTH * (size_of::<Expr>() + align_of::<Expr>().max(16))
            + bytes_capacity
            + 16;

        // Release the synthetic tree iteratively as well. Ordinary AST drop
        // is independent of retained-size accounting.
        let StmtKind::Expr(mut expression) = program.pop().unwrap().kind else {
            unreachable!();
        };
        while let ExprKind::Parenthesized(child) = expression.kind {
            expression = *child;
        }
        assert_eq!(actual, expected);
    }
}
