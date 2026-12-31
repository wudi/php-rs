//! Frameless fast paths for the hottest Ds methods. Each one handles only
//! the common successful case and declines everything else, so errors,
//! coercion and user callbacks keep running in an ordinary call frame.

use crate::builtins::classes::DirectMethod;
use crate::object::ZObj;
use crate::zval::Zval;

use super::keys::plain_hash;
use super::storage::Table;
use super::{HeapData, MapData, SeqData, SetData};

const fn method(name: &'static str, call: fn(&ZObj, &[&Zval]) -> Option<Zval>) -> DirectMethod {
    DirectMethod {
        name: name.as_bytes(),
        call,
    }
}

/// Values that can be released without running a destructor.
fn plain(value: &Zval) -> bool {
    matches!(
        value,
        Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_)
    )
}

fn index(value: &Zval, len: usize) -> Option<usize> {
    match value {
        Zval::Long(i) if *i >= 0 && (*i as u64) < len as u64 => Some(*i as usize),
        _ => None,
    }
}

fn lookup(table: &Table, key: &Zval) -> Option<(u32, Option<usize>)> {
    let hash = plain_hash(key)?;
    Some((hash, table.find_plain(hash, key)))
}

fn removable(table: &Table, at: usize) -> bool {
    let bucket = &table.buckets[at];
    plain(&bucket.key) && plain(&bucket.value)
}

macro_rules! common {
    ($data:ty, $field:ident $(, $entry:expr)* $(,)?) => {
        &[
            method("count", |o, args| match args {
                [] => o.native(|d: &mut $data| Zval::Long(d.$field.len() as i64)),
                _ => None,
            }),
            method("isEmpty", |o, args| match args {
                [] => o.native(|d: &mut $data| Zval::Bool(d.$field.is_empty())),
                _ => None,
            }),
            $($entry,)*
        ]
    };
}

macro_rules! query {
    ($name:literal, $data:ty, |$d:ident| $body:expr) => {
        method($name, |o, args| match args {
            [] => o.native(|$d: &mut $data| $body).flatten(),
            _ => None,
        })
    };
}

pub(super) static SEQ: &[DirectMethod] = common!(
    SeqData,
    seq,
    method("push", |o, args| match args {
        [value] => o
            .native(
                |d: &mut SeqData| (d.seq.has_room() && d.seq.push((*value).clone()))
                    .then_some(Zval::Null)
            )
            .flatten(),
        _ => None,
    }),
    method("unshift", |o, args| match args {
        [value] => o
            .native(
                |d: &mut SeqData| (d.seq.has_room() && d.seq.unshift_one((*value).clone()))
                    .then_some(Zval::Null)
            )
            .flatten(),
        _ => None,
    }),
    method("get", |o, args| match args {
        [i] => o
            .native(|d: &mut SeqData| d.seq.get_cloned(index(i, d.seq.len())?))
            .flatten(),
        _ => None,
    }),
    method("remove", |o, args| match args {
        [i] => o
            .native(|d: &mut SeqData| {
                let i = index(i, d.seq.len())?;
                if plain(d.seq.get(i)?) {
                    d.seq.remove(i)
                } else {
                    None
                }
            })
            .flatten(),
        _ => None,
    }),
    query!("pop", SeqData, |d| {
        let last = d.seq.len().checked_sub(1)?;
        if plain(d.seq.get(last)?) {
            d.seq.pop()
        } else {
            None
        }
    }),
    query!("shift", SeqData, |d| {
        if plain(d.seq.get(0)?) {
            d.seq.shift()
        } else {
            None
        }
    }),
    query!("first", SeqData, |d| d.seq.first()),
    query!("last", SeqData, |d| d.seq.last()),
);

pub(super) static MAP: &[DirectMethod] = common!(
    MapData,
    table,
    method("put", |o, args| match args {
        [key, value] => o
            .native(|d: &mut MapData| {
                let (hash, found) = lookup(&d.table, key)?;
                let allowed = match found {
                    Some(at) => plain(&d.table.buckets[at].value),
                    None => d.table.has_room(),
                };
                if !allowed {
                    return None;
                }
                d.table
                    .put_at(found, hash, (*key).clone(), (*value).clone())
                    .ok()
                    .map(|_| Zval::Null)
            })
            .flatten(),
        _ => None,
    }),
    method("get", |o, args| match args {
        [key, rest @ ..] if rest.len() <= 1 => o
            .native(|d: &mut MapData| match lookup(&d.table, key)?.1 {
                Some(at) => d.table.value_at_physical(at),
                None => rest.first().map(|v| (*v).clone()),
            })
            .flatten(),
        _ => None,
    }),
    method("hasKey", |o, args| match args {
        [key] => o
            .native(|d: &mut MapData| Some(Zval::Bool(lookup(&d.table, key)?.1.is_some())))
            .flatten(),
        _ => None,
    }),
    method("remove", |o, args| match args {
        [key, rest @ ..] if rest.len() <= 1 => o
            .native(|d: &mut MapData| match lookup(&d.table, key)?.1 {
                Some(at) if removable(&d.table, at) => {
                    d.table.remove_physical(at).map(|(_, value)| value)
                }
                Some(_) => None,
                None => rest.first().map(|v| (*v).clone()),
            })
            .flatten(),
        _ => None,
    }),
);

pub(super) static SET: &[DirectMethod] = common!(
    SetData,
    table,
    method("add", |o, args| match args {
        [value] => o
            .native(|d: &mut SetData| {
                let (hash, found) = lookup(&d.table, value)?;
                if found.is_none() {
                    if !d.table.has_room() {
                        return None;
                    }
                    d.table
                        .put_at(None, hash, (*value).clone(), Zval::Bool(true))
                        .ok()?;
                }
                Some(Zval::Null)
            })
            .flatten(),
        _ => None,
    }),
    method("contains", |o, args| match args {
        [value] => o
            .native(|d: &mut SetData| Some(Zval::Bool(lookup(&d.table, value)?.1.is_some())))
            .flatten(),
        _ => None,
    }),
    method("remove", |o, args| match args {
        [value] => o
            .native(|d: &mut SetData| {
                if let Some(at) = lookup(&d.table, value)?.1 {
                    if !removable(&d.table, at) {
                        return None;
                    }
                    d.table.remove_physical(at);
                }
                Some(Zval::Null)
            })
            .flatten(),
        _ => None,
    }),
    method("get", |o, args| match args {
        [i] => o
            .native(|d: &mut SetData| { d.table.get_at(index(i, d.table.len())?).map(|(k, _)| k) })
            .flatten(),
        _ => None,
    }),
);

pub(super) static HEAP: &[DirectMethod] = common!(
    HeapData,
    heap,
    method("push", |o, args| match args {
        [Zval::Long(value)] => o
            .native(|d: &mut HeapData| {
                if d.comparator.is_some() {
                    return None;
                }
                d.heap.push_long(*value).then_some(Zval::Null)
            })
            .flatten(),
        _ => None,
    }),
    query!("pop", HeapData, |d| {
        if d.comparator.is_some() {
            None
        } else {
            d.heap.pop_long()
        }
    }),
    query!("peek", HeapData, |d| d.heap.peek()),
);
