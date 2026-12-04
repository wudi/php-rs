//! ext/calendar: Julian day conversions for the Gregorian, Julian, Jewish and
//! French republican calendars (ext/calendar/{gregor,julian,jewish,french,
//! dow,easter,cal_unix,calendar}.c).

use super::{arg, has_arg};
use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

const CAL_JULIAN: i64 = 1;
const CAL_JEWISH: i64 = 2;
const CAL_FRENCH: i64 = 3;
const CAL_NUM_CALS: i64 = 4;

const CAL_DOW_DAYNO: i64 = 0;
const CAL_DOW_LONG: i64 = 1;
const CAL_DOW_SHORT: i64 = 2;

const CAL_MONTH_GREGORIAN_LONG: i64 = 1;
const CAL_MONTH_JULIAN_SHORT: i64 = 2;
const CAL_MONTH_JULIAN_LONG: i64 = 3;
const CAL_MONTH_JEWISH: i64 = 4;
const CAL_MONTH_FRENCH: i64 = 5;

const CAL_EASTER_DEFAULT: i64 = 0;
const CAL_EASTER_ROMAN: i64 = 1;
const CAL_EASTER_ALWAYS_GREGORIAN: i64 = 2;
const CAL_EASTER_ALWAYS_JULIAN: i64 = 3;

const CAL_JEWISH_ADD_ALAFIM_GERESH: i64 = 0x2;
const CAL_JEWISH_ADD_ALAFIM: i64 = 0x4;
const CAL_JEWISH_ADD_GERESHAYIM: i64 = 0x8;

