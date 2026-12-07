//! PHP release lines represented by the builtin stub catalog.

pub type Minor = (u16, u16);

pub const SUPPORTED: [Minor; 15] = [
    (5, 3),
    (5, 4),
    (5, 5),
    (5, 6),
    (7, 0),
    (7, 1),
    (7, 2),
    (7, 3),
    (7, 4),
    (8, 0),
    (8, 1),
    (8, 2),
    (8, 3),
    (8, 4),
    (8, 5),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhpVersion(usize);

impl PhpVersion {
    pub fn parse(value: &str) -> Option<Self> {
        let core = value.trim().split(['-', '+']).next()?;
        let mut parts = core.split('.');
        let version = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
        if parts
            .next()
            .is_some_and(|patch| patch.parse::<u32>().is_err())
            || parts.next().is_some()
        {
            return None;
        }
        SUPPORTED.binary_search(&version).ok().map(Self)
    }

    pub const fn index(self) -> usize {
        self.0
    }

    pub const fn minor(self) -> Minor {
        SUPPORTED[self.0]
    }
}

impl Default for PhpVersion {
    fn default() -> Self {
        Self(SUPPORTED.len() - 1)
    }
}
