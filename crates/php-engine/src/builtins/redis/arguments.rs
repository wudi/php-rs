//! Argument parsing rules that differ from the declared method signatures.

use crate::builtins::extensions::MethodArguments;
use crate::func::{Func, call_policy};
use crate::types::{TypeDecl, mask};

pub(super) static RULES: MethodArguments = MethodArguments {
    flags,
    arity: Some(arity),
    argument_type: Some(argument_type),
};

fn with_class<R>(func: &Func, query: impl FnOnce(&[u8]) -> Option<R>) -> Option<R> {
    crate::class::query_class_by_id(func.scope?, |class| query(class.lcname.as_bytes())).flatten()
}

fn flags(class: &[u8], name: &[u8]) -> u32 {
    let adjusted = class_arity(class, name).is_some()
        || (1..=5).any(|argument| class_argument_type(class, name, argument).is_some());
    if adjusted { call_policy::CALLBACKS } else { 0 }
}

fn arity(func: &Func) -> Option<(usize, usize)> {
    with_class(func, |class| class_arity(class, func.name.as_bytes()))
}

fn argument_type(func: &Func, argument: usize) -> Option<TypeDecl> {
    with_class(func, |class| {
        class_argument_type(class, func.name.as_bytes(), argument)
    })
}

fn class_arity(class: &[u8], name: &[u8]) -> Option<(usize, usize)> {
    if class != b"rediscluster" {
        None
    } else if name.eq_ignore_ascii_case(b"hset") {
        Some((2, usize::MAX))
    } else if name.eq_ignore_ascii_case(b"zrevrangebylex") {
        Some((3, 5))
    } else {
        None
    }
}

fn class_argument_type(class: &[u8], name: &[u8], argument: usize) -> Option<TypeDecl> {
    let accepted = match argument {
        4 | 5 if name.eq_ignore_ascii_case(b"xreadgroup") => mask::LONG | mask::NULL,
        2 if name.eq_ignore_ascii_case(b"xtrim") => mask::STRING,
        2 if [b"blpop".as_slice(), b"brpop", b"bzpopmin", b"bzpopmax"]
            .iter()
            .any(|command| name.eq_ignore_ascii_case(command)) =>
        {
            mask::MIXED
        }
        3 if name.eq_ignore_ascii_case(b"brpoplpush") => mask::DOUBLE,
        2 if class == b"rediscluster" && name.eq_ignore_ascii_case(b"hset") => mask::MIXED,
        n if class == b"rediscluster"
            && (n >= 2 && name.eq_ignore_ascii_case(b"zrem")
                || n == 3
                    && (name.eq_ignore_ascii_case(b"smove")
                        || name.eq_ignore_ascii_case(b"zincrby"))) =>
        {
            mask::MIXED
        }
        1 if class == b"rediscluster" && name.eq_ignore_ascii_case(b"punsubscribe") => mask::MIXED,
        4 if class == b"rediscluster" && name.eq_ignore_ascii_case(b"zrevrangebylex") => {
            mask::MIXED
        }
        _ => return None,
    };
    Some(TypeDecl::simple(accepted))
}
