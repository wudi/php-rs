//! Immutable dispatch tables for linear case chains.
use crate::array::{FastBuildHasher, hash_bytes};
use crate::opcode::{Op, Opcode, Operand};
use crate::zval::{ZStr, Zval};
use php_ast::retained::{Footprint, Measure};
use std::collections::HashMap;

#[derive(Clone, Debug)]
enum IntTargets {
    Sparse(HashMap<i64, u32>),
    Dense { first: i64, targets: Box<[u32]> },
}

impl IntTargets {
    fn new(count: usize, first: i64, last: i64, miss: u32) -> Self {
        // Bound both the absolute allocation and the space per input label.
        // Compute the span before converting to usize on 32-bit targets.
        if count != 0
            && let Some(span) = last.checked_sub(first).and_then(|n| n.checked_add(1))
            && let Ok(len) = usize::try_from(span)
            && len <= 4096
            && len <= count.saturating_mul(2)
        {
            Self::Dense {
                first,
                targets: vec![miss; len].into_boxed_slice(),
            }
        } else {
            Self::Sparse(HashMap::with_capacity(count))
        }
    }

    fn insert(&mut self, key: i64, target: u32) {
        match self {
            Self::Sparse(map) => {
                map.insert(key, target);
            }
            // The range was checked against the extrema of these same keys.
            Self::Dense { first, targets } => targets[(key - *first) as usize] = target,
        }
    }

    fn get(&self, key: i64) -> Option<u32> {
        match self {
            Self::Sparse(map) => map.get(&key).copied(),
            Self::Dense { first, targets } => {
                let offset = usize::try_from(key.checked_sub(*first)?).ok()?;
                targets.get(offset).copied()
            }
        }
    }

    fn is_empty(&self) -> bool {
        matches!(self, Self::Sparse(map) if map.is_empty())
    }

    fn heap_size(&self) -> usize {
        match self {
            Self::Sparse(map) => map.capacity() * std::mem::size_of::<(i64, u32)>(),
            Self::Dense { targets, .. } => std::mem::size_of_val(&**targets),
        }
    }
}

type StringTarget = (u64, Box<[u8]>, u32);

#[derive(Clone, Debug)]
enum StringTargets {
    Empty,
    /// Small tables (<= 16 arms) compare precomputed 64-bit string hashes
    /// (`ZStr::array_hash()`, cached in `PhpStringHeader`) before checking bytes.
    Linear(Box<[StringTarget]>),
    Map(HashMap<Box<[u8]>, u32, FastBuildHasher>),
}

impl StringTargets {
    fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }

    #[inline]
    fn get(&self, s: &ZStr) -> Option<u32> {
        match self {
            Self::Empty => None,
            Self::Linear(entries) => {
                let h = s.array_hash();
                let bytes = s.as_bytes();
                for (eh, eb, target) in entries.iter() {
                    if *eh == h && eb.as_ref() == bytes {
                        return Some(*target);
                    }
                }
                None
            }
            Self::Map(map) => map.get(s.as_bytes()).copied(),
        }
    }

    fn heap_size(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::Linear(entries) => {
                std::mem::size_of_val(&**entries)
                    + entries.iter().map(|(_, k, _)| k.len()).sum::<usize>()
            }
            Self::Map(map) => {
                map.capacity() * std::mem::size_of::<(Box<[u8]>, u32)>()
                    + map.keys().map(|k| k.len()).sum::<usize>()
            }
        }
    }
}

#[derive(Clone, Debug)]
struct Chain {
    strict: bool,
    ints: IntTargets,
    strings: StringTargets,
    miss: usize,
}
#[derive(Clone, Debug, Default)]
pub(crate) struct CaseDispatch {
    // Sites are emitted in increasing final instruction order. A single
    // site needs only an IP check before looking up the actual label.
    tables: Vec<(usize, Chain)>,
}

