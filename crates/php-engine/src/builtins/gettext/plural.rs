//! Evaluate the integer expression in a GNU MO Plural-Forms header.
//! Operands are unsigned longs. Parse both arms but evaluate only the selected
//! arm, including for short-circuit operators.

#[derive(Default)]
pub(super) struct Rule {
    forms: u64,
    expression: Vec<u8>,
}

impl Rule {
    pub(super) fn parse(header: &[u8]) -> Option<Self> {
        let mut fields = header.split(|&b| b == b';');
        let field = |bytes: &[u8], key: &[u8]| {
            let (name, value) = bytes.split_at(bytes.iter().position(|&b| b == b'=')?);
            (name.trim_ascii() == key).then(|| value[1..].trim_ascii().to_vec())
        };
        let forms = field(fields.next()?, b"nplurals")?;
        let forms = std::str::from_utf8(&forms).ok()?.parse().ok()?;
        let expression = field(fields.next()?, b"plural")?;
        let rule = Self { forms, expression };
        rule.eval(1)?;
        Some(rule)
    }

    fn eval(&self, n: u64) -> Option<u64> {
        let mut parser = Parser {
            rest: &self.expression,
            n,
        };
        let result = parser.expr(0, 0, true)?;
        parser.rest.trim_ascii().is_empty().then_some(result)
    }

    pub(super) fn index(&self, n: u64) -> usize {
        if self.expression.is_empty() {
            return usize::from(n != 1);
        }
        self.eval(n).filter(|&x| x < self.forms).unwrap_or(0) as usize
    }
}

struct Parser<'a> {
    rest: &'a [u8],
    n: u64,
}

impl Parser<'_> {
    fn take(&mut self, token: &[u8]) -> bool {
        self.rest = self.rest.trim_ascii_start();
        if let Some(rest) = self.rest.strip_prefix(token) {
            self.rest = rest;
            true
        } else {
            false
        }
    }

    fn expr(&mut self, min: u8, depth: usize, active: bool) -> Option<u64> {
        // Catalogs can be supplied by a script. Bound recursive nesting, even
        // in unreachable branches, without limiting the number of terms.
        if depth >= 64 {
            return None;
        }
        let mut lhs = if self.take(b"(") {
            let value = self.expr(0, depth + 1, active)?;
            self.take(b")").then_some(value)?
        } else if self.take(b"!") {
            u64::from(self.expr(7, depth + 1, active)? == 0)
        } else if self.take(b"n") {
            self.n
        } else {
            let len = self.rest.iter().take_while(|x| x.is_ascii_digit()).count();
            let number = std::str::from_utf8(&self.rest[..len]).ok()?.parse().ok()?;
            self.rest = &self.rest[len..];
            number
        };
        loop {
            self.rest = self.rest.trim_ascii_start();
            let (op, prec) = match self.rest {
                [b'|', b'|', ..] => (&self.rest[..2], 1),
                [b'&', b'&', ..] => (&self.rest[..2], 2),
                [b'=' | b'!', b'=', ..] => (&self.rest[..2], 3),
                [b'<' | b'>', b'=', ..] => (&self.rest[..2], 4),
                [b'<' | b'>', ..] => (&self.rest[..1], 4),
                [b'+' | b'-', ..] => (&self.rest[..1], 5),
                [b'*' | b'/' | b'%', ..] => (&self.rest[..1], 6),
                _ => break,
            };
            if prec < min {
                break;
            }
            self.rest = &self.rest[op.len()..];
            let evaluate = active && !(op == b"&&" && lhs == 0 || op == b"||" && lhs != 0);
            let rhs = self.expr(prec + 1, depth + 1, evaluate)?;
            lhs = match op {
                _ if !active => 0,
                b"||" => u64::from(lhs != 0 || rhs != 0),
                b"&&" => u64::from(lhs != 0 && rhs != 0),
                b"==" => u64::from(lhs == rhs),
                b"!=" => u64::from(lhs != rhs),
                b"<" => u64::from(lhs < rhs),
                b">" => u64::from(lhs > rhs),
                b"<=" => u64::from(lhs <= rhs),
                b">=" => u64::from(lhs >= rhs),
                b"+" => lhs.wrapping_add(rhs),
                b"-" => lhs.wrapping_sub(rhs),
                b"*" => lhs.wrapping_mul(rhs),
                b"/" => lhs.checked_div(rhs)?,
                b"%" => lhs.checked_rem(rhs)?,
                _ => return None,
            };
        }
        if min == 0 && self.take(b"?") {
            let yes = self.expr(0, depth + 1, active && lhs != 0)?;
            if !self.take(b":") {
                return None;
            }
            let no = self.expr(0, depth + 1, active && lhs == 0)?;
            lhs = if lhs != 0 { yes } else { no };
        }
        Some(lhs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precedence_and_nested_conditionals() {
        let rule = Rule::parse(b"nplurals=3; plural=(n%10==1 && n%100!=11 ? 0 : n%10>=2 && n%10<=4 && (n%100<10 || n%100>=20) ? 1 : 2);").unwrap();
        assert_eq!(
            [0, 1, 2, 4, 5, 11, 12, 21, 23, 111].map(|n| rule.index(n)),
            [2, 0, 1, 1, 2, 2, 2, 0, 1, 2]
        );
        let rule = Rule::parse(b"nplurals=2; plural=!n || (2 * n + 1)/n > 2;").unwrap();
        assert_eq!([0, 1, 2].map(|n| rule.index(n)), [1, 1, 0]);
    }

    #[test]
    fn invalid_expressions_and_range() {
        assert!(Rule::parse(b"nplurals=2; plural=n ? 3;").is_none());
        let nested = format!("nplurals=2; plural={}n;", "!".repeat(512));
        assert!(Rule::parse(nested.as_bytes()).is_none());
        let rule = Rule::parse(b"nplurals=2; plural=n;").unwrap();
        assert_eq!(rule.index(u64::MAX), 0);
    }
}
