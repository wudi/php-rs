//! WeakMap entry locations keep only uncharged ownership metadata alive.

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use crate::object::WeakZObj;
use crate::zval::Zval;

pub struct WeakMapData {
    pub(super) body: Rc<RefCell<WeakMapBody>>,
    // Preserve the original Vec-sized native payload allocation.
    _reserved: [usize; 2],
}

pub(super) struct WeakMapBody {
    pub(super) entries: Vec<(WeakZObj, Zval)>,
    // Dense Rust rows retain their original charged allocation. Native bucket
    // offsets remain separate, including holes until Zend would compact them.
    // Empty positions means every row already has its dense native offset.
    positions: Vec<usize>,
    used: usize,
    capacity: usize,
    generation: u64,
    source: Weak<RefCell<Self>>,
}

impl WeakMapData {
    pub(super) fn from_entries(entries: Vec<(WeakZObj, Zval)>) -> Self {
        let used = entries.len();
        // zend_weakmap_clone_obj copies entries into a newly initialized hash,
        // rather than copying the source's spare capacity or deleted buckets.
        let capacity = used
            .checked_next_power_of_two()
            .expect("WeakMap capacity exhausted")
            .max(8);
        let _metadata = crate::mem::pause();
        Self {
            body: Rc::new_cyclic(|source| {
                RefCell::new(WeakMapBody {
                    entries,
                    positions: Vec::new(),
                    used,
                    capacity,
                    generation: 1,
                    source: source.clone(),
                })
            }),
            _reserved: [0; 2],
        }
    }
}

impl WeakMapBody {
    pub(super) fn remove(&mut self, index: usize) -> Zval {
        if self.positions.is_empty() && index + 1 != self.entries.len() {
            let _metadata = crate::mem::pause();
            self.positions.extend(0..self.entries.len());
        }
        let position = if self.positions.is_empty() {
            index
        } else {
            self.positions.remove(index)
        };
        let value = self.entries.remove(index).1;
        if position + 1 == self.used {
            self.used = self
                .positions
                .last()
                .map_or(self.entries.len(), |last| last + 1);
            if self.used == self.entries.len() {
                self.positions.clear();
            }
        }
        value
    }

    pub(super) fn push(&mut self, key: WeakZObj, value: Zval) {
        if self.used == self.capacity {
            // zend_hash_do_fresize: enough holes compact in the same buffer;
            // otherwise a distinct doubled buffer is allocated, then rehashed.
            let len = self.entries.len();
            if self.used <= len + (len >> 5) {
                self.capacity = self
                    .capacity
                    .checked_mul(2)
                    .expect("WeakMap capacity exhausted");
                self.generation = self
                    .generation
                    .checked_add(1)
                    .expect("WeakMap buffer identity exhausted");
            }
            self.positions.clear();
            self.used = len;
        }
        if !self.positions.is_empty() {
            let _metadata = crate::mem::pause();
            self.positions.push(self.used);
        }
        self.used += 1;
        self.entries.push((key, value));
    }

    pub(super) fn purge(&mut self) -> Vec<Zval> {
        let mut removed = Vec::new();
        let mut index = 0;
        while index < self.entries.len() {
            if self.entries[index].0.strong_count() == 0 {
                let value = self.remove(index);
                let _metadata = crate::mem::pause();
                removed.push(value);
            } else {
                index += 1;
            }
        }
        removed
    }

    pub(super) fn location(&self, index: usize) -> WeakMapEntryToken {
        WeakMapEntryToken {
            source: self.source.clone(),
            generation: self.generation,
            position: self.positions.get(index).copied().unwrap_or(index),
        }
    }
}

#[derive(Clone)]
pub(crate) struct WeakMapEntryToken {
    source: Weak<RefCell<WeakMapBody>>,
    generation: u64,
    position: usize,
}

impl WeakMapEntryToken {
    fn index(&self, body: &WeakMapBody) -> Option<usize> {
        if self.generation != body.generation {
            None
        } else if body.positions.is_empty() {
            (self.position < body.entries.len()).then_some(self.position)
        } else {
            body.positions.binary_search(&self.position).ok()
        }
    }

    pub(crate) fn query<R>(&self, read: impl FnOnce(&Zval) -> R) -> Option<R> {
        let source = self.source.upgrade();
        let body = source.as_ref().map(|source| source.borrow());
        let mut read = Some(read);
        let result = body.as_ref().and_then(|body| {
            self.index(body)
                .map(|index| read.take().unwrap()(&body.entries[index].1))
        });
        drop(body);
        drop(source);
        drop(read);
        result
    }

