//! Backing allocations and pointer slots for CData views.
use super::native::Library;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap},
    ptr::{self, NonNull},
    rc::{Rc, Weak},
};

#[derive(Default)]
pub(crate) struct State {
    unowned: HashMap<usize, Rc<Allocation>>,
}

impl State {
    pub(super) fn retain(&mut self, address: &Address) {
        self.unowned
            .insert(address.identity(), address.storage.clone());
    }

    pub(super) fn free(&mut self, address: &Address) {
        address.storage.freed.set(true);
        address.storage.pointers.borrow_mut().clear();
        if let Backing::Owned(bytes) = &address.storage.backing {
            *bytes.borrow_mut() = Vec::new();
        }
        self.unowned.remove(&address.identity());
    }
}

struct Allocation {
    backing: Backing,
    pointers: RefCell<BTreeMap<usize, WeakAddress>>,
    freed: Cell<bool>,
    manual: bool,
}

enum Backing {
    Owned(RefCell<Vec<u8>>),
    Code {
        base: NonNull<u8>,
        _library: Option<Rc<Library>>,
    },
    Global {
        base: NonNull<u8>,
        len: usize,
        writable: bool,
        _library: Option<Rc<Library>>,
    },
}

impl Backing {
    fn span(&self) -> (*mut u8, usize) {
        match self {
            Self::Owned(bytes) => {
                let mut bytes = bytes.borrow_mut();
                (bytes.as_mut_ptr(), bytes.len())
            }
            Self::Global { base, len, .. } => (base.as_ptr(), *len),
            Self::Code { base, .. } => (base.as_ptr(), 0),
        }
    }

    fn read<T>(&self, start: usize, size: usize, f: impl FnOnce(&[u8]) -> T) -> Option<T> {
        let end = start.checked_add(size)?;
        match self {
            Self::Owned(bytes) => Some(f(bytes.borrow().get(start..end)?)),
            Self::Global { base, len, .. } if end <= *len => {
                let mut bytes = Vec::new();
                bytes.try_reserve_exact(size).ok()?;
                bytes.resize(size, 0);
                // SAFETY: global storage is supplied by the bound native symbol.
                // The declared span and library owner cover the synchronous copy.
                unsafe {
                    ptr::copy_nonoverlapping(base.as_ptr().add(start), bytes.as_mut_ptr(), size);
                }
                Some(f(&bytes))
            }
            Self::Global { .. } | Self::Code { .. } => None,
        }
    }

    fn put(&self, start: usize, size: usize, f: impl FnOnce(&mut [u8])) -> bool {
        match self {
            Self::Owned(bytes) => {
                let mut bytes = bytes.borrow_mut();
                let Some(end) = start.checked_add(size) else {
                    return false;
                };
                let Some(slice) = bytes.get_mut(start..end) else {
                    return false;
                };
                f(slice);
                true
            }
            Self::Global {
                base,
                writable: true,
                ..
            } => {
                self.read(start, size, |bytes| {
                    let mut bytes = bytes.to_vec();
                    f(&mut bytes);
                    // SAFETY: read validated this range against the symbol's
                    // span. The declaration marks the storage writable.
                    unsafe {
                        ptr::copy_nonoverlapping(bytes.as_ptr(), base.as_ptr().add(start), size);
                    }
                })
                .is_some()
            }
            Self::Global { .. } | Self::Code { .. } => false,
        }
    }
}

#[derive(Clone)]
pub(super) struct Address {
    storage: Rc<Allocation>,
    pub offset: i64,
}

#[derive(Clone)]
struct WeakAddress {
    storage: Weak<Allocation>,
    offset: i64,
}

#[derive(Default)]
pub(super) struct Block {
    pub bytes: Vec<u8>,
    pointers: BTreeMap<usize, WeakAddress>,
}

impl Block {
    pub(super) fn from_bytes(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            ..Self::default()
        }
    }
}

impl Address {
    pub(super) fn native_pointer(&self) -> Option<*mut std::ffi::c_void> {
        if self.freed() {
            return None;
        }
        let offset = usize::try_from(self.offset).ok()?;
        let (base, len) = self.storage.backing.span();
        (offset <= len).then(|| base.wrapping_add(offset).cast())
    }

    pub(super) fn locate(&self, pointer: *mut std::ffi::c_void) -> Option<Self> {
        if self.freed() {
            return None;
        }
        let (base, len) = self.storage.backing.span();
        let offset = (pointer as usize).checked_sub(base as usize)?;
        if offset > len {
            return None;
        }
        Some(Self {
            storage: self.storage.clone(),
            offset: i64::try_from(offset).ok()?,
        })
    }

    pub(super) fn invalidate_changed_pointers(&self) {
        self.storage
            .pointers
            .borrow_mut()
            .retain(|offset, pointer| {
                let Some(target) = pointer.storage.upgrade() else {
                    return false;
                };
                let target = Self {
                    storage: target,
                    offset: pointer.offset,
                };
                let token = target.address_bits().to_ne_bytes();
                self.storage
                    .backing
                    .read(*offset, token.len(), |bytes| bytes == token)
                    == Some(true)
            });
    }

    pub(super) fn allocate(size: usize, manual: bool) -> Option<Self> {
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(size).ok()?;
        bytes.resize(size, 0);
        Some(Self::new(Backing::Owned(RefCell::new(bytes)), manual))
    }