impl CaseDispatch {
    pub(crate) fn build(ops: &[Op], literals: &[Zval]) -> Self {
        let mut out = Self::default();
        let mut ip = 0;
        while ip < ops.len() {
            if !matches!(ops[ip].code, Opcode::Case | Opcode::CaseStrict) {
                ip += 1;
                continue;
            }
            let start = ip;
            let strict = ops[ip].code == Opcode::CaseStrict;
            let subject = ops[ip].op1;
            let mut count = 0;
            let mut ints = 0;
            let (mut first, mut last) = (i64::MAX, i64::MIN);
            let mut strings = 0;
            let mut ok = true;
            while ip < ops.len() && matches!(ops[ip].code, Opcode::Case | Opcode::CaseStrict) {
                let x = &ops[ip];
                if (x.code == Opcode::CaseStrict) != strict
                    || x.op1 != subject
                    || ip + 1 >= ops.len()
                    || ops[ip + 1].code != Opcode::JmpNz
                    || ops[ip + 1].op1 != x.result
                    || ops[ip + 1].jmp as usize >= ops.len()
                {
                    ok = false;
                    break;
                }
                match x.op2 {
                    Operand::Const(n) => match literals.get(n as usize) {
                        Some(Zval::Long(v)) => {
                            ints += 1;
                            first = first.min(*v);
                            last = last.max(*v);
                        }
                        Some(Zval::Str(v))
                            if strict || !crate::vm::ops::is_numeric_string(v.as_bytes()) =>
                        {
                            strings += 1;
                        }
                        _ => {
                            ok = false;
                            break;
                        }
                    },
                    _ => {
                        ok = false;
                        break;
                    }
                }
                count += 1;
                ip += 2;
            }
            let miss = ip;
            // A dispatch jump must leave the complete chain.  Apart from
            // avoiding loops, this keeps the ordinary linear path intact.
            if ok {
                let mut p = start;
                while p < miss {
                    if (ops[p + 1].jmp as usize) < miss {
                        ok = false;
                        break;
                    }
                    p += 2;
                }
            }
            let same_type = ints == 0 || strings == 0;
            // Strict string chains use cached 64-bit ZStr hashes, so even 4-arm
            // match/switch chains (e.g. framework token/segment matches) beat
            // linear CaseStrict+JmpNz opcode dispatch by 3-5x.
            let minimum = if strict {
                if ints == 0 && strings >= 4 { 4 } else { 8 }
            } else {
                6
            };
            if ok
                && count >= minimum
                && (strict || same_type)
                && let Ok(miss_ip) = u32::try_from(miss)
            {
                let mut int_targets = IntTargets::new(ints, first, last, miss_ip);
                let mut str_map: HashMap<Box<[u8]>, u32, FastBuildHasher> = if strings > 16 {
                    HashMap::with_capacity_and_hasher(strings, FastBuildHasher)
                } else {
                    HashMap::with_hasher(FastBuildHasher)
                };
                let mut str_linear: Vec<(u64, Box<[u8]>, u32)> = if strings > 0 && strings <= 16 {
                    Vec::with_capacity(strings)
                } else {
                    Vec::new()
                };
                // Fill in reverse so the first duplicate wins even when its
                // target equals the miss edge. No sentinel IP is reserved.
                for p in (start..miss).step_by(2).rev() {
                    let target = ops[p + 1].jmp;
                    let Operand::Const(n) = ops[p].op2 else {
                        unreachable!()
                    };
                    match &literals[n as usize] {
                        Zval::Long(v) => int_targets.insert(*v, target),
                        Zval::Str(v) => {
                            if strings <= 16 {
                                let bytes = v.as_bytes();
                                let h = hash_bytes(bytes);
                                if let Some(existing) = str_linear
                                    .iter_mut()
                                    .find(|(eh, eb, _)| *eh == h && eb.as_ref() == bytes)
                                {
                                    existing.2 = target;
                                } else {
                                    str_linear.push((h, Box::from(bytes), target));
                                }
                            } else {
                                str_map.insert(Box::from(v.as_bytes()), target);
                            }
                        }
                        _ => unreachable!(),
                    }
                }
                let string_targets = if strings == 0 {
                    StringTargets::Empty
                } else if strings <= 16 {
                    str_linear.reverse();
                    StringTargets::Linear(str_linear.into_boxed_slice())
                } else {
                    StringTargets::Map(str_map)
                };
                let c = Chain {
                    strict,
                    miss,
                    ints: int_targets,
                    strings: string_targets,
                };
                if out.tables.is_empty() {
                    out.tables.reserve_exact(1);
                }
                out.tables.push((start, c));
            }
            while ip < ops.len() && matches!(ops[ip].code, Opcode::Case | Opcode::CaseStrict) {
                ip += 1
            }
            if ip == start {
                ip += 1
            }
        }
        out
    }
    #[inline]
    fn site(&self, ip: usize) -> Option<&Chain> {
        match self.tables.as_slice() {
            [(start, chain)] => (*start == ip).then_some(chain),
            sites => sites
                .binary_search_by_key(&ip, |(start, _)| *start)
                .ok()
                .map(|i| &sites[i].1),
        }
    }

