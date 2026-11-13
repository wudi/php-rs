//! Historical and recurring offsets from ICU's zoneinfo64 resource.

use std::collections::HashMap;
use std::sync::LazyLock;

const MILLIS_PER_DAY: f64 = 86_400_000.0;
const UNIX_EPOCH_SDN: i64 = 2_440_588;

#[derive(Clone, Copy)]
struct Offset {
    raw: i32,
    dst: i32,
}

impl Offset {
    fn millis(self) -> (i32, i32) {
        (self.raw * 1000, self.dst * 1000)
    }
}

struct History {
    initial: Offset,
    transitions: Vec<(i64, Offset)>,
    recurring: Option<Recurring>,
}

struct Recurring {
    first: i64,
    offset: Offset,
    start: Rule,
    end: Rule,
}

struct Rule {
    month: i32,
    day: i32,
    weekday: i32,
    second: i32,
    mode: i32,
}

impl Rule {
    fn read(fields: &mut impl Iterator<Item = i32>) -> Self {
        Self {
            month: fields.next().unwrap() + 1,
            day: fields.next().unwrap(),
            weekday: fields.next().unwrap(),
            second: fields.next().unwrap(),
            mode: fields.next().unwrap(),
        }
    }

    fn reached(&self, day: i64, millis: f64, year: i32) -> bool {
        use crate::builtins::calendar::{gregorian_to_sdn, sdn_to_gregorian};

        let (adjusted_year, month, date) = sdn_to_gregorian(day + UNIX_EPOCH_SDN);
        match (adjusted_year, month).cmp(&(year, self.month)) {
            std::cmp::Ordering::Less => return false,
            std::cmp::Ordering::Greater => return true,
            std::cmp::Ordering::Equal => {}
        }

        let first = gregorian_to_sdn(year, month, 1);
        let last = gregorian_to_sdn(year + i32::from(month == 12), month % 12 + 1, 1);
        let length = (last - first) as i32;
        let weekday = |date: i32| ((first + i64::from(date)) % 7) as i32 + 1;
        let day = self.day.abs().min(length);
        let target = self.weekday.abs();
        let rule_day = match (self.weekday, self.day) {
            (0, _) => day,
            (1.., 1..) => 1 + (day - 1) * 7 + (target - weekday(1)).rem_euclid(7),
            (1.., _) => length - (day - 1) * 7 - (weekday(length) - target).rem_euclid(7),
            (_, 1..) => day + (target - weekday(day)).rem_euclid(7),
            _ => day - (weekday(day) - target).rem_euclid(7),
        };
        date > rule_day || (date == rule_day && millis >= f64::from(self.second * 1000))
    }
}

type ZoneData = (
    HashMap<&'static str, History>,
    HashMap<&'static str, &'static str>,
);

static DATA: LazyLock<ZoneData> = LazyLock::new(|| {
    let mut zones = HashMap::new();
    let mut aliases = HashMap::new();
    for row in include_str!("timezone_offsets.txt").lines().skip(3) {
        let mut fields = row.split('\t');
        let id = fields.next().unwrap();
        let initial = fields.next().unwrap();
        let Some((raw, dst)) = initial.split_once(',') else {
            aliases.insert(id, initial);
            continue;
        };
        let initial = Offset {
            raw: raw.parse().unwrap(),
            dst: dst.parse().unwrap(),
        };
        let recurring = fields
            .next()
            .filter(|field| !field.is_empty())
            .map(|recurring| {
                let (first, rules) = recurring.split_once(',').unwrap();
                let mut fields = rules.split(',').map(|field| field.parse().unwrap());
                let raw = fields.next().unwrap();
                let start = Rule::read(&mut fields);
                let end = Rule::read(&mut fields);
                let dst = fields.next().unwrap();
                Recurring {
                    first: first.parse().unwrap(),
                    offset: Offset { raw, dst },
                    start,
                    end,
                }
            });
        let transitions = fields
            .next()
            .unwrap_or_default()
            .split_terminator(';')
            .map(|entry| {
                let (at, offsets) = entry.split_once(',').unwrap();
                let (raw, dst) = offsets.split_once(',').unwrap();
                (
                    at.parse().unwrap(),
                    Offset {
                        raw: raw.parse().unwrap(),
                        dst: dst.parse().unwrap(),
                    },
                )
            })
            .collect();
        zones.insert(
            id,
            History {
                initial,
                transitions,
                recurring,
            },
        );
    }
    (zones, aliases)
});

/// ICU's civil date conversion uses a signed 32-bit day count and then
/// changes the epoch from 1970 to 1 CE.
fn checked_day(date: f64) -> Option<i64> {
    let day = (date / MILLIS_PER_DAY).floor();
    let last = f64::from(i32::MAX) - 719_162.0;
    if day < f64::from(i32::MIN) || day > last {
        return None;
    }
    Some(day as i64)
}

pub(super) fn fixed(date: f64, local: bool, raw: i32) -> Option<(i32, i32)> {
    checked_day(if local { date } else { date + f64::from(raw) })?;
    Some((raw, 0))
}

impl Recurring {
    fn offset_at(&self, date: f64, local: bool) -> Option<(i32, i32)> {
        let (raw, savings) = self.offset.millis();
        let savings = if savings == 0 { 3_600_000 } else { savings };
        let standard_date = if local { date } else { date + f64::from(raw) };
        let dst_at = |standard_date: f64| {
            let day = checked_day(standard_date)?;
            if self.start.day == 0 || self.end.day == 0 {
                return Some(0);
            }
            let (year, _, _) = crate::builtins::calendar::sdn_to_gregorian(day + UNIX_EPOCH_SDN);
            let reached = |rule: &Rule, is_end: bool| {
                let delta = match rule.mode {
                    2 => -raw,              // UTC
                    0 if is_end => savings, // wall time
                    _ => 0,                 // standard time, or wall time before DST begins
                };
                let millis = standard_date.floor() - day as f64 * MILLIS_PER_DAY;
                let shifted = millis + f64::from(delta);
                let shift_days = (shifted / MILLIS_PER_DAY).floor();
                rule.reached(
                    day + shift_days as i64,
                    shifted - shift_days * MILLIS_PER_DAY,
                    year,
                )
            };
            let after_start = reached(&self.start, false);
            let before_end = !reached(&self.end, true);
            let in_dst = if self.start.month > self.end.month {
                after_start || before_end
            } else {
                after_start && before_end
            };
            Some(if in_dst { savings } else { 0 })
        };
        let mut dst = dst_at(standard_date)?;
        if local && dst != 0 {
            dst = dst_at(standard_date - f64::from(dst))?;
        }
        Some((raw, dst))
    }
}

pub(super) fn named(id: &str, date: f64, local: bool) -> Option<Option<(i32, i32)>> {
    let (zones, aliases) = &*DATA;
    let zone = zones.get(aliases.get(id).copied().unwrap_or(id))?;
    if let Some(rule) = &zone.recurring
        && date >= rule.first as f64 * 1000.0
    {
        return Some(rule.offset_at(date, local));
    }

    let seconds = (date / 1000.0).floor();
    for &(at, offset) in zone.transitions.iter().rev() {
        let mut boundary = at;
        if local {
            // For a gap, use the former offset up to the end of the gap.
            // For an overlap, use the latter offset from its beginning.
            boundary += i64::from(offset.raw + offset.dst);
        }
        if seconds >= boundary as f64 {
            return Some(Some(offset.millis()));
        }
    }
    Some(Some(zone.initial.millis()))
}
