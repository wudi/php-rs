//! Temporary compiler string owners, with PHP storage separate from Rust tickets.

#![forbid(unsafe_code)]

use super::StringHandle;
use crate::byte_buffer::ByteBuffer;
use crate::heap_allocation::{BufferAllocation, StringAllocation};
use std::rc::Rc;

type BufferOwner = Option<Rc<ByteBuffer>>;

/// Each slot retains the original pointer-sized PHP owner. Its ticket is Rust
/// metadata in an excluded sidecar; raw Rc owners never escape this type.
pub(crate) struct StringTable {
    buffers: Vec<BufferOwner>,
    tickets: Vec<Option<StringAllocation>>,
    allocation: BufferAllocation,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(std::mem::size_of::<BufferOwner>() == 8);
    assert!(std::mem::size_of::<Option<StringAllocation>>() == 8);
};

impl StringTable {
    pub(crate) fn new(len: usize) -> Self {
        // Validate both allocations before setting an owner marker. A capacity
        // panic must not claim an allocation made by the panic machinery.
        let stride =
            std::mem::size_of::<BufferOwner>().max(std::mem::size_of::<Option<StringAllocation>>());
        assert!(
            len.checked_mul(stride)
                .is_some_and(|n| n <= isize::MAX as usize),
            "capacity overflow"
        );
        // Build the sidecar first, so no fallible metadata initialization follows
        // an already charged buffer. This pause does not cover string payloads.
        let tickets = {
            let _metadata = crate::mem::pause();
            vec![None; len]
        };
        let allocation = BufferAllocation::new();
        let buffers: Vec<BufferOwner> = {
            let _physical = allocation.physical_scope();
            vec![None; len]
        };
        allocation.changed(0, 0, buffers.as_ptr() as usize, Self::size(&buffers));
        Self {
            buffers,
            tickets,
            allocation,
        }
    }

    fn size(buffers: &Vec<BufferOwner>) -> usize {
        buffers.capacity() * std::mem::size_of::<BufferOwner>()
    }

    pub(crate) fn get_or_insert_with(
        &mut self,
        index: usize,
        build: impl FnOnce() -> StringHandle,
    ) -> StringHandle {
        if self.buffers[index].is_none() {
            let mut handle = build();
            let bytes = handle.bytes.take().expect("live string handle");
            let ticket = std::mem::replace(&mut handle.allocation, StringAllocation::untracked());
            // No fallible operation separates these writes; both vectors have
            // the same fixed length. The consumed handle now drops inertly.
            self.buffers[index] = Some(bytes);
            self.tickets[index] = Some(ticket);
        }
        StringHandle {
            bytes: self.buffers[index].clone(),
            allocation: self.tickets[index]
                .as_ref()
                .expect("live string ticket")
                .clone(),
        }
    }
}

impl Drop for StringTable {
    fn drop(&mut self) {
        // Reconstitute each ordinary owner before dropping it. This retains the
        // final-owner policy and entry order of Vec<StringHandle>::drop.
        for (bytes, ticket) in self.buffers.iter_mut().zip(&mut self.tickets) {
            if let Some(bytes) = bytes.take() {
                drop(StringHandle {
                    bytes: Some(bytes),
                    allocation: ticket.take().expect("live string ticket"),
                });
            }
        }
        let buffers = std::mem::take(&mut self.buffers);
        let pointer = buffers.as_ptr() as usize;
        let size = Self::size(&buffers);
        drop(buffers);
        self.allocation.changed(pointer, size, 0, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zval::ZStr;

    #[test]
    fn php_storage_keeps_the_pointer_sized_request_and_releases_it() {
        crate::mem::reset_request();
        crate::mem::calibrate();
        for len in [0, 17, 128, 1024] {
            let before = crate::mem::usage_now();
            let original = vec![None::<Rc<Vec<u8>>>; len];
            let expected = crate::mem::usage_now() - before;
            drop(original);
            assert_eq!(crate::mem::usage_now(), before);
            let table = StringTable::new(len);
            assert_eq!(crate::mem::usage_now() - before, expected);
            drop(table);
            assert_eq!(crate::mem::usage_now(), before);
        }
    }

    #[test]
    fn lazy_owners_keep_identity_flags_and_payload_until_last_escape_drops() {
        crate::mem::calibrate();
        let before = crate::mem::usage_now();
        let mut table = StringTable::new(2);
        let original = ZStr::finit_fast(vec![b'a']);
        let first = table.get_or_insert_with(1, || original.rc());
        assert_eq!(first.allocation.metadata(), 3);
        let view = ZStr::from_template(first, false, false);
        let second = table.get_or_insert_with(1, || panic!("initialized twice"));
        assert_eq!(second.allocation.metadata(), 3);
        assert_eq!(second.rc_count(), 4);
        assert!(StringHandle::ptr_eq(&view.rc(), &second));
        drop(view);
        drop(original);
        drop(table);
        assert_eq!(second.as_bytes(), b"a");
        assert_eq!(second.rc_count(), 1);
        drop(second);
        assert_eq!(crate::mem::usage_now(), before);
    }

    #[test]
    fn failed_initialization_can_retry_and_invalid_indices_do_not_initialize() {
        let mut table = StringTable::new(1);
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            table.get_or_insert_with(0, || panic!("initializer failed"));
        }));
        assert!(failed.is_err());
        let mut called = false;
        let invalid = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            table.get_or_insert_with(1, || {
                called = true;
                StringHandle::from_slice(b"not built")
            });
        }));
        assert!(invalid.is_err());
        assert!(!called);
        let handle = table.get_or_insert_with(0, || StringHandle::from_slice(b"retried"));
        drop(table);
        assert_eq!(handle.as_bytes(), b"retried");
        assert_eq!(handle.rc_count(), 1);
    }

    #[test]
    fn retired_table_and_payload_cannot_debit_a_new_request() {
        crate::mem::reset_request();
        let mut old = StringTable::new(1024);
        drop(old.get_or_insert_with(0, || StringHandle::from_slice(b"old")));
        crate::mem::reset_request();
        crate::mem::calibrate();
        let before = crate::mem::usage_now();
        let current = StringTable::new(1024);
        let live = crate::mem::usage_now();
        assert!(live > before);
        drop(old);
        assert_eq!(crate::mem::usage_now(), live);
        drop(current);
        assert_eq!(crate::mem::usage_now(), before);
    }
}