const MONTH_NAME_SHORT: [&str; 13] = [
    "", "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const MONTH_NAME_LONG: [&str; 13] = [
    "",
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAY_NAME_SHORT: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const DAY_NAME_LONG: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

// gregor.c
const GREGOR_SDN_OFFSET: i64 = 32045;
const DAYS_PER_5_MONTHS: i64 = 153;
const DAYS_PER_4_YEARS: i64 = 1461;
const DAYS_PER_400_YEARS: i64 = 146097;

pub(super) fn sdn_to_gregorian(sdn: i64) -> (i32, i32, i32) {
    if sdn <= 0 || sdn > (i64::MAX - 4 * GREGOR_SDN_OFFSET) / 4 {
        return (0, 0, 0);
    }
    let mut temp = (sdn + GREGOR_SDN_OFFSET) * 4 - 1;
    if temp < 0 || temp / DAYS_PER_400_YEARS > i32::MAX as i64 {
        return (0, 0, 0);
    }
    let century = (temp / DAYS_PER_400_YEARS) as i32;
    temp = ((temp % DAYS_PER_400_YEARS) / 4) * 4 + 3;
    if century as i64 > (i32::MAX as i64 / 100) - (temp / DAYS_PER_4_YEARS) {
        return (0, 0, 0);
    }
    let mut year = century * 100 + (temp / DAYS_PER_4_YEARS) as i32;
    let day_of_year = (temp % DAYS_PER_4_YEARS) / 4 + 1;
    temp = day_of_year * 5 - 3;
    let mut month = (temp / DAYS_PER_5_MONTHS) as i32;
    let day = (temp % DAYS_PER_5_MONTHS) / 5 + 1;
    if month < 10 {
        month += 3;
    } else {
        year += 1;
        month -= 9;
    }
    year -= 4800;
    if year <= 0 {
        year -= 1;
    }
    (year, month, day as i32)
}

pub(super) fn gregorian_to_sdn(year: i32, month: i32, day: i32) -> i64 {
    if year == 0
        || !(-4714..=i32::MAX - 4800).contains(&year)
        || month <= 0
        || month > 12
        || day <= 0
        || day > 31
    {
        return 0;
    }
    if year == -4714 {
        if month < 11 {
            return 0;
        }
        if month == 11 && day < 25 {
            return 0;
        }
    }
    let mut y: i64 = if year < 0 {
        year as i64 + 4801
    } else {
        year as i64 + 4800
    };
    let m: i64 = if month > 2 {
        (month - 3) as i64
    } else {
        y -= 1;
        (month + 9) as i64
    };
    ((y / 100) * DAYS_PER_400_YEARS) / 4
        + ((y % 100) * DAYS_PER_4_YEARS) / 4
        + (m * DAYS_PER_5_MONTHS + 2) / 5
        + day as i64
        - GREGOR_SDN_OFFSET
}

// julian.c
const JULIAN_SDN_OFFSET: i64 = 32083;

fn sdn_to_julian(sdn: i64) -> (i32, i32, i32) {
    if sdn <= 0 || !(i64::MIN / 4..=(i64::MAX - JULIAN_SDN_OFFSET * 4 + 1) / 4).contains(&sdn) {
        return (0, 0, 0);
    }
    let mut temp = sdn * 4 + (JULIAN_SDN_OFFSET * 4 - 1);
    let yearl = temp / DAYS_PER_4_YEARS;
    if yearl > i32::MAX as i64 || yearl < i32::MIN as i64 {
        return (0, 0, 0);
    }
    let mut year = yearl as i32;
    let day_of_year = (temp % DAYS_PER_4_YEARS) / 4 + 1;
    temp = day_of_year * 5 - 3;
    let mut month = (temp / DAYS_PER_5_MONTHS) as i32;
    let day = (temp % DAYS_PER_5_MONTHS) / 5 + 1;
    if month < 10 {
        month += 3;
    } else {
        year += 1;
        month -= 9;
    }
    year -= 4800;
    if year <= 0 {
        year -= 1;
    }
    (year, month, day as i32)
}

fn julian_to_sdn(year: i32, month: i32, day: i32) -> i64 {
    if year == 0
        || !(-4713..=i32::MAX - 4800).contains(&year)
        || month <= 0
        || month > 12
        || day <= 0
        || day > 31
    {
        return 0;
    }
    if year == -4713 && month == 1 && day == 1 {
        return 0;
    }
    let mut y: i64 = if year < 0 {
        year as i64 + 4801
    } else {
        year as i64 + 4800
    };
    let m: i64 = if month > 2 {
        (month - 3) as i64
    } else {
        y -= 1;
        (month + 9) as i64
    };
    (y * DAYS_PER_4_YEARS) / 4 + (m * DAYS_PER_5_MONTHS + 2) / 5 + day as i64 - JULIAN_SDN_OFFSET
}

// french.c
const FRENCH_SDN_OFFSET: i64 = 2375474;
const FIRST_VALID: i64 = 2375840;
const LAST_VALID: i64 = 2380952;
const DAYS_PER_MONTH: i64 = 30;
const FRENCH_MONTH_NAME: [&str; 14] = [
    "",
    "Vendemiaire",
    "Brumaire",
    "Frimaire",
    "Nivose",
    "Pluviose",
    "Ventose",
    "Germinal",
    "Floreal",
    "Prairial",
    "Messidor",
    "Thermidor",
    "Fructidor",
    "Extra",
];

fn sdn_to_french(sdn: i64) -> (i32, i32, i32) {
    if !(FIRST_VALID..=LAST_VALID).contains(&sdn) {
        return (0, 0, 0);
    }
    let temp = (sdn - FRENCH_SDN_OFFSET) * 4 - 1;
    let year = temp / DAYS_PER_4_YEARS;
    let day_of_year = (temp % DAYS_PER_4_YEARS) / 4;
    let month = day_of_year / DAYS_PER_MONTH + 1;
    let day = day_of_year % DAYS_PER_MONTH + 1;
    (year as i32, month as i32, day as i32)
}

fn french_to_sdn(year: i32, month: i32, day: i32) -> i64 {
    if !(1..=14).contains(&year) || !(1..=13).contains(&month) || !(1..=30).contains(&day) {
        return 0;
    }
    (year as i64 * DAYS_PER_4_YEARS) / 4
        + (month as i64 - 1) * DAYS_PER_MONTH
        + day as i64
        + FRENCH_SDN_OFFSET
}

// dow.c
fn day_of_week(sdn: i64) -> usize {
    ((sdn % 7 + 8) % 7) as usize
}

// jewish.c
const HALAKIM_PER_HOUR: i64 = 1080;
const HALAKIM_PER_DAY: i64 = 25920;
const HALAKIM_PER_LUNAR_CYCLE: i64 = 29 * HALAKIM_PER_DAY + 13753;
const HALAKIM_PER_METONIC_CYCLE: i64 = HALAKIM_PER_LUNAR_CYCLE * (12 * 19 + 7);
const JEWISH_SDN_OFFSET: i64 = 347997;
const JEWISH_SDN_MAX: i64 = 324542846;
const NEW_MOON_OF_CREATION: i64 = 31524;
const NOON: i64 = 18 * HALAKIM_PER_HOUR;
const AM3_11_20: i64 = 9 * HALAKIM_PER_HOUR + 204;
const AM9_32_43: i64 = 15 * HALAKIM_PER_HOUR + 589;

const MONTHS_PER_YEAR: [i32; 19] = [
    12, 12, 13, 12, 12, 13, 12, 13, 12, 12, 13, 12, 12, 13, 12, 12, 13, 12, 13,
];
const YEAR_OFFSET: [i32; 19] = [
    0, 12, 24, 37, 49, 61, 74, 86, 99, 111, 123, 136, 148, 160, 173, 185, 197, 210, 222,
];

const JEWISH_MONTH_NAME_LEAP: [&str; 14] = [
    "", "Tishri", "Heshvan", "Kislev", "Tevet", "Shevat", "Adar I", "Adar II", "Nisan", "Iyyar",
    "Sivan", "Tammuz", "Av", "Elul",
];
const JEWISH_MONTH_NAME: [&str; 14] = [
    "", "Tishri", "Heshvan", "Kislev", "Tevet", "Shevat", "", "Adar", "Nisan", "Iyyar", "Sivan",
    "Tammuz", "Av", "Elul",
];
const JEWISH_MONTH_HEB_NAME_LEAP: [&[u8]; 14] = [
    b"",
    b"\xFA\xF9\xF8\xE9",
    b"\xE7\xF9\xE5\xEF",
    b"\xEB\xF1\xEC\xE5",
    b"\xE8\xE1\xFA",
    b"\xF9\xE1\xE8",
    b"\xE0\xE3\xF8 \xE0'",
    b"\xE0\xE3\xF8 \xE1'",
    b"\xF0\xE9\xF1\xEF",
    b"\xE0\xE9\xE9\xF8",
    b"\xF1\xE9\xE5\xEF",
    b"\xFA\xEE\xE5\xE6",
    b"\xE0\xE1",
    b"\xE0\xEC\xE5\xEC",
];
const JEWISH_MONTH_HEB_NAME: [&[u8]; 14] = [
    b"",
    b"\xFA\xF9\xF8\xE9",
    b"\xE7\xF9\xE5\xEF",
    b"\xEB\xF1\xEC\xE5",
    b"\xE8\xE1\xFA",
    b"\xF9\xE1\xE8",
    b"",
    b"\xE0\xE3\xF8",
    b"\xF0\xE9\xF1\xEF",
    b"\xE0\xE9\xE9\xF8",
    b"\xF1\xE9\xE5\xEF",
    b"\xFA\xEE\xE5\xE6",
    b"\xE0\xE1",
    b"\xE0\xEC\xE5\xEC",
];

fn months_in_jewish_year(year: i32) -> i32 {
    MONTHS_PER_YEAR[((year - 1) % 19) as usize]
}

fn jewish_month_names(year: i32) -> &'static [&'static str; 14] {
    if months_in_jewish_year(year) == 13 {
        &JEWISH_MONTH_NAME_LEAP
    } else {
        &JEWISH_MONTH_NAME
    }
}

