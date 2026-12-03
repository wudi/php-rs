type ConstraintBounds = (Option<(String, bool)>, Option<(String, bool)>);

use std::cmp::Ordering;
use std::sync::LazyLock;

use regex::Regex;

use super::version;

#[derive(Clone)]
struct Bound {
    version: String,
    inclusive: bool,
}

#[derive(Clone, Default)]
struct Interval {
    lower: Option<Bound>,
    upper: Option<Bound>,
    branch: Option<String>,
    excluded: Vec<String>,
    empty: bool,
}

impl Interval {
    fn apply(&mut self, operator: &str, version: String) {
        if matches!(operator, "!=" | "<>") {
            self.excluded.push(version);
            return;
        }
        if version.starts_with("dev-") {
            if !matches!(operator, "=" | "==")
                || self
                    .branch
                    .as_ref()
                    .is_some_and(|branch| *branch != version)
            {
                self.empty = true;
            } else {
                self.branch = Some(version);
            }
            return;
        }
        let bound = Bound {
            version,
            inclusive: !matches!(operator, ">" | "<"),
        };
        if matches!(operator, ">" | ">=" | "=" | "==") {
            update_bound(&mut self.lower, &bound, Ordering::Greater);
        }
        if matches!(operator, "<" | "<=" | "=" | "==") {
            update_bound(&mut self.upper, &bound, Ordering::Less);
        }
    }

    fn intersects(&self, other: &Self) -> bool {
        if self.empty || other.empty {
            return false;
        }
        if let Some(branch) = self.branch.as_ref().or(other.branch.as_ref()) {
            return [self, other].into_iter().all(|range| {
                range.lower.is_none()
                    && range.upper.is_none()
                    && range
                        .branch
                        .as_ref()
                        .is_none_or(|candidate| candidate == branch)
                    && !range.excluded.contains(branch)
            });
        }
        let lower = tighter_bound(self.lower.as_ref(), other.lower.as_ref(), Ordering::Greater);
        let upper = tighter_bound(self.upper.as_ref(), other.upper.as_ref(), Ordering::Less);
        if let (Some(lower), Some(upper)) = (lower, upper) {
            match compare(&lower.version, &upper.version) {
                Ordering::Greater => return false,
                Ordering::Equal => {
                    return lower.inclusive
                        && upper.inclusive
                        && !self
                            .excluded
                            .iter()
                            .chain(&other.excluded)
                            .filter(|excluded| !excluded.starts_with("dev-"))
                            .any(|excluded| compare(excluded, &lower.version) == Ordering::Equal);
                }
                Ordering::Less => {}
            }
        }
        true
    }
}

fn compare(left: &str, right: &str) -> Ordering {
    php_engine::builtins::funcs::version_cmp(left.as_bytes(), right.as_bytes()).cmp(&0)
}

fn tighter_than(candidate: &Bound, previous: &Bound, order: Ordering) -> bool {
    let compared = compare(&candidate.version, &previous.version);
    compared == order || (compared == Ordering::Equal && !candidate.inclusive)
}

fn tighter_bound<'a>(
    previous: Option<&'a Bound>,
    candidate: Option<&'a Bound>,
    order: Ordering,
) -> Option<&'a Bound> {
    candidate
        .filter(|candidate| {
            previous.is_none_or(|previous| tighter_than(candidate, previous, order))
        })
        .or(previous)
}

fn update_bound(target: &mut Option<Bound>, candidate: &Bound, order: Ordering) {
    if target
        .as_ref()
        .is_none_or(|previous| tighter_than(candidate, previous, order))
    {
        *target = Some(candidate.clone());
    }
}

pub(super) fn split_inline_alias(text: &str) -> (&str, Option<&str>) {
    let lower = text.to_ascii_lowercase();
    if let Some(pos) = lower.find(" as ") {
        let source = text[..pos].trim();
        let alias = text[pos + 4..].trim();
        if !alias.is_empty() {
            return (source, Some(alias));
        }
    }
    (text.trim(), None)
}

