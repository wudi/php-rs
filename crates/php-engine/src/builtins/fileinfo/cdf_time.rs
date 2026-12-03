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

#![forbid(unsafe_code)]
use std::io::Write;

const BASE_YEAR: i64 = 1601;
const TICKS_PER_SECOND: i64 = 10_000_000;
const MONTH_DAYS: [i64; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

fn leap_years_through(year: i64) -> i64 {
    year / 4 - year / 100 + year / 400
}

pub(super) fn timestamp_seconds(ticks: i64) -> libc::time_t {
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

    super::format_native::mktime(super::format_native::Calendar {
        year: (year - 1900) as i32,
        month,
        day: day as i32,
        hour: (seconds / 3600 % 24) as i32,
        minute: (seconds / 60 % 60) as i32,
        second: (seconds % 60) as i32,
    })
}

pub(super) fn valid_timestamp(timestamp: libc::time_t) -> bool {
    let max = if size_of::<libc::time_t>() > 4 {
        0x003a_fff4_87cf_i64
    } else {
        i64::from(i32::MAX)
    };
    i128::from(timestamp) <= i128::from(max)
}

pub(super) fn ctime(timestamp: libc::time_t) -> [u8; 128] {
    if valid_timestamp(timestamp)
        && let Some(bytes) = super::format_native::asctime(timestamp, true, false)
    {
        return bytes;
    }
    // The original snprintf limits its fallback to 25 bytes plus NUL.
    let mut text = [0u8; 128];
    let mut output = &mut text[..25];
    if timestamp == 0 {
        let _ = writeln!(output, "*Bad* {:016x}", 0);
    } else {
        let _ = writeln!(output, "*Bad* 0x{:016x}", timestamp as u64);
    }
    text
}

#[cfg(all(test, target_pointer_width = "64"))]
mod tests {
    use super::*;
    #[test]
    fn bad_timestamp_retains_twenty_five_byte_diagnostic_and_nul() {
        assert!(valid_timestamp(0x003a_fff4_87cf));
        assert!(!valid_timestamp(0x003a_fff4_87d0));
        assert!(valid_timestamp(-1));
        let bytes = ctime(i64::MAX);
        assert_eq!(&bytes[..26], b"*Bad* 0x7fffffffffffffff\n\0");
        assert_eq!(&bytes[26..], &[0; 102]);
    }
}