    pub(crate) fn update<R>(&self, update: impl FnOnce(&mut Zval) -> R) -> Option<R> {
        let source = self.source.upgrade();
        let mut body = source.as_ref().map(|source| source.borrow_mut());
        let mut update = Some(update);
        let result = body.as_mut().and_then(|body| {
            self.index(body)
                .map(|index| update.take().unwrap()(&mut body.entries[index].1))
        });
        drop(body);
        drop(source);
        drop(update);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_payload_and_entry_buffer_layouts_are_unchanged() {
        assert_eq!(std::mem::size_of::<WeakMapData>(), 24);
        assert_eq!(std::mem::size_of::<(WeakZObj, Zval)>(), 24);
        assert_eq!(std::mem::size_of::<WeakMapEntryToken>(), 24);
    }

    #[test]
    fn locations_follow_native_offsets_across_rust_buffer_moves_and_holes() {
        let data = WeakMapData::from_entries(vec![
            (WeakZObj::new(), Zval::Long(1)),
            (WeakZObj::new(), Zval::Long(2)),
        ]);
        let first = data.body.borrow_mut().location(0);
        let second = data.body.borrow_mut().location(1);
        data.body.borrow_mut().entries.reserve(1024);
        assert!(matches!(first.query(Zval::clone), Some(Zval::Long(1))));
        drop(data.body.borrow_mut().remove(0));
        assert!(first.query(Zval::clone).is_none());
        assert!(matches!(second.query(Zval::clone), Some(Zval::Long(2))));
        data.body.borrow_mut().push(WeakZObj::new(), Zval::Long(3));
        let third = data.body.borrow_mut().location(1);
        assert!(first.query(Zval::clone).is_none());
        assert!(matches!(third.query(Zval::clone), Some(Zval::Long(3))));
        let old = second
            .update(|value| std::mem::replace(value, Zval::Long(4)))
            .unwrap();
        assert!(matches!(old, Zval::Long(2)));
        drop(data);
        assert!(second.query(Zval::clone).is_none());
    }

    #[test]
    fn native_offset_reuse_and_compaction_preserve_tokens_but_growth_retires_them() {
        let data =
            WeakMapData::from_entries((0..8).map(|i| (WeakZObj::new(), Zval::Long(i))).collect());
        let first = data.body.borrow().location(0);
        let last = data.body.borrow().location(7);
        drop(data.body.borrow_mut().remove(0));
        drop(data.body.borrow_mut().remove(0));
        assert!(first.query(Zval::clone).is_none());
        data.body.borrow_mut().push(WeakZObj::new(), Zval::Long(8));
        assert!(matches!(first.query(Zval::clone), Some(Zval::Long(2))));
        assert!(last.query(Zval::clone).is_none());
        data.body.borrow_mut().push(WeakZObj::new(), Zval::Long(9));
        assert!(matches!(last.query(Zval::clone), Some(Zval::Long(9))));
        data.body.borrow_mut().push(WeakZObj::new(), Zval::Long(10));
        assert!(first.query(Zval::clone).is_none());
        assert!(last.query(Zval::clone).is_none());

        let data = WeakMapData::from_entries(vec![(WeakZObj::new(), Zval::Long(1))]);
        let token = data.body.borrow().location(0);
        drop(data.body.borrow_mut().remove(0));
        data.body.borrow_mut().push(WeakZObj::new(), Zval::Long(2));
        assert!(matches!(token.query(Zval::clone), Some(Zval::Long(2))));
    }

    #[test]
    fn descriptors_do_not_retain_charged_values_or_buffers() {
        crate::mem::calibrate();
        let before = crate::mem::usage_now();
        let data = WeakMapData::from_entries(vec![(WeakZObj::new(), Zval::str(vec![b'x'; 8192]))]);
        let charged = crate::mem::usage_now();
        let token = data.body.borrow_mut().location(0);
        assert_eq!(crate::mem::usage_now(), charged);
        drop(data);
        assert_eq!(crate::mem::usage_now(), before);
        assert!(token.query(Zval::clone).is_none());
    }

    #[test]
    fn replacement_cleanup_reenters_after_the_body_borrow_ends() {
        use crate::object::{Extra, NativeData, ZObj};
        use crate::zval::ZStr;
        use std::cell::Cell;

        struct Reenter {
            token: WeakMapEntryToken,
            seen: Rc<Cell<i64>>,
        }
        impl NativeData for Reenter {
            fn trace(&self, _: &mut dyn FnMut(&Zval)) {}
        }
        impl Drop for Reenter {
            fn drop(&mut self) {
                let old = self
                    .token
                    .update(|value| std::mem::replace(value, Zval::Long(3)))
                    .unwrap();
                let Zval::Long(old) = old else {
                    panic!("replacement must precede cleanup")
                };
                self.seen.set(old);
            }
        }
        let _request = crate::RequestGuard::begin();
        let data = WeakMapData::from_entries(vec![(WeakZObj::new(), Zval::Null)]);
        let token = data.body.borrow_mut().location(0);
        let seen = Rc::new(Cell::new(0));
        let object = ZObj::new(
            crate::class::class_by_id(crate::class::reserve_class_id(&ZStr::from("WeakMapDrop"))),
            Vec::new(),
            Extra::Native(Box::new(Reenter {
                token: token.clone(),
                seen: seen.clone(),
            })),
        );
        data.body.borrow_mut().entries[0].1 = Zval::Obj(object);
        let old = token
            .update(|value| std::mem::replace(value, Zval::Long(2)))
            .unwrap();
        assert_eq!(seen.get(), 0);
        drop(old);
        assert_eq!(seen.get(), 2);
        assert!(matches!(token.query(Zval::clone), Some(Zval::Long(3))));
    }
}