pub(super) fn split_reference(text: &str) -> (String, Option<String>) {
    let Some(hash) = text.find('#') else {
        return (text.to_owned(), None);
    };
    let before = &text[..hash];
    let after = &text[hash + 1..];
    let (reference, rest) = match after.find(['@', ' ', ',', '|']) {
        Some(end) => (&after[..end], &after[end..]),
        None => (after, ""),
    };
    let reference = reference.trim();
    if reference.is_empty() {
        return (text.to_owned(), None);
    }
    (format!("{before}{rest}"), Some(reference.to_owned()))
}

#[derive(Clone)]
pub(super) struct Constraint(Vec<Interval>);

impl Constraint {
    pub(super) fn parse(text: &str) -> Option<Self> {
        static TERM: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^\s*(?:,\s*)?(>=|<=|!=|<>|==|>|<|=|\^|~)?\s*([^\s,]+)").unwrap()
        });
        static HYPHEN: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^([^\s,]+)\s+-\s+([^\s,]+)$").unwrap());
        let (source, _) = split_inline_alias(text);
        let (cleaned, _) = split_reference(source);
        let text = cleaned.as_str();
        let mut alternatives = Vec::new();
        for alternative in text
            .split('|')
            .map(str::trim)
            .filter(|term| !term.is_empty())
        {
            let mut interval = Interval::default();
            if let Some(parts) = HYPHEN.captures(alternative) {
                interval.apply(">=", lower_version(&parts[1])?);
                let upper = numeric_prefix(&parts[2]);
                if let Some(upper) = upper.filter(|parts| parts.len() < 3) {
                    interval.apply("<", next_version(&upper, upper.len() - 1)?);
                } else {
                    interval.apply("<=", version::normalize(&parts[2])?);
                }
            } else {
                let mut remaining = alternative;
                while !remaining.is_empty() {
                    let captures = TERM.captures(remaining)?;
                    apply_term(
                        &mut interval,
                        captures.get(1).map_or("", |op| op.as_str()),
                        &captures[2],
                    )?;
                    remaining = remaining.get(captures.get(0)?.end()..)?.trim_start();
                }
            }
            alternatives.push(interval);
        }
        (!alternatives.is_empty()).then_some(Self(alternatives))
    }

    pub(super) fn exact(normalized: String) -> Self {
        let mut interval = Interval::default();
        interval.apply("=", normalized);
        Self(vec![interval])
    }

    pub(super) fn has_explicit_branches(&self) -> bool {
        self.0.iter().any(|interval| {
            interval.branch.is_some()
                || interval
                    .excluded
                    .iter()
                    .any(|name| name.starts_with("dev-"))
        })
    }

    // The bump command skips constraints with explicit branch names before
    // comparing the numeric ranges and whether they accept arbitrary branches.
    pub(super) fn equivalent_ranges(&self, other: &Self) -> bool {
        let accepts_branches = |constraint: &Self| {
            constraint
                .0
                .iter()
                .any(|range| !range.empty && range.lower.is_none() && range.upper.is_none())
        };
        if accepts_branches(self) != accepts_branches(other) {
            return false;
        }
        let mut boundaries: Vec<_> = self
            .0
            .iter()
            .chain(&other.0)
            .flat_map(|range| {
                range
                    .lower
                    .iter()
                    .chain(&range.upper)
                    .map(|bound| &bound.version)
                    .chain(&range.excluded)
            })
            .map(String::as_str)
            .collect();
        boundaries.sort_unstable_by(|left, right| compare(left, right));
        boundaries.dedup_by(|left, right| compare(left, right) == Ordering::Equal);
        // Membership is constant inside each gap between consecutive bounds.
        let covers_after = |constraint: &Self, point: Option<&str>| {
            constraint.0.iter().any(|range| {
                !range.empty
                    && range.lower.as_ref().is_none_or(|lower| {
                        point.is_some_and(|point| compare(point, &lower.version) != Ordering::Less)
                    })
                    && range.upper.as_ref().is_none_or(|upper| {
                        point.is_none_or(|point| compare(point, &upper.version) == Ordering::Less)
                    })
            })
        };
        covers_after(self, None) == covers_after(other, None)
            && boundaries.into_iter().all(|point| {
                let exact = Self::exact(point.to_owned());
                self.intersects(&exact) == other.intersects(&exact)
                    && covers_after(self, Some(point)) == covers_after(other, Some(point))
            })
    }

    pub(super) fn bounds(&self) -> ConstraintBounds {
        let mut lower: Option<Bound> = None;
        let mut upper: Option<Bound> = None;
        let mut any_non_empty = false;
        let mut unbounded_low = false;
        let mut unbounded_high = false;
        for interval in &self.0 {
            if interval.empty {
                continue;
            }
            any_non_empty = true;
            if let Some(branch) = &interval.branch {
                let b = Bound {
                    version: branch.clone(),
                    inclusive: true,
                };
                if lower
                    .as_ref()
                    .is_none_or(|prev| compare(&b.version, &prev.version) == Ordering::Less)
                {
                    lower = Some(b.clone());
                }
                if upper
                    .as_ref()
                    .is_none_or(|prev| compare(&b.version, &prev.version) == Ordering::Greater)
                {
                    upper = Some(b);
                }
                continue;
            }
            match &interval.lower {
                Some(b) => {
                    if lower.as_ref().is_none_or(|prev| {
                        let cmp = compare(&b.version, &prev.version);
                        cmp == Ordering::Less || (cmp == Ordering::Equal && b.inclusive)
                    }) {
                        lower = Some(b.clone());
                    }
                }
                None => unbounded_low = true,
            }
            match &interval.upper {
                Some(b) => {
                    if upper.as_ref().is_none_or(|prev| {
                        let cmp = compare(&b.version, &prev.version);
                        cmp == Ordering::Greater || (cmp == Ordering::Equal && b.inclusive)
                    }) {
                        upper = Some(b.clone());
                    }
                }
                None => unbounded_high = true,
            }
        }
        if !any_non_empty {
            return (None, None);
        }
        let low = if unbounded_low {
            None
        } else {
            lower.map(|b| (b.version, b.inclusive))
        };
        let high = if unbounded_high {
            None
        } else {
            upper.map(|b| (b.version, b.inclusive))
        };
        (low, high)
    }

    pub(super) fn lower_version(&self) -> Option<&str> {
        self.0
            .iter()
            .filter(|interval| !interval.empty)
            .map(|interval| {
                interval
                    .branch
                    .as_deref()
                    .or_else(|| interval.lower.as_ref().map(|lower| lower.version.as_str()))
            })
            .collect::<Option<Vec<_>>>()?
            .into_iter()
            .min_by(|left, right| compare(left, right))
    }

    pub(super) fn normalized_display(&self) -> String {
        let parts = self
            .0
            .iter()
            .map(|range| {
                if range.empty {
                    return "[]".into();
                }
                if let Some(branch) = &range.branch {
                    return format!("== {branch}");
                }
                let mut terms = Vec::new();
                match (&range.lower, &range.upper) {
                    (Some(lower), Some(upper))
                        if lower.inclusive && upper.inclusive && lower.version == upper.version =>
                    {
                        terms.push(format!("== {}", lower.version));
                    }
                    (lower, upper) => {
                        if let Some(limit) = lower {
                            let operator = if limit.inclusive { ">=" } else { ">" };
                            terms.push(format!("{operator} {}", limit.version));
                        }
                        if let Some(limit) = upper {
                            let operator = if limit.inclusive { "<=" } else { "<" };
                            terms.push(format!("{operator} {}", limit.version));
                        }
                    }
                }
                terms.extend(range.excluded.iter().map(|version| format!("!= {version}")));
                match terms.len() {
                    0 => "*".into(),
                    1 => terms.pop().expect("single term"),
                    _ => format!("[{}]", terms.join(" ")),
                }
            })
            .collect::<Vec<_>>();
        if parts.len() == 1 {
            parts.into_iter().next().expect("single range")
        } else {
            format!("[{}]", parts.join(" || "))
        }
    }

    pub(super) fn intersects(&self, other: &Self) -> bool {
        self.0
            .iter()
            .any(|range| other.0.iter().any(|candidate| range.intersects(candidate)))
    }

    pub(super) fn intersects_ignoring_upper(&self, other: &Self) -> bool {
        if self.intersects(other) {
            return true;
        }
        let numeric: Vec<_> = self
            .0
            .iter()
            .filter(|range| !range.empty && range.branch.is_none())
            .collect();
        if numeric.iter().any(|range| range.upper.is_none()) {
            return false;
        }
        let Some(upper) = numeric
            .into_iter()
            .filter_map(|range| range.upper.as_ref())
            .max_by(|a, b| compare(&a.version, &b.version))
        else {
            return false;
        };
        let mut extension = Interval::default();
        extension.apply(">=", upper.version.clone());
        other
            .0
            .iter()
            .any(|candidate| extension.intersects(candidate))
    }
}