    pub(crate) fn has_site(&self, ip: usize) -> bool {
        self.site(ip).is_some()
    }

    pub(crate) fn lookup(&self, ip: usize, s: &Zval) -> Option<usize> {
        let c = self.site(ip)?;
        match s {
            Zval::Long(v) if c.strings.is_empty() || c.strict => {
                Some(c.ints.get(*v).map_or(c.miss, |target| target as usize))
            }
            Zval::Str(v) if c.ints.is_empty() || c.strict => {
                Some(c.strings.get(v).map_or(c.miss, |target| target as usize))
            }
            _ => None,
        }
    }
    pub(crate) fn heap_size(&self) -> usize {
        self.tables.capacity() * std::mem::size_of::<(usize, Chain)>()
            + self
                .tables
                .iter()
                .map(|(_, c)| c.ints.heap_size() + c.strings.heap_size())
                .sum::<usize>()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.tables.is_empty()
    }
}

impl Measure for CaseDispatch {
    fn measure<'tree>(&'tree self, heap: &mut Footprint<'tree>) {
        // The Arc wrapper is charged by php_ast's retained walker; this is the
        // allocation owned by the dispatch table itself.
        heap.add_bytes(self.heap_size());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(code: Opcode, op1: Operand, op2: Operand, result: Operand, jmp: u32) -> Op {
        Op {
            code,
            op1,
            op2,
            result,
            ext: 0,
            jmp,
            line: 0,
        }
    }

    fn chain(strict: bool, labels: &[Zval]) -> CaseDispatch {
        let mut ops = Vec::new();
        let target = (labels.len() * 2) as u32;
        let code = if strict {
            Opcode::CaseStrict
        } else {
            Opcode::Case
        };
        for (i, _) in labels.iter().enumerate() {
            ops.push(op(
                code,
                Operand::Cv(0),
                Operand::Const(i as u32),
                Operand::Tmp(0),
                target,
            ));
            ops.push(op(
                Opcode::JmpNz,
                Operand::Tmp(0),
                Operand::Unused,
                Operand::Unused,
                target + 1 + i as u32,
            ));
        }
        ops.resize(
            ops.len() + 1 + labels.len(),
            op(
                Opcode::Nop,
                Operand::Unused,
                Operand::Unused,
                Operand::Unused,
                0,
            ),
        );
        CaseDispatch::build(&ops, labels)
    }

    #[test]
    fn mixed_loose_labels_reject_table() {
        let d = chain(
            false,
            &[
                Zval::Long(1),
                Zval::Str("a".into()),
                Zval::Long(2),
                Zval::Long(3),
                Zval::Long(4),
                Zval::Long(5),
            ],
        );
        assert!(d.tables.is_empty());
    }

