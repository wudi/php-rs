//! Sector-chain traversal and allocation checks for Composite Document Files.

use std::ffi::c_int;

const END_OF_CHAIN: i32 = -2;
const LOOP_LIMIT: usize = 10_000;

/// # Safety
/// If nonempty, the sector table must point to `len` readable 32-bit entries.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_cdf_count_chain(
    table: *const i32,
    len: usize,
    mut sector: i32,
) -> usize {
    if sector == END_OF_CHAIN {
        return 0;
    }
    if len == 0 || sector < 0 {
        return usize::MAX;
    }

    let table = unsafe { std::slice::from_raw_parts(table, len) };
    for visited in 1..=LOOP_LIMIT {
        let Some(&next) = table.get(sector as usize) else {
            return usize::MAX;
        };
        sector = i32::from_le(next);
        if sector < 0 {
            return visited;
        }
    }
    usize::MAX
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn php_rs_cdf_allocation_allowed(count: usize, size: usize) -> c_int {
    count
        .checked_mul(size)
        .is_some_and(|bytes| !crate::mem::overflow_pending() && !crate::mem::demand(bytes))
        .into()
}
