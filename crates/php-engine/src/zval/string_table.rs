//! Temporary compiler string owners backed by [`StringHandle`].

#![forbid(unsafe_code)]

use super::StringHandle;

pub(crate) struct StringTable {
    entries: Vec<Option<StringHandle>>,
}

impl StringTable {
    pub(crate) fn new(len: usize) -> Self {
        let _metadata = crate::mem::pause();
        Self {
            entries: vec![None; len],
        }
    }

    pub(crate) fn get_or_insert_with(
        &mut self,
        index: usize,
        build: impl FnOnce() -> StringHandle,
    ) -> StringHandle {
        if self.entries[index].is_none() {
            self.entries[index] = Some(build());
        }
        self.entries[index]
            .as_ref()
            .expect("live string handle")
            .clone()
    }
}