fn jewish_month_heb_names(year: i32) -> &'static [&'static [u8]; 14] {
    if months_in_jewish_year(year) == 13 {
        &JEWISH_MONTH_HEB_NAME_LEAP
    } else {
        &JEWISH_MONTH_HEB_NAME
    }
}

fn tishri1(metonic_year: i32, molad_day: i64, molad_halakim: i64) -> i64 {
    let mut tishri1 = molad_day;
    let mut dow = (tishri1 % 7) as i32;
    let leap_year = matches!(metonic_year, 2 | 5 | 7 | 10 | 13 | 16 | 18);
    let last_was_leap_year = matches!(metonic_year, 3 | 6 | 8 | 11 | 14 | 17 | 0);
    if molad_halakim >= NOON
        || (!leap_year && dow == 2 && molad_halakim >= AM3_11_20)
        || (last_was_leap_year && dow == 1 && molad_halakim >= AM9_32_43)
    {
        tishri1 += 1;
        dow += 1;
        if dow == 7 {
            dow = 0;
        }
    }
    if dow == 3 || dow == 5 || dow == 0 {
        tishri1 += 1;
    }
    tishri1
}

fn molad_of_metonic_cycle(metonic_cycle: i32) -> (i64, i64) {
    let chk = metonic_cycle as i64;
    let low = HALAKIM_PER_METONIC_CYCLE & 0xFFFF;
    let high = (HALAKIM_PER_METONIC_CYCLE >> 16) & 0xFFFF;
    let mut r1 = NEW_MOON_OF_CREATION as u64;
    if chk > (i64::MAX - NEW_MOON_OF_CREATION) / low {
        return (0, 0);
    }
    r1 += chk as u64 * low as u64;
    if chk > (i64::MAX - (r1 >> 16) as i64) / high {
        return (0, 0);
    }
    let mut r2 = r1 >> 16;
    r2 += chk as u64 * high as u64;
    let mut d2 = r2 / HALAKIM_PER_DAY as u64;
    r2 -= d2 * HALAKIM_PER_DAY as u64;
    r1 = (r2 << 16) | (r1 & 0xFFFF);
    let d1 = r1 / HALAKIM_PER_DAY as u64;
    r1 -= d1 * HALAKIM_PER_DAY as u64;
    d2 <<= 16;
    ((d2 | d1) as i64, r1 as i64)
}

fn find_tishri_molad(input_day: i64) -> (i32, i32, i64, i64) {
    let mut metonic_cycle = ((input_day + 310) / 6940) as i32;
    let (mut molad_day, mut molad_halakim) = molad_of_metonic_cycle(metonic_cycle);
    while molad_day < input_day - 6940 + 310 {
        metonic_cycle += 1;
        molad_halakim += HALAKIM_PER_METONIC_CYCLE;
        molad_day += molad_halakim / HALAKIM_PER_DAY;
        molad_halakim %= HALAKIM_PER_DAY;
    }
    let mut metonic_year = 0;
    while metonic_year < 18 {
        if molad_day > input_day - 74 {
            break;
        }
        molad_halakim += HALAKIM_PER_LUNAR_CYCLE * MONTHS_PER_YEAR[metonic_year as usize] as i64;
        molad_day += molad_halakim / HALAKIM_PER_DAY;
        molad_halakim %= HALAKIM_PER_DAY;
        metonic_year += 1;
    }
    (metonic_cycle, metonic_year, molad_day, molad_halakim)
}

fn find_start_of_year(year: i32) -> (i64, i64, i64) {
    let metonic_cycle = (year - 1) / 19;
    let metonic_year = (year - 1) % 19;
    let (mut molad_day, mut molad_halakim) = molad_of_metonic_cycle(metonic_cycle);
    molad_halakim += HALAKIM_PER_LUNAR_CYCLE * YEAR_OFFSET[metonic_year as usize] as i64;
    molad_day += molad_halakim / HALAKIM_PER_DAY;
    molad_halakim %= HALAKIM_PER_DAY;
    let t = tishri1(metonic_year, molad_day, molad_halakim);
    (molad_day, molad_halakim, t)
}

