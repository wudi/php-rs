//! PHP allocation ownership independent of Rust allocator headers.

#![forbid(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

// Transitional compatibility amount: the former 64-byte Reference plus its
// 16-byte Rc header. This is the existing model's request, not sizeof(zend_reference).
const REFERENCE_REQUEST: usize = 80;

static NEXT_ID: AtomicUsize = AtomicUsize::new(1);
static NEXT_EPOCH: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static EPOCH: Cell<u64> = const { Cell::new(0) };
    static LEDGER: RefCell<Ledger> = const {
        RefCell::new(Ledger { records: Vec::new(), free: Vec::new() })
    };
}

struct Ledger {
    records: Vec<Option<Allocation>>,
    free: Vec<u32>,
}

struct Allocation {
    id: usize,
    epoch: u64,
    size: usize,
    raw: bool,
}

fn next_epoch() -> u64 {
    NEXT_EPOCH
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .expect("heap epoch exhausted")
}

fn epoch() -> u64 {
    EPOCH.with(|epoch| {
        let current = epoch.get();
        if current != 0 {
            current
        } else {
            let current = next_epoch();
            epoch.set(current);
            current
        }
    })
}

pub(crate) fn reset_request() {
    EPOCH.with(|epoch| epoch.set(next_epoch()));
}

impl Drop for Allocation {
    fn drop(&mut self) {
        // This reference allocation cannot subtract from a later request heap.
        if self.epoch == epoch() {
            crate::mem::release_owned(self.size, self.raw, self.id);
        }
    }
}

/// A move-only four-byte owner ticket fits Reference's existing tail space.
/// Its last-field Drop releases the PHP charge after the payload and sources.
pub(crate) struct ReferenceAllocation {
    index: u32,
    _thread: PhantomData<Rc<()>>,
}

impl ReferenceAllocation {
    pub(crate) fn new() -> Self {
        let index = if crate::mem::accounting_paused() {
            0
        } else {
            // Odd logical IDs cannot collide with aligned legacy addresses.
            let id = NEXT_ID
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(2))
                .expect("allocation identity exhausted");
            let raw = crate::mem::next_is_raw();
            let record = Allocation {
                id,
                epoch: epoch(),
                size: REFERENCE_REQUEST,
                raw,
            };
            crate::mem::charge_owned(record.size, raw, id);
            let _metadata = crate::mem::pause();
            LEDGER.with(|ledger| {
                let mut ledger = ledger.borrow_mut();
                match ledger.free.pop() {
                    Some(index) => {
                        ledger.records[index as usize - 1] = Some(record);
                        index
                    }
                    None => {
                        let index = u32::try_from(ledger.records.len() + 1)
                            .expect("allocation ledger exhausted");
                        ledger.records.push(Some(record));
                        index
                    }
                }
            })
        };
        Self {
            index,
            _thread: PhantomData,
        }
    }

    pub(crate) fn physical_scope(&self) -> crate::mem::OwnedAllocationScope {
        crate::mem::owned_allocation_scope(self.index != 0)
    }
}

impl Drop for ReferenceAllocation {
    fn drop(&mut self) {
        if self.index == 0 {
            return;
        }
        // TLS destruction already drops any remaining ledger records.
        let record = LEDGER
            .try_with(|ledger| {
                let mut ledger = ledger.borrow_mut();
                let record = ledger.records[self.index as usize - 1]
                    .take()
                    .expect("one allocation ticket per owner");
                let _metadata = crate::mem::pause();
                ledger.free.push(self.index);
                record
            })
            .ok();
        // Accounting and any cleanup happen outside the ledger borrow.
        drop(record);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zval::{ZRef, Zval};

    #[test]
    fn reference_charge_ends_with_payload_even_when_weak_headers_survive() {
        crate::mem::calibrate();
        let before = crate::mem::usage_now();
        let reference = ZRef::new(Zval::Long(1));
        let weak = Rc::downgrade(&reference.0);
        assert!(crate::mem::usage_now() > before);
        drop(reference);
        assert!(weak.upgrade().is_none());
        assert_eq!(crate::mem::usage_now(), before);
        drop(weak);
        assert_eq!(crate::mem::usage_now(), before);
    }

    #[test]
    fn old_request_reference_release_does_not_debit_current_request() {
        let request = crate::RequestGuard::begin();
        let old = ZRef::new(Zval::Long(1));
        drop(request);
        let request = crate::RequestGuard::begin();
        crate::mem::reset_request();
        crate::mem::calibrate();
        let baseline = crate::mem::usage_now();
        let current = ZRef::new(Zval::Long(2));
        let live = crate::mem::usage_now();
        assert!(live > baseline);
        drop(old);
        assert_eq!(crate::mem::usage_now(), live);
        drop(current);
        assert_eq!(crate::mem::usage_now(), baseline);
        drop(request);
    }

    #[test]
    fn reference_layout_and_logical_request_stay_stable() {
        assert_eq!(std::mem::size_of::<ReferenceAllocation>(), 4);
        assert_eq!(std::mem::size_of::<crate::zval::Reference>(), 64);
        assert_eq!(std::mem::size_of::<ZRef>(), 8);
        assert_eq!(REFERENCE_REQUEST, 80);
    }

    #[test]
    fn reference_owners_preserve_paused_and_one_shot_raw_allocation_kinds() {
        crate::mem::calibrate();
        let before = crate::mem::usage_now();
        let excluded = {
            let _compiler = crate::mem::pause();
            ZRef::new(Zval::Null)
        };
        assert_eq!(crate::mem::usage_now(), before);
        drop(excluded);
        assert_eq!(crate::mem::usage_now(), before);

        crate::mem::raw_next();
        let raw = ZRef::new(Zval::Null);
        assert_eq!(crate::mem::usage_now() - before, 40);
        let ordinary = ZRef::new(Zval::Null);
        assert_eq!(crate::mem::usage_now() - before, 40 + 56);
        drop(raw);
        drop(ordinary);
        assert_eq!(crate::mem::usage_now(), before);
    }
}