fn apply_term(interval: &mut Interval, operator: &str, text: &str) -> Option<()> {
    let text = text.split_once('@').map_or(text, |(version, _)| version);
    let text = text.split_once('#').map_or(text, |(version, _)| version);
    if text.is_empty() || matches!(text, "*" | "x" | "X") {
        return Some(());
    }
    let is_dev_branch = text
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("dev-"));
    let wildcard = text.trim_end_matches(['*', 'x', 'X', '.']);
    if !is_dev_branch && wildcard != text {
        let parts = numeric_prefix(wildcard)?;
        let lower = next_version(&parts, parts.len())?;
        interval.apply(">=", lower);
        interval.apply("<", next_version(&parts, parts.len() - 1)?);
    } else if matches!(operator, "^" | "~") {
        let base = leading_numeric_part(text.split(['-', '+']).next()?)?;
        let parts = numeric_prefix(base)?;
        let index = if operator == "^" {
            parts
                .iter()
                .take(2)
                .position(|part| *part != 0)
                .unwrap_or(parts.len().saturating_sub(1).min(2))
        } else {
            parts.len().saturating_sub(2)
        };
        interval.apply(">=", lower_version(text)?);
        interval.apply("<", next_version(&parts, index)?);
    } else {
        let normalized = if matches!(operator, ">=" | "<") {
            lower_version(text)?
        } else {
            version::normalize(text)?
        };
        interval.apply(if operator.is_empty() { "=" } else { operator }, normalized);
    }
    Some(())
}

