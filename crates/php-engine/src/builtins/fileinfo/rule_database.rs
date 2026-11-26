//! Typed ownership and checked ranges for loaded magic rule groups.
#![forbid(unsafe_code)]

use super::rule::{EMBEDDED_COUNTS, Rule, embedded_rules};
use std::ops::Range;
use std::rc::Rc;

enum Storage {
    Embedded,
    Owned([Vec<Rule>; 2]),
}

pub(super) struct MagicMap {
    storage: Box<Storage>,
    ranges: [Range<usize>; 2],
}

// This Vec's metadata is still observed by the transitional allocator. Keep
// its existing descriptor stride while moving native payload ownership inside.
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<MagicMap>() == 40);

impl MagicMap {
    pub(super) fn embedded() -> Self {
        let first = EMBEDDED_COUNTS[0] as usize;
        let total = first + EMBEDDED_COUNTS[1] as usize;
        let _pause = crate::mem::pause();
        Self {
            storage: Box::new(Storage::Embedded),
            ranges: [0..first, first..total],
        }
    }

    pub(super) fn owned(rules: [Vec<Rule>; 2]) -> Self {
        let ranges = [0..rules[0].len(), 0..rules[1].len()];
        let _pause = crate::mem::pause();
        Self {
            storage: Box::new(Storage::Owned(rules)),
            ranges,
        }
    }

    fn rules(&self, set: usize) -> &[Rule] {
        let source = match &*self.storage {
            Storage::Embedded => embedded_rules(),
            Storage::Owned(groups) => &groups[set],
        };
        &source[self.ranges[set].clone()]
    }
}

pub(super) struct RuleMaps(pub(super) Vec<MagicMap>);

pub(super) struct RuleGroup {
    owner: Rc<RuleMaps>,
    map: usize,
    set: usize,
    range: Range<usize>,
}

impl RuleGroup {
    pub(super) fn rules(&self) -> &[Rule] {
        &self.owner.0[self.map].rules(self.set)[self.range.clone()]
    }

    pub(super) fn subgroup(&self, range: Range<usize>) -> Self {
        assert!(self.rules().get(range.clone()).is_some());
        Self {
            owner: self.owner.clone(),
            map: self.map,
            set: self.set,
            range: self.range.start + range.start..self.range.start + range.end,
        }
    }
}

pub(super) fn groups(owner: Option<Rc<RuleMaps>>, set: usize) -> impl Iterator<Item = RuleGroup> {
    owner.into_iter().flat_map(move |owner| {
        (0..owner.0.len()).map(move |map| {
            let len = owner.0[map].rules(set).len();
            RuleGroup {
                owner: owner.clone(),
                map,
                set,
                range: 0..len,
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_and_named_subgroup_keep_rules_alive_after_database_replacement() {
        let owner = {
            let _pause = crate::mem::pause();
            let mut named = Rule::ZERO;
            named.kind = 45;
            named.operands[8..12].copy_from_slice(b"old\0");
            let mut child = Rule::ZERO;
            child.level = 1;
            child.kind = 1;
            Rc::new(RuleMaps(vec![MagicMap::owned([
                vec![],
                vec![named, child],
            ])]))
        };
        let mut root = Some(owner);
        let mut snapshot = groups(root.clone(), 1);
        let group = snapshot.next().unwrap();
        let subgroup = group.subgroup(1..2);
        root = None;
        drop(snapshot);
        drop(group);
        assert!(root.is_none());
        assert_eq!(subgroup.rules().len(), 1);
        assert_eq!(subgroup.rules()[0].level, 1);
        assert_eq!(subgroup.rules()[0].kind, 1);
    }

    #[test]
    fn embedded_ranges_split_binary_and_named_sets_without_copying() {
        let map = MagicMap::embedded();
        assert_eq!(map.rules(0).len(), EMBEDDED_COUNTS[0] as usize);
        assert_eq!(map.rules(1).len(), EMBEDDED_COUNTS[1] as usize);
        assert_eq!(map.rules(0).as_ptr(), embedded_rules().as_ptr());
        assert_eq!(
            map.rules(1).as_ptr(),
            embedded_rules()[EMBEDDED_COUNTS[0] as usize..].as_ptr()
        );
    }
}
