//! Retained storage for an immutable syntax tree.

#![forbid(unsafe_code)]

use super::*;
use std::mem::{align_of, size_of};

/// Byte charge for the program's owned allocations, excluding its cache entry.
///
/// Include the cache budget's per-allocation overhead. This preserves the
/// existing admission units while deriving charges from the live owners.
pub fn retained_program_bytes(program: &Program) -> usize {
    let mut heap = Footprint {
        bytes: 0,
        pending: Vec::new(),
    };
    program.measure(&mut heap);
    while let Some(node) = heap.pending.pop() {
        match node {
            Pending::Expr(kind) => kind.measure(&mut heap),
            Pending::Stmt(kind) => kind.measure(&mut heap),
            Pending::Type(ty) => measure_type(ty, &mut heap),
            Pending::Param(param) => measure_param(param, &mut heap),
        }
    }
    heap.bytes
}

struct Footprint<'tree> {
    bytes: usize,
    // The kinds carry recursive children. Defer these edges so even a long
    // left-associative expression cannot use the Rust call stack.
    pending: Vec<Pending<'tree>>,
}

trait Measure {
    const HAS_CHILDREN: bool = true;

    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>);
}

enum Pending<'tree> {
    Expr(&'tree ExprKind),
    Stmt(&'tree StmtKind),
    Type(&'tree Type),
    Param(&'tree Param),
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

impl Measure for u8 {
    const HAS_CHILDREN: bool = false;

    fn measure<'tree>(&'tree self, _: &mut Footprint<'tree>) {}
}

impl<T: Measure> Measure for Vec<T> {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        heap.buffer::<T>(self.capacity());
        if T::HAS_CHILDREN {
            for value in self {
                value.measure(heap);
            }
        }
    }
}

impl<T: Measure> Measure for Box<T> {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        heap.buffer::<T>(1);
        self.as_ref().measure(heap);
    }
}

impl<T: Measure> Measure for Option<T> {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        if let Some(value) = self {
            value.measure(heap);
        }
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
        heap.pending.push(Pending::Expr(kind));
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
    is_static, by_ref, doc_span, kw_line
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
        heap.pending.push(Pending::Type(self));
    }
}

fn measure_type<'tree>(ty: &'tree Type, heap: &mut Footprint<'tree>) {
    match ty {
        Type::Named(first) => first.measure(heap),
        Type::Nullable(first) => first.measure(heap),
        Type::Union(first) | Type::Intersection(first) => first.measure(heap),
    }
}

measure_fields!(Attribute { name, args; fcc, line, span });

impl Measure for Param {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        // A promoted parameter can contain a property hook with parameters
        // of its own, even when the compiler later rejects the declaration.
        heap.pending.push(Pending::Param(self));
    }
}

fn measure_param<'tree>(parameter: &'tree Param, heap: &mut Footprint<'tree>) {
    let Param {
        attrs,
        modifiers: _,
        ty,
        by_ref: _,
        variadic: _,
        name,
        default,
        hooks,
        doc,
        line: _,
        name_span: _,
        span: _,
    } = parameter;
    attrs.measure(heap);
    ty.measure(heap);
    name.measure(heap);
    default.measure(heap);
    hooks.measure(heap);
    doc.measure(heap);
}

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
    modifiers, by_ref, line, name_span, span
});

impl Measure for Stmt {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        let Self {
            kind,
            line: _,
            span: _,
        } = self;
        heap.pending.push(Pending::Stmt(kind));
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