fn sdn_to_jewish(sdn: i64) -> (i32, i32, i32) {
    if sdn <= JEWISH_SDN_OFFSET || sdn > JEWISH_SDN_MAX {
        return (0, 0, 0);
    }
    let input_day = sdn - JEWISH_SDN_OFFSET;
    let (metonic_cycle, metonic_year, day, halakim) = find_tishri_molad(input_day);
    let mut t1 = tishri1(metonic_year, day, halakim) as i32;
    let mut day = day;
    let mut halakim = halakim;
    let year;
    let t1_after: i32;
    if input_day >= t1 as i64 {
        year = metonic_cycle * 19 + metonic_year + 1;
        if input_day < t1 as i64 + 59 {
            if input_day < t1 as i64 + 30 {
                return (year, 1, (input_day - t1 as i64 + 1) as i32);
            }
            return (year, 2, (input_day - t1 as i64 - 29) as i32);
        }
        halakim += HALAKIM_PER_LUNAR_CYCLE * MONTHS_PER_YEAR[metonic_year as usize] as i64;
        day += halakim / HALAKIM_PER_DAY;
        halakim %= HALAKIM_PER_DAY;
        t1_after = tishri1((metonic_year + 1) % 19, day, halakim) as i32;
    } else {
        year = metonic_cycle * 19 + metonic_year;
        if input_day >= t1 as i64 - 177 {
            let (month, day) = if input_day > t1 as i64 - 30 {
                (13, input_day - t1 as i64 + 30)
            } else if input_day > t1 as i64 - 60 {
                (12, input_day - t1 as i64 + 60)
            } else if input_day > t1 as i64 - 89 {
                (11, input_day - t1 as i64 + 89)
            } else if input_day > t1 as i64 - 119 {
                (10, input_day - t1 as i64 + 119)
            } else if input_day > t1 as i64 - 148 {
                (9, input_day - t1 as i64 + 148)
            } else {
                (8, input_day - t1 as i64 + 178)
            };
            return (year, month, day as i32);
        } else {
            let mut month;
            let mut pday;
            if MONTHS_PER_YEAR[((year - 1) % 19) as usize] == 13 {
                month = 7;
                pday = input_day - t1 as i64 + 207;
                if pday > 0 {
                    return (year, month, pday as i32);
                }
                month -= 1;
                pday += 30;
                if pday > 0 {
                    return (year, month, pday as i32);
                }
                month -= 1;
                pday += 30;
            } else {
                month = 7;
                pday = input_day - t1 as i64 + 207;
                if pday > 0 {
                    return (year, month, pday as i32);
                }
                month -= 2;
                pday += 30;
            }
            if pday > 0 {
                return (year, month, pday as i32);
            }
            month -= 1;
            pday += 29;
            if pday > 0 {
                return (year, month, pday as i32);
            }
            // Find Tishri 1 of this year.
            t1_after = t1;
            let (_, my, d, h) = find_tishri_molad(day - 365);
            day = d;
            halakim = h;
            t1 = tishri1(my, day, halakim) as i32;
        }
    }
    let year_length = t1_after - t1;
    let mut day = input_day - t1 as i64 - 29;
    if year_length == 355 || year_length == 385 {
        if day <= 30 {
            return (year, 2, day as i32);
        }
        day -= 30;
    } else {
        if day <= 29 {
            return (year, 2, day as i32);
        }
        day -= 29;
    }
    (year, 3, day as i32)
}

fn jewish_to_sdn(year: i32, month: i32, day: i32) -> i64 {
    if year <= 0 || year >= i32::MAX - 1 || day <= 0 || day > 30 {
        return 0;
    }

    let sdn: i64 = match month {
        1 | 2 => {
            let (_, _, t) = find_start_of_year(year);
            if month == 1 {
                t + day as i64 - 1
            } else {
                t + day as i64 + 29
            }
        }
        3 => {
            let (mut molad_day, mut molad_halakim, t) = find_start_of_year(year);
            let metonic_year = (year - 1) % 19;
            molad_halakim +=
                HALAKIM_PER_LUNAR_CYCLE * MONTHS_PER_YEAR[metonic_year as usize] as i64;
            molad_day += molad_halakim / HALAKIM_PER_DAY;
            molad_halakim %= HALAKIM_PER_DAY;
            let t_after = tishri1((metonic_year + 1) % 19, molad_day, molad_halakim);
            let year_length = t_after - t;
            if year_length == 355 || year_length == 385 {
                t + day as i64 + 59
            } else {
                t + day as i64 + 58
            }
        }
        4..=6 => {
            let (_, _, t_after) = find_start_of_year(year + 1);
            let length_of_adar = if MONTHS_PER_YEAR[((year - 1) % 19) as usize] == 12 {
                29
            } else {
                59
            };
            t_after + day as i64
                - length_of_adar
                - if month == 4 {
                    237
                } else if month == 5 {
                    208
                } else {
                    178
                }
        }
        _ => {
            let (_, _, t_after) = find_start_of_year(year + 1);
            let offset = match month {
                7 => 207,
                8 => 178,
                9 => 148,
                10 => 119,
                11 => 89,
                12 => 60,
                13 => 30,
                _ => return 0,
            };
            t_after + day as i64 - offset
        }
    };
    sdn + JEWISH_SDN_OFFSET
}

/// Calendar dispatch order matches cal_conversion_table (calendar.c:61).
fn to_jd(cal: i64, year: i32, month: i32, day: i32) -> i64 {
    match cal {
        CAL_JULIAN => julian_to_sdn(year, month, day),
        CAL_JEWISH => jewish_to_sdn(year, month, day),
        CAL_FRENCH => french_to_sdn(year, month, day),
        _ => gregorian_to_sdn(year, month, day),
    }
}

fn from_jd(cal: i64, jd: i64) -> (i32, i32, i32) {
    match cal {
        CAL_JULIAN => sdn_to_julian(jd),
        CAL_JEWISH => sdn_to_jewish(jd),
        CAL_FRENCH => sdn_to_french(jd),
        _ => sdn_to_gregorian(jd),
    }
}