    /// The caller must keep the native symbol valid for the declared span.
    pub(super) unsafe fn global(
        base: NonNull<u8>,
        size: usize,
        writable: bool,
        library: Option<Rc<Library>>,
    ) -> Self {
        Self::new(
            Backing::Global {
                base,
                len: size,
                writable,
                _library: library,
            },
            false,
        )
    }

    pub(super) fn function(base: NonNull<std::ffi::c_void>, library: Option<Rc<Library>>) -> Self {
        Self::new(
            Backing::Code {
                base: base.cast(),
                _library: library,
            },
            false,
        )
    }

    pub(super) fn function_pointer(&self) -> Option<NonNull<std::ffi::c_void>> {
        if self.offset == 0
            && let Backing::Code { base, .. } = &self.storage.backing
        {
            return Some(base.cast());
        }
        None
    }

    pub(super) fn global_library(&self) -> Option<Option<Rc<Library>>> {
        match &self.storage.backing {
            Backing::Global { _library, .. } => Some(_library.clone()),
            _ => None,
        }
    }

    fn new(backing: Backing, manual: bool) -> Self {
        Self {
            storage: Rc::new(Allocation {
                backing,
                pointers: RefCell::new(BTreeMap::new()),
                freed: Cell::new(false),
                manual,
            }),
            offset: 0,
        }
    }

    pub(super) fn identity(&self) -> usize {
        Rc::as_ptr(&self.storage) as usize
    }

    pub(super) fn address_bits(&self) -> usize {
        self.storage
            .backing
            .span()
            .0
            .wrapping_offset(self.offset as isize) as usize
    }

    pub(super) fn freed(&self) -> bool {
        self.storage.freed.get()
    }

    pub(super) fn manually_managed(&self) -> bool {
        self.storage.manual
    }

    pub(super) fn shifted(&self, index: i64, stride: usize) -> Option<Self> {
        Some(Self {
            storage: self.storage.clone(),
            offset: self
                .offset
                .checked_add(index.checked_mul(i64::try_from(stride).ok()?)?)?,
        })
    }

    pub(super) fn remaining(&self) -> Option<usize> {
        if self.freed() {
            return None;
        }
        self.storage
            .backing
            .span()
            .1
            .checked_sub(usize::try_from(self.offset).ok()?)
    }

    pub(super) fn read<T>(&self, size: usize, f: impl FnOnce(&[u8]) -> T) -> Option<T> {
        if self.freed() {
            return None;
        }
        let start = usize::try_from(self.offset).ok()?;
        self.storage.backing.read(start, size, f)
    }

    pub(super) fn snapshot(&self, size: usize) -> Option<Block> {
        let bytes = self.read(size, <[u8]>::to_vec)?;
        let start = usize::try_from(self.offset).ok()?;
        let end = start.checked_add(size)?;
        let pointer_size = size_of::<usize>();
        let pointers = self
            .storage
            .pointers
            .borrow()
            .range(start..end)
            .filter(|(offset, _)| end - **offset >= pointer_size)
            .map(|(offset, pointer)| (offset - start, pointer.clone()))
            .collect();
        Some(Block { bytes, pointers })
    }

    pub(super) fn put(&self, size: usize, f: impl FnOnce(&mut [u8])) -> bool {
        let Some(start) = usize::try_from(self.offset).ok() else {
            return false;
        };
        let Some(end) = start.checked_add(size) else {
            return false;
        };
        if self.freed() {
            return false;
        }
        if !self.storage.backing.put(start, size, f) {
            return false;
        }
        if size != 0 {
            self.storage.pointers.borrow_mut().retain(|offset, _| {
                *offset >= end || offset.saturating_add(size_of::<usize>()) <= start
            });
        }
        true
    }

    pub(super) fn copy_from(&self, block: &Block) -> bool {
        if !self.put(block.bytes.len(), |bytes| {
            bytes.copy_from_slice(&block.bytes)
        }) {
            return false;
        }
        let start = self.offset as usize;
        self.storage.pointers.borrow_mut().extend(
            block
                .pointers
                .iter()
                .map(|(offset, pointer)| (start + offset, pointer.clone())),
        );
        true
    }

    pub(super) fn pointer(&self) -> Option<Self> {
        if self.freed() {
            return None;
        }
        let start = usize::try_from(self.offset).ok()?;
        let pointers = self.storage.pointers.borrow();
        let pointer = pointers.get(&start)?;
        let target = Self {
            storage: pointer.storage.upgrade()?,
            offset: pointer.offset,
        };
        if matches!(self.storage.backing, Backing::Global { .. })
            && self.pointer_bits() != Some(target.address_bits())
        {
            return None;
        }
        Some(target)
    }

    pub(super) fn pointer_bits(&self) -> Option<usize> {
        self.read(size_of::<usize>(), |bytes| {
            usize::from_ne_bytes(bytes.try_into().expect("pointer-sized range"))
        })
    }

    pub(super) fn remember_pointer(&self, target: &Self) {
        if let Ok(start) = usize::try_from(self.offset) {
            self.storage.pointers.borrow_mut().insert(
                start,
                WeakAddress {
                    storage: Rc::downgrade(&target.storage),
                    offset: target.offset,
                },
            );
        }
    }

    pub(super) fn set_pointer(&self, target: Option<&Self>) -> bool {
        let token = target.map_or(0, Address::address_bits);
        let bytes = token.to_ne_bytes();
        if !self.put(bytes.len(), |slot| slot.copy_from_slice(&bytes)) {
            return false;
        }
        if let Some(target) = target {
            self.remember_pointer(target);
        }
        true
    }
}