fn lower_version(text: &str) -> Option<String> {
    let mut normalized = version::normalize(text)?;
    if numeric_prefix(text.split('+').next()?).is_some() {
        normalized.push_str("-dev");
    }
    Some(normalized)
}

fn leading_numeric_part(text: &str) -> Option<&str> {
    let trimmed = text.strip_prefix(['v', 'V']).unwrap_or(text);
    let end = trimmed
        .bytes()
        .take_while(|b| b.is_ascii_digit() || *b == b'.')
        .count();
    let num = trimmed[..end].trim_end_matches('.');
    (!num.is_empty()).then_some(num)
}

fn numeric_prefix(text: &str) -> Option<Vec<u64>> {
    let text = text.strip_prefix(['v', 'V']).unwrap_or(text);
    let parts = text
        .split('.')
        .map(str::parse)
        .collect::<std::result::Result<Vec<_>, _>>()
        .ok()?;
    (parts.len() <= 4).then_some(parts)
}

fn next_version(parts: &[u64], increment: usize) -> Option<String> {
    let mut base = [0; 4];
    base[..parts.len()].copy_from_slice(parts);
    if increment < parts.len() {
        base[increment] = base[increment].checked_add(1)?;
        base[(increment + 1)..].fill(0);
    }
    let [a, b, c, d] = base;
    Some(format!("{a}.{b}.{c}.{d}-dev"))
}