fn long_arg(args: &CallArgs, i: usize) -> i64 {
    crate::vm::ops::to_long(&arg(args, i))
}

fn cal_days_in_month(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let cal = long_arg(args, 0);
    let month = long_arg(args, 1);
    let year = long_arg(args, 2);
    if !(0..CAL_NUM_CALS).contains(&cal) {
        vm.arg_value_error(1, "must be a valid calendar ID");
        return Zval::Null;
    }
    if month <= 0 || month > i32::MAX as i64 - 1 {
        vm.arg_value_error(2, &format!("must be between 1 and {}", i32::MAX - 1));
        return Zval::Null;
    }
    if year > i32::MAX as i64 - 1 {
        vm.arg_value_error(3, &format!("must be less than {}", i32::MAX - 1));
        return Zval::Null;
    }
    let sdn_start = to_jd(cal, year as i32, month as i32, 1);
    if sdn_start == 0 {
        vm.value_error("Invalid date");
        return Zval::Null;
    }
    let mut sdn_next = to_jd(cal, year as i32, (1 + month) as i32, 1);
    if sdn_next == 0 {
        if year == -1 {
            sdn_next = to_jd(cal, 1, 1, 1);
        } else {
            sdn_next = to_jd(cal, year as i32 + 1, 1, 1);
            if cal == CAL_FRENCH && sdn_next == 0 {
                // The French calendar ends on 0014-13-05.
                sdn_next = 2380953;
            }
        }
    }
    Zval::Long(sdn_next - sdn_start)
}

fn cal_to_jd(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let cal = long_arg(args, 0);
    let month = long_arg(args, 1);
    let day = long_arg(args, 2);
    let year = long_arg(args, 3);
    if !(0..CAL_NUM_CALS).contains(&cal) {
        vm.arg_value_error(1, "must be a valid calendar ID");
        return Zval::Null;
    }
    if month <= 0 || month > i32::MAX as i64 - 1 {
        vm.arg_value_error(2, &format!("must be between 1 and {}", i32::MAX - 1));
        return Zval::Null;
    }
    if day < i32::MIN as i64 || day > i32::MAX as i64 {
        vm.arg_value_error(3, &format!("must be between {} and {}", i32::MIN, i32::MAX));
        return Zval::Null;
    }
    if year > i32::MAX as i64 - 1 {
        vm.arg_value_error(4, &format!("must be less than {}", i32::MAX - 1));
        return Zval::Null;
    }
    Zval::Long(to_jd(cal, year as i32, month as i32, day as i32))
}

fn cal_from_jd(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let jd = long_arg(args, 0);
    let cal = long_arg(args, 1);
    if !(0..CAL_NUM_CALS).contains(&cal) {
        vm.arg_value_error(2, "must be a valid calendar ID");
        return Zval::Null;
    }
    let (year, month, day) = from_jd(cal, jd);
    let mut out = ZArray::new();
    out.set(
        Key::from("date"),
        Zval::str(format!("{month}/{day}/{year}")),
    );
    out.set(Key::from("month"), Zval::Long(month as i64));
    out.set(Key::from("day"), Zval::Long(day as i64));
    out.set(Key::from("year"), Zval::Long(year as i64));
    if cal != CAL_JEWISH || year > 0 {
        let dow = day_of_week(jd);
        out.set(Key::from("dow"), Zval::Long(dow as i64));
        out.set(Key::from("abbrevdayname"), Zval::from(DAY_NAME_SHORT[dow]));
        out.set(Key::from("dayname"), Zval::from(DAY_NAME_LONG[dow]));
    } else {
        out.set(Key::from("dow"), Zval::Null);
        out.set(Key::from("abbrevdayname"), Zval::from(""));
        out.set(Key::from("dayname"), Zval::from(""));
    }
    if cal == CAL_JEWISH {
        let name = if year > 0 {
            jewish_month_names(year)[month as usize]
        } else {
            ""
        };
        out.set(Key::from("abbrevmonth"), Zval::from(name));
        out.set(Key::from("monthname"), Zval::from(name));
    } else {
        let (short, long) = if cal == CAL_FRENCH {
            (&FRENCH_MONTH_NAME[..], &FRENCH_MONTH_NAME[..])
        } else {
            (&MONTH_NAME_SHORT[..], &MONTH_NAME_LONG[..])
        };
        out.set(Key::from("abbrevmonth"), Zval::from(short[month as usize]));
        out.set(Key::from("monthname"), Zval::from(long[month as usize]));
    }
    Zval::arr(out)
}

fn jdtogregorian(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let (year, month, day) = sdn_to_gregorian(long_arg(args, 0));
    Zval::str(format!("{month}/{day}/{year}"))
}

fn gregoriantojd(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let month = long_arg(args, 0) as i32;
    let day = long_arg(args, 1) as i32;
    let year = long_arg(args, 2) as i32;
    Zval::Long(gregorian_to_sdn(year, month, day))
}

fn jdtojulian(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let (year, month, day) = sdn_to_julian(long_arg(args, 0));
    Zval::str(format!("{month}/{day}/{year}"))
}

fn juliantojd(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let month = long_arg(args, 0) as i32;
    let day = long_arg(args, 1) as i32;
    let year = long_arg(args, 2) as i32;
    Zval::Long(julian_to_sdn(year, month, day))
}

fn jdtofrench(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let (year, month, day) = sdn_to_french(long_arg(args, 0));
    Zval::str(format!("{month}/{day}/{year}"))
}

