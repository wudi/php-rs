//! Parked frames allocated directly on [`crate::kernel::boxed::KernelBox`]
//! (`RequestHeap` slabs), eliminating `Box<Header>` OS allocations and
//! `FixedHeader` TLS accounting on every generator yield/resume.

#![forbid(unsafe_code)]

use super::Frame;
use crate::kernel::boxed::KernelBox;
use std::ops::{Deref, DerefMut};

pub struct OwnedFrame {
    inner: Option<KernelBox<Frame>>,
}

impl OwnedFrame {
    #[inline]
    pub(crate) fn new(frame: Frame) -> Self {
        Self {
            inner: Some(KernelBox::new(frame)),
        }
    }

    #[inline]
    pub(crate) fn take_frame(&mut self) -> Frame {
        self.inner
            .take()
            .expect("initialized parked frame")
            .into_inner()
    }
}

impl Clone for OwnedFrame {
    fn clone(&self) -> Self {
        Self::new((**self).clone())
    }
}

impl Deref for OwnedFrame {
    type Target = Frame;
    #[inline(always)]
    fn deref(&self) -> &Frame {
        self.inner.as_deref().expect("initialized parked frame")
    }
}

impl DerefMut for OwnedFrame {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut Frame {
        self.inner.as_deref_mut().expect("initialized parked frame")
    }
}
