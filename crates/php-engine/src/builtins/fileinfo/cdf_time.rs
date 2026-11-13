/*-
 * Copyright (c) 2008 Christos Zoulas
 * All rights reserved.
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions
 * are met:
 * 1. Redistributions of source code must retain the above copyright
 *    notice, this list of conditions and the following disclaimer.
 * 2. Redistributions in binary form must reproduce the above copyright
 *    notice, this list of conditions and the following disclaimer in the
 *    documentation and/or other materials provided with the distribution.
 *
 * THIS SOFTWARE IS PROVIDED BY THE NETBSD FOUNDATION, INC. AND CONTRIBUTORS
 * ``AS IS'' AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED
 * TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR
 * PURPOSE ARE DISCLAIMED.  IN NO EVENT SHALL THE FOUNDATION OR CONTRIBUTORS
 * BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR
 * CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
 * SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
 * INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN
 * CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
 * ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
 * POSSIBILITY OF SUCH DAMAGE.
 */

//! Timestamp conversion for CDF metadata and Windows-date magic rules.

use std::ffi::c_char;
use std::io::Write;

const BASE_YEAR: i64 = 1601;
const TICKS_PER_SECOND: i64 = 10_000_000;
const MONTH_DAYS: [i64; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

fn leap_years_through(year: i64) -> i64 {
    year / 4 - year / 100 + year / 400
}

#[unsafe(no_mangle)]
pub(super) extern "C" fn php_rs_cdf_timestamp_seconds(ticks: i64) -> libc::time_t {
    let seconds = ticks / TICKS_PER_SECOND;
    let days = seconds / 86_400;

    // Preserve libmagic's approximate year and its separate day/month
    // boundary checks. mktime normalizes the resulting local calendar fields.
    let year = BASE_YEAR + days / 365;
    let preceding_days = if year > BASE_YEAR {
        365 * (year - BASE_YEAR) + leap_years_through(year - 1) - leap_years_through(BASE_YEAR - 1)
    } else {
        0
    };
    let mut day = days - preceding_days + 1;
    let mut month = 12;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    for (index, base) in MONTH_DAYS.into_iter().enumerate() {
        let month_days = base + i64::from(index == 1 && leap);
        if day <= month_days {
            month = index as i32;
            if day == month_days {
                day = 0;
            }
            break;
        }
        day -= month_days;
    }

    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = (year - 1900) as i32;
    tm.tm_mon = month;
    tm.tm_mday = day as i32;
    tm.tm_hour = (seconds / 3600 % 24) as i32;
    tm.tm_min = (seconds / 60 % 60) as i32;
    tm.tm_sec = (seconds % 60) as i32;
    unsafe { libc::mktime(&mut tm) }
}

/// # Safety
/// Seconds must point to a readable timestamp. Buffer must point to at
/// least 26 writable bytes disjoint from the timestamp.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn php_rs_cdf_ctime(
    seconds: *const libc::time_t,
    buffer: *mut c_char,
) -> *mut c_char {
    let timestamp = unsafe { seconds.read() };
    let max = if size_of::<libc::time_t>() > 4 {
        0x3aff_f487_cf_i64
    } else {
        i64::from(i32::MAX)
    };
    if i128::from(timestamp) <= i128::from(max) {
        let mut local: libc::tm = unsafe { std::mem::zeroed() };
        if !unsafe { libc::localtime_r(seconds, &mut local) }.is_null()
            && !unsafe { libc::asctime_r(&local, buffer) }.is_null()
        {
            return buffer;
        }
    }

    // The original snprintf limits this diagnostic to 25 bytes plus NUL.
    let mut text = [0u8; 26];
    let mut output = &mut text[..25];
    if timestamp == 0 {
        let _ = write!(output, "*Bad* {:016x}\n", 0);
    } else {
        let _ = write!(output, "*Bad* 0x{:016x}\n", timestamp as u64);
    }
    unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), buffer.cast(), text.len()) };
    buffer
}