fn frenchtojd(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let month = long_arg(args, 0) as i32;
    let day = long_arg(args, 1) as i32;
    let year = long_arg(args, 2) as i32;
    Zval::Long(french_to_sdn(year, month, day))
}

fn heb_number_to_chars(mut n: i64, fl: i64) -> Option<Vec<u8>> {
    const ALEF_BET: &[u8; 25] =
        b"0\xE0\xE1\xE2\xE3\xE4\xE5\xE6\xE7\xE8\xE9\xEB\xEC\xEE\xF0\xF1\xF2\xF4\xF6\xF7\xF8\xF9\xFA\0\0";
    if !(1..=9999).contains(&n) {
        return None;
    }
    let mut out = Vec::new();
    let mut end_of_alafim = 0usize;
    if n / 1000 != 0 {
        out.push(ALEF_BET[(n / 1000) as usize]);
        if CAL_JEWISH_ADD_ALAFIM_GERESH & fl != 0 {
            out.push(b'\'');
        }
        if CAL_JEWISH_ADD_ALAFIM & fl != 0 {
            out.extend_from_slice(b" \xE0\xEC\xF4\xE9\xED ");
        }
        end_of_alafim = out.len();
        n %= 1000;
    }
    while n >= 400 {
        out.push(ALEF_BET[22]);
        n -= 400;
    }
    if n >= 100 {
        out.push(ALEF_BET[18 + (n / 100) as usize]);
        n %= 100;
    }
    if n == 15 || n == 16 {
        out.push(ALEF_BET[9]);
        out.push(ALEF_BET[(n - 9) as usize]);
    } else {
        if n >= 10 {
            out.push(ALEF_BET[9 + (n / 10) as usize]);
            n %= 10;
        }
        if n > 0 {
            out.push(ALEF_BET[n as usize]);
        }
    }
    if CAL_JEWISH_ADD_GERESHAYIM & fl != 0 {
        match out.len() - end_of_alafim {
            0 => {}
            1 => out.push(b'\''),
            _ => {
                let last = out[out.len() - 1];
                out.push(last);
                let n = out.len();
                out[n - 2] = b'"';
            }
        }
    }
    Some(out)
}

fn jdtojewish(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let jd = long_arg(args, 0);
    let hebrew = has_arg(args, 1) && crate::vm::ops::truthy(&arg(args, 1));
    let flags = long_arg(args, 2);
    let (year, month, day) = sdn_to_jewish(jd);
    if !hebrew {
        return Zval::str(format!("{month}/{day}/{year}"));
    }
    if year <= 0 || year > 9999 {
        vm.value_error("Year out of range (0-9999)");
        return Zval::Null;
    }
    let day_str = heb_number_to_chars(day as i64, flags).unwrap_or_default();
    let year_str = heb_number_to_chars(year as i64, flags).unwrap_or_default();
    let month_name = jewish_month_heb_names(year)[month as usize];
    let mut out = day_str;
    out.push(b' ');
    out.extend_from_slice(month_name);
    out.push(b' ');
    out.extend_from_slice(&year_str);
    Zval::Str(ZStr::new(out))
}

fn jewishtojd(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let month = long_arg(args, 0);
    let day = long_arg(args, 1);
    let year = long_arg(args, 2);
    if year < i32::MIN as i64 || year > i32::MAX as i64 {
        vm.arg_value_error(3, &format!("must be between {} and {}", i32::MIN, i32::MAX));
        return Zval::Null;
    }
    Zval::Long(jewish_to_sdn(year as i32, month as i32, day as i32))
}

fn jddayofweek(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let day = day_of_week(long_arg(args, 0));
    let mode = if has_arg(args, 1) {
        long_arg(args, 1)
    } else {
        CAL_DOW_DAYNO
    };
    match mode {
        CAL_DOW_LONG => Zval::from(DAY_NAME_LONG[day]),
        CAL_DOW_SHORT => Zval::from(DAY_NAME_SHORT[day]),
        _ => Zval::Long(day as i64),
    }
}

fn jdmonthname(_vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let jd = long_arg(args, 0);
    let mode = long_arg(args, 1);
    let name = match mode {
        CAL_MONTH_GREGORIAN_LONG => {
            let (_, month, _) = sdn_to_gregorian(jd);
            MONTH_NAME_LONG[month as usize]
        }
        CAL_MONTH_JULIAN_SHORT => {
            let (_, month, _) = sdn_to_julian(jd);
            MONTH_NAME_SHORT[month as usize]
        }
        CAL_MONTH_JULIAN_LONG => {
            let (_, month, _) = sdn_to_julian(jd);
            MONTH_NAME_LONG[month as usize]
        }
        CAL_MONTH_JEWISH => {
            let (year, month, _) = sdn_to_jewish(jd);
            if year > 0 {
                jewish_month_names(year)[month as usize]
            } else {
                ""
            }
        }
        CAL_MONTH_FRENCH => {
            let (_, month, _) = sdn_to_french(jd);
            FRENCH_MONTH_NAME[month as usize]
        }
        _ => {
            let (_, month, _) = sdn_to_gregorian(jd);
            MONTH_NAME_SHORT[month as usize]
        }
    };
    Zval::from(name)
}

fn jdtounix(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let uday = long_arg(args, 0);
    const SECS_PER_DAY: i64 = 24 * 3600;
    if uday < 2440588 || (uday - 2440588) > i64::MAX / SECS_PER_DAY {
        vm.value_error(format!(
            "jday must be between 2440588 and {}",
            i64::MAX / SECS_PER_DAY + 2440588
        ));
        return Zval::Null;
    }
    Zval::Long((uday - 2440588) * SECS_PER_DAY)
}