    #[test]
    fn numeric_float_labels_are_not_string_keys() {
        assert!(crate::vm::ops::is_numeric_string(b"1e0"));
        assert!(crate::vm::ops::is_numeric_string(b"1.0"));
    }

    #[test]
    fn same_type_miss_returns_chain_end_and_other_type_falls_back() {
        let d = chain(
            false,
            &[
                Zval::Long(1),
                Zval::Long(2),
                Zval::Long(3),
                Zval::Long(4),
                Zval::Long(5),
                Zval::Long(6),
            ],
        );
        assert_eq!(d.lookup(0, &Zval::Long(99)), Some(12));
        assert_eq!(d.lookup(0, &Zval::Str("99".into())), None);
    }

    #[test]
    fn strict_table_requires_eight_labels_and_supports_mixed_types() {
        let short = chain(
            true,
            &[
                Zval::Long(1),
                Zval::Str("a".into()),
                Zval::Long(2),
                Zval::Str("b".into()),
                Zval::Long(3),
                Zval::Str("c".into()),
            ],
        );
        assert!(short.tables.is_empty());
        let full = chain(
            true,
            &[
                Zval::Long(1),
                Zval::Str("a".into()),
                Zval::Long(2),
                Zval::Str("b".into()),
                Zval::Long(3),
                Zval::Str("c".into()),
                Zval::Long(4),
                Zval::Str("d".into()),
            ],
        );
        assert_eq!(full.lookup(0, &Zval::Long(2)), Some(19));
        assert_eq!(full.lookup(0, &Zval::Str("d".into())), Some(24));
    }

    #[test]
    fn duplicate_first_destination_does_not_hide_real_miss() {
        let d = chain(
            false,
            &[
                Zval::Long(1),
                Zval::Long(1),
                Zval::Long(2),
                Zval::Long(3),
                Zval::Long(4),
                Zval::Long(5),
            ],
        );
        assert_eq!(d.lookup(0, &Zval::Long(1)), Some(13));
        assert_eq!(d.lookup(0, &Zval::Long(99)), Some(12));
    }

    #[test]
    fn bounded_ranges_keep_holes_and_signed_extrema() {
        for start in [i64::MIN, -3, i64::MAX - 6] {
            let labels = [0, 1, 1, 3, 4, 6].map(|i| Zval::Long(start + i));
            let d = chain(false, &labels);
            assert!(matches!(d.tables[0].1.ints, IntTargets::Dense { .. }));
            assert_eq!(d.tables[0].1.ints.heap_size(), 7 * 4);
            assert_eq!(d.lookup(0, &Zval::Long(start + 1)), Some(14));
            assert_eq!(d.lookup(0, &Zval::Long(start + 2)), Some(12));
            assert_eq!(d.lookup(0, &Zval::Long(start + 6)), Some(18));
            assert_eq!(
                d.lookup(0, &Zval::Long(if start < 0 { i64::MAX } else { i64::MIN })),
                Some(12)
            );
        }
    }

    #[test]
    fn sparse_keys_do_not_allocate_the_span() {
        let labels = [i64::MIN, -1, 0, 1, 2, i64::MAX].map(Zval::Long);
        let d = chain(false, &labels);
        assert!(matches!(d.tables[0].1.ints, IntTargets::Sparse(_)));
        assert_eq!(d.lookup(0, &Zval::Long(i64::MAX)), Some(18));
        assert_eq!(d.lookup(0, &Zval::Long(i64::MIN)), Some(13));
        assert!(matches!(
            IntTargets::new(4097, 0, 4096, 1),
            IntTargets::Sparse(_)
        ));
    }

    #[test]
    fn loose_numeric_strings_are_rejected() {
        let d = chain(
            false,
            &[
                Zval::Str("1".into()),
                Zval::Str("2".into()),
                Zval::Str("3".into()),
                Zval::Str("4".into()),
                Zval::Str("5".into()),
                Zval::Str("6".into()),
            ],
        );
        assert!(d.tables.is_empty());
    }
}
