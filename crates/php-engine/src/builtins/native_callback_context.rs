//! Ambient context slots used by native callback APIs without call-local userdata.

use std::cell::Cell;
use std::thread::LocalKey;

pub(super) struct Restore<T: Copy + 'static> {
    key: &'static LocalKey<Cell<T>>,
    previous: T,
}

impl<T: Copy> Restore<T> {
    pub(super) fn replace(key: &'static LocalKey<Cell<T>>, value: T) -> Self {
        Self {
            key,
            previous: key.replace(value),
        }
    }
}

impl<T: Copy> Drop for Restore<T> {
    fn drop(&mut self) {
        self.key.set(self.previous);
    }
}

/// Keep an activation's foreign callback routes off TLS while its stack is
/// parked. Each native callback scope resumes on the stack that installed it.
pub(super) fn without_callbacks<T>(switch: impl FnOnce() -> T) -> T {
    let _pdo = Restore::replace(&super::pdo::DB_ERR, std::ptr::null_mut());
    #[cfg(any(feature = "ext-sqlite3", feature = "ext-pdo-sqlite"))]
    let _sqlite = Restore::replace(&super::pdo_sqlite::CB_VM, std::ptr::null_mut());
    #[cfg(feature = "ext-pdo-pgsql")]
    let _pdo_pgsql = Restore::replace(&super::pdo_pgsql::CB_VM, std::ptr::null_mut());
    #[cfg(feature = "ext-pgsql")]
    let _pgsql = Restore::replace(&super::pgsql::CB_VM, std::ptr::null_mut());
    #[cfg(feature = "ext-readline")]
    let _readline = Restore::replace(&super::readline::CUR_VM, std::ptr::null_mut());
    #[cfg(feature = "ext-libxml")]
    let _xml = Restore::replace(&super::xmlrw::CB_VM, std::ptr::null_mut());
    #[cfg(feature = "ext-xsl")]
    let _xsl = Restore::replace(&super::xsl::ACTIVE_VM, std::ptr::null_mut());
    #[cfg(feature = "ext-intl")]
    let _icu = super::intl::uconverter::park_callback();
    switch()
}