fn unixtojd(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let ts = if !has_arg(args, 0) || arg(args, 0).is_null() {
        unsafe { libc::time(std::ptr::null_mut()) }
    } else {
        let tl = long_arg(args, 0);
        if tl < 0 {
            vm.arg_value_error(1, "must be greater than or equal to 0");
            return Zval::Null;
        }
        tl as libc::time_t
    };
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&ts, &mut tm) }.is_null() {
        return Zval::Bool(false);
    }
    Zval::Long(gregorian_to_sdn(
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
    ))
}

fn cal_easter(vm: &mut Vm, args: &mut CallArgs, gm: bool) -> Zval {
    let mut year_is_null = true;
    let mut year = 0i64;
    let mut method = CAL_EASTER_DEFAULT;
    if has_arg(args, 0) && !arg(args, 0).is_null() {
        year = long_arg(args, 0);
        year_is_null = false;
    }
    if has_arg(args, 1) {
        method = long_arg(args, 1);
    }
    if year_is_null {
        let t = unsafe { libc::time(std::ptr::null_mut()) };
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
            year = 1900;
        } else {
            year = 1900 + tm.tm_year as i64;
        }
    }
    let max_year = (i64::MAX / 5) * 4;
    if year <= 0 || year > max_year {
        vm.arg_value_error(1, &format!("must be between 1 and {max_year}"));
        return Zval::Null;
    }
    if gm && year < 1970 {
        vm.arg_value_error(1, "must be a year after 1970 (inclusive)");
        return Zval::Null;
    }
    if gm && year > 2000000000 {
        vm.arg_value_error(1, "must be a year before 2.000.000.000 (inclusive)");
        return Zval::Null;
    }
    let golden = year % 19 + 1;
    let (mut dom, mut pfm);
    if (year <= 1582 && method != CAL_EASTER_ALWAYS_GREGORIAN)
        || ((1583..=1752).contains(&year)
            && method != CAL_EASTER_ROMAN
            && method != CAL_EASTER_ALWAYS_GREGORIAN)
        || method == CAL_EASTER_ALWAYS_JULIAN
    {
        dom = (year + year / 4 + 5) % 7;
        if dom < 0 {
            dom += 7;
        }
        pfm = (3 - 11 * golden - 7) % 30;
        if pfm < 0 {
            pfm += 30;
        }
    } else {
        dom = (year + year / 4 - year / 100 + year / 400) % 7;
        if dom < 0 {
            dom += 7;
        }
        let solar = (year - 1600) / 100 - (year - 1600) / 400;
        let lunar = (((year - 1400) / 100) * 8) / 25;
        pfm = (3 - 11 * golden + solar - lunar) % 30;
        if pfm < 0 {
            pfm += 30;
        }
    }
    if pfm == 29 || (pfm == 28 && golden > 11) {
        pfm -= 1;
    }
    let mut tmp = (4 - pfm - dom) % 7;
    if tmp < 0 {
        tmp += 7;
    }
    let easter = pfm + tmp + 1;
    if gm {
        let mut te: libc::tm = unsafe { std::mem::zeroed() };
        te.tm_isdst = -1;
        te.tm_year = (year - 1900) as libc::c_int;
        te.tm_sec = 0;
        te.tm_min = 0;
        te.tm_hour = 0;
        if easter < 11 {
            te.tm_mon = 2;
            te.tm_mday = (easter + 21) as libc::c_int;
        } else {
            te.tm_mon = 3;
            te.tm_mday = (easter - 10) as libc::c_int;
        }
        Zval::Long(unsafe { libc::mktime(&mut te) } as i64)
    } else {
        Zval::Long(easter)
    }
}

fn easter_date(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    cal_easter(vm, args, true)
}

fn easter_days(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    cal_easter(vm, args, false)
}

fn cal_info_one(cal: i64) -> Zval {
    let (long, short, num_months, max_days, name, symbol): (
        &[&str],
        &[&str],
        i64,
        i64,
        &str,
        &str,
    ) = match cal {
        CAL_JULIAN => (
            &MONTH_NAME_LONG,
            &MONTH_NAME_SHORT,
            12,
            31,
            "Julian",
            "CAL_JULIAN",
        ),
        CAL_JEWISH => (
            &JEWISH_MONTH_NAME_LEAP,
            &JEWISH_MONTH_NAME_LEAP,
            13,
            30,
            "Jewish",
            "CAL_JEWISH",
        ),
        CAL_FRENCH => (
            &FRENCH_MONTH_NAME,
            &FRENCH_MONTH_NAME,
            13,
            30,
            "French",
            "CAL_FRENCH",
        ),
        _ => (
            &MONTH_NAME_LONG,
            &MONTH_NAME_SHORT,
            12,
            31,
            "Gregorian",
            "CAL_GREGORIAN",
        ),
    };
    let mut months = ZArray::new();
    let mut abbrev = ZArray::new();
    for i in 1..=num_months {
        months.set(Key::Int(i), Zval::from(long[i as usize]));
        abbrev.set(Key::Int(i), Zval::from(short[i as usize]));
    }
    let mut out = ZArray::new();
    out.set(Key::from("months"), Zval::arr(months));
    out.set(Key::from("abbrevmonths"), Zval::arr(abbrev));
    out.set(Key::from("maxdaysinmonth"), Zval::Long(max_days));
    out.set(Key::from("calname"), Zval::from(name));
    out.set(Key::from("calsymbol"), Zval::from(symbol));
    Zval::arr(out)
}

