//! Retained storage of compiled templates, independent of request allocations.

#![forbid(unsafe_code)]

use super::*;
use php_ast::retained::{Footprint, Measure};

macro_rules! inline_storage {
    ($($ty:ty),+ $(,)?) => {
        $(const _: () = assert!(!std::mem::needs_drop::<$ty>());
        impl Measure for $ty {
            fn measure<'tree>(&'tree self, _: &mut Footprint<'tree>) {}
            fn measure_elements<'tree>(_: &'tree [Self], _: &mut Footprint<'tree>) {}
        })+
    };
}

inline_storage!(Str, ArrayKey, Value, Op, TryCatch);

macro_rules! measure_fields {
    ($node:ident { $($owned:ident),+ ; $($inline:ident),+ }) => {
        impl Measure for $node {
            fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
                let Self { $($owned,)+ .. } = self;
                $($owned.measure(heap);)+
            }
        }
    };
}

measure_fields!(Array { entries; next, packed, immutable });
measure_fields!(Type { classes; mask });
measure_fields!(Attr { args; name, line, strict_types, validation_error });
measure_fields!(Param {
    ty, default, default_text, attrs;
    name, by_ref, variadic, promoted, prefer_ref
});
measure_fields!(Function {
    params, ret_type, attrs;
    static_storage, name, flags, required, body, doc, line_start, line_end, hook
});
measure_fields!(Code {
    ops, literals, vars, try_catch, statics, cexprs, const_attrs, funcs, classes,
    auto_globals, tmp_def, new_live, case_dispatch;
    num_slots, filename, line_start, line_end, strict_types, is_generator, halt_offset, metadata
});

measure_fields!(Constant { expr, ty, attrs; name, flags, doc, line });
measure_fields!(Property { ty, default, attrs; name, flags, hooks, doc, line });
measure_fields!(Case { value, attrs; name, doc, line });
measure_fields!(Class {
    interfaces, traits, trait_rules, consts, props, methods, cases, attrs;
    name, kind, flags, parent, enum_backing, doc, filename, line_start, line_end
});
measure_fields!(Template {
    strings, arrays, code, functions, classes, hoisted_functions, hoisted_classes;
    static_storage_count, callable_cache_count, main
});

impl Measure for StringBuffer {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        match self {
            Self::Owned(bytes) => bytes.measure(heap),
            Self::Bound(_) => {}
        }
    }
}

impl Measure for Trait {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        match self {
            Self::Precedence(_, _, others) => others.measure(heap),
            Self::Alias(_, _, _, _) => {}
        }
    }
}

impl Measure for Expr {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        match self {
            Self::Lit(_)
            | Self::Const(_, _, _)
            | Self::ClassName(_)
            | Self::Closure(_)
            | Self::FuncRef(_, _, _, _)
            | Self::StaticMethodRef(_, _, _)
            | Self::TraitClass => {}
            Self::ClassConst(_, _, _, expression)
            | Self::Not(expression)
            | Self::BitNot(expression)
            | Self::Neg(expression)
            | Self::Plus(expression)
            | Self::Cast(_, expression) => expression.measure(heap),
            Self::Binary(_, left, right, _)
            | Self::And(left, right)
            | Self::Or(left, right)
            | Self::Coalesce(left, right)
            | Self::Dim(left, right, _)
            | Self::Prop(left, right, _, _) => {
                left.measure(heap);
                right.measure(heap);
            }
            Self::Ternary(condition, then, otherwise) => {
                condition.measure(heap);
                then.measure(heap);
                otherwise.measure(heap);
            }
            Self::Array(entries, _) => entries.measure(heap),
            Self::New(_, args) => args.measure(heap),
            Self::Error(message) => message.measure(heap),
        }
    }
}