fn cal_info(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let cal = if has_arg(args, 0) {
        long_arg(args, 0)
    } else {
        -1
    };
    if cal == -1 {
        let mut out = ZArray::new();
        for i in 0..CAL_NUM_CALS {
            out.set(Key::Int(i), cal_info_one(i));
        }
        return Zval::arr(out);
    }
    if !(0..CAL_NUM_CALS).contains(&cal) {
        vm.arg_value_error(1, "must be a valid calendar ID");
        return Zval::Null;
    }
    cal_info_one(cal)
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("calendar", cal_days_in_month(
        php_param!(calendar: int),
        php_param!(month: int),
        php_param!(year: int)
    ) -> int),
    php_function!("calendar", cal_from_jd(php_param!(julian_day: int), php_param!(calendar: int)) -> array),
    php_function!("calendar", cal_info(php_param!(calendar: int = ("-1", crate::constexpr::CExpr::Lit(crate::zval::Zval::Long(-1))))) -> array),
    php_function!("calendar", cal_to_jd(
        php_param!(calendar: int),
        php_param!(month: int),
        php_param!(day: int),
        php_param!(year: int)
    ) -> int),
    php_function!("calendar", easter_date(
        php_param!(year: (null|int) = php_default!(null)),
        php_param!(mode: int = php_constant_default!(CAL_EASTER_DEFAULT))
    ) -> int),
    php_function!("calendar", easter_days(
        php_param!(year: (null|int) = php_default!(null)),
        php_param!(mode: int = php_constant_default!(CAL_EASTER_DEFAULT))
    ) -> int),
    php_function!("calendar", frenchtojd(php_param!(month: int), php_param!(day: int), php_param!(year: int)) -> int),
    php_function!("calendar", gregoriantojd(php_param!(month: int), php_param!(day: int), php_param!(year: int)) -> int),
    php_function!("calendar", jddayofweek(
        php_param!(julian_day: int),
        php_param!(mode: int = php_constant_default!(CAL_DOW_DAYNO))
    ) -> (int|string)),
    php_function!("calendar", jdmonthname(php_param!(julian_day: int), php_param!(mode: int)) -> string),
    php_function!("calendar", jdtofrench(php_param!(julian_day: int)) -> string),
    php_function!("calendar", jdtogregorian(php_param!(julian_day: int)) -> string),
    php_function!("calendar", jdtojewish(
        php_param!(julian_day: int),
        php_param!(hebrew: bool = php_default!(false)),
        php_param!(flags: int = php_default!(0))
    ) -> string),
    php_function!("calendar", jdtojulian(php_param!(julian_day: int)) -> string),
    php_function!("calendar", jdtounix(php_param!(julian_day: int)) -> int),
    php_function!("calendar", jewishtojd(php_param!(month: int), php_param!(day: int), php_param!(year: int)) -> int),
    php_function!("calendar", juliantojd(php_param!(month: int), php_param!(day: int), php_param!(year: int)) -> int),
    php_function!("calendar", unixtojd(php_param!(timestamp: (null|int) = php_default!(null))) -> (false|int)),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gregorian_roundtrip() {
        assert_eq!(gregorian_to_sdn(1970, 1, 1), 2440588);
        assert_eq!(sdn_to_gregorian(2440588), (1970, 1, 1));
        assert_eq!(sdn_to_gregorian(1), (-4714, 11, 25));
        assert_eq!(gregorian_to_sdn(-4714, 11, 24), 0);
        assert_eq!(sdn_to_gregorian(i64::MAX), (0, 0, 0));
    }

    #[test]
    fn julian_roundtrip() {
        assert_eq!(julian_to_sdn(1582, 10, 5), 2299161);
        assert_eq!(sdn_to_julian(2440588), (1969, 12, 19));
        assert_eq!(julian_to_sdn(-4713, 1, 1), 0);
    }

    #[test]
    fn jewish_roundtrip() {
        assert_eq!(jewish_to_sdn(5763, 2, 22), 2452576);
        assert_eq!(sdn_to_jewish(374867), (74, 8, 26));
        assert_eq!(sdn_to_jewish(324542846), (887605, 12, 13));
        assert_eq!(sdn_to_jewish(324542847), (0, 0, 0));
    }

    #[test]
    fn french_roundtrip() {
        assert_eq!(french_to_sdn(1, 1, 1), 2375840);
        assert_eq!(sdn_to_french(2376345), (2, 5, 21));
        assert_eq!(sdn_to_french(0), (0, 0, 0));
    }

    #[test]
    fn hebrew_numerals() {
        // 5763 = he + tav + shin + tsadi + bet
        assert_eq!(
            heb_number_to_chars(5763, 0).unwrap(),
            b"\xE4\xFA\xF9\xF1\xE2"
        );
        // tet-zain: the gereshayim quote replaces the second-to-last letter
        assert_eq!(heb_number_to_chars(15, 8).unwrap(), b"\xE8\"\xE5");
        assert_eq!(
            heb_number_to_chars(5763, 2 | 4 | 8).unwrap(),
            b"\xE4' \xE0\xEC\xF4\xE9\xED \xFA\xF9\xF1\"\xE2"
        );
    }

    #[test]
    fn dow() {
        assert_eq!(day_of_week(2440588), 4);
        assert_eq!(day_of_week(-1), 0);
        assert_eq!(day_of_week(-1000), 2);
    }
}
