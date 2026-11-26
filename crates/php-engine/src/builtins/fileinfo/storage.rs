//! Owned evaluator storage. These allocations replace libmagic's malloc heap,
//! which is outside the PHP request heap; every allocating operation pauses it.

#![forbid(unsafe_code)]

/// Shared by a synchronous rule traversal and its nested lookups.
/// Indirect depth is cumulative; named depth is restored after each named call.
pub(super) struct MatchState {
    pub(super) indirect: u16,
    pub(super) named: u16,
    pub(super) printed: i32,
    pub(super) separator: i32,
    pub(super) first_line: i32,
}

impl Default for MatchState {
    fn default() -> Self {
        Self {
            indirect: 0,
            named: 0,
            printed: 0,
            separator: 0,
            first_line: 1,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Level {
    pub(super) offset: i32,
    pub(super) matched: i32,
    pub(super) last_match: i32,
}

pub(super) struct Continuations(Vec<Level>);

impl Continuations {
    pub(super) fn new() -> Option<Self> {
        let _pause = crate::mem::pause();
        let mut levels = Vec::new();
        levels.try_reserve_exact(10).ok()?;
        levels.resize(10, Level::default());
        Some(Self(levels))
    }

    pub(super) fn check(&mut self, level: u32) -> Result<(), usize> {
        let level = level as usize;
        if level >= self.0.len() {
            let len = level.checked_add(20).ok_or(usize::MAX)?;
            let size = len
                .checked_mul(std::mem::size_of::<Level>())
                .ok_or(usize::MAX)?;
            let _pause = crate::mem::pause();
            self.0
                .try_reserve_exact(len - self.0.len())
                .map_err(|_| size)?;
            self.0.resize(len, Level::default());
        }
        let current = &mut self.0[level];
        current.matched = 0;
        current.last_match = 0;
        Ok(())
    }

    pub(super) fn level(&mut self, level: u32) -> &mut Level {
        &mut self.0[level as usize]
    }

    pub(super) fn copy(&self) -> Option<Self> {
        let _pause = crate::mem::pause();
        let mut levels = Vec::new();
        levels.try_reserve_exact(self.0.len()).ok()?;
        levels.extend_from_slice(&self.0);
        Some(Self(levels))
    }
}

#[derive(Default)]
pub(super) struct Output {
    buffer: Option<Vec<u8>>,
    len: usize,
    printable: Vec<u8>,
}

pub(super) struct SavedOutput {
    buffer: Option<Vec<u8>>,
    len: usize,
    pub(super) offset: u32,
}

impl Output {
    pub(super) fn bytes(&self) -> Option<&[u8]> {
        self.buffer.as_deref()
    }

    pub(super) fn visible_mut(&mut self) -> Option<&mut [u8]> {
        let bytes = self.buffer.as_deref_mut()?;
        let len = visible_len(bytes);
        Some(&mut bytes[..=len])
    }

    pub(super) fn printed_len(&self) -> usize {
        self.len
    }

    pub(super) fn clear(&mut self) {
        self.buffer = None;
        self.len = 0;
    }

    pub(super) fn append(&mut self, bytes: &[u8]) -> bool {
        // The first printf retains its reported length, including embedded NUL.
        // Later "%s%s" appends truncate both operands at their first NUL.
        let (prefix, suffix) = match &self.buffer {
            None => (0, bytes),
            Some(previous) => (visible_len(previous), &bytes[..visible_len(bytes)]),
        };
        let Some(size) = prefix
            .checked_add(suffix.len())
            .and_then(|n| n.checked_add(1))
        else {
            return false;
        };
        let _pause = crate::mem::pause();
        let mut fresh = Vec::new();
        let buffer = self.buffer.as_mut().unwrap_or(&mut fresh);
        // This storage is outside PHP accounting. Amortize many printf appends
        // instead of forcing the global allocator to copy on every small grow.
        if buffer
            .try_reserve(size.saturating_sub(buffer.len()))
            .is_err()
        {
            return false;
        }
        buffer.truncate(prefix);
        buffer.extend_from_slice(suffix);
        buffer.push(0);
        self.len = size - 1;
        if self.buffer.is_none() {
            self.buffer = Some(fresh);
        }
        true
    }

    pub(super) fn prepare_printable(
        &mut self,
        mut is_print: impl FnMut(u8) -> bool,
    ) -> Result<(), usize> {
        let bytes = self.buffer.as_deref().unwrap_or_default();
        let bytes = &bytes[..visible_len(bytes)];
        let size = bytes
            .len()
            .checked_mul(4)
            .and_then(|n| n.checked_add(1))
            .ok_or(bytes.len())?;
        let _pause = crate::mem::pause();
        self.printable
            .try_reserve_exact(size.saturating_sub(self.printable.len()))
            .map_err(|_| size)?;
        self.printable.clear();
        for &byte in bytes {
            if is_print(byte) {
                self.printable.push(byte);
            } else {
                self.printable.extend_from_slice(&[
                    b'\\',
                    b'0' + (byte >> 6),
                    b'0' + ((byte >> 3) & 7),
                    b'0' + (byte & 7),
                ]);
            }
        }
        self.printable.push(0);
        Ok(())
    }

    pub(super) fn printable_bytes(&self) -> &[u8] {
        &self.printable
    }

    #[cfg(test)]
    pub(super) fn printable(&mut self, is_print: impl FnMut(u8) -> bool) -> Result<&[u8], usize> {
        self.prepare_printable(is_print)?;
        Ok(self.printable_bytes())
    }

    pub(super) fn trim_separator(&mut self) {
        if let Some(bytes) = self.visible_mut() {
            let len = bytes.len() - 1;
            if len > 3 && bytes[..len].ends_with(b"\n- ") {
                bytes[len - 3] = 0;
            }
        }
    }

    pub(super) fn push(&mut self, offset: u32) -> SavedOutput {
        SavedOutput {
            buffer: self.buffer.take(),
            len: std::mem::take(&mut self.len),
            offset,
        }
    }

    pub(super) fn pop(&mut self, saved: SavedOutput) -> Option<Vec<u8>> {
        self.len = saved.len;
        std::mem::replace(&mut self.buffer, saved.buffer)
    }
}

fn visible_len(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(bytes.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_nul_and_later_appends_keep_distinct_reported_and_visible_lengths() {
        let mut output = Output::default();
        assert!(output.append(b"a\0hidden"));
        assert_eq!(output.printed_len(), 8);
        assert_eq!(output.bytes(), Some(b"a\0hidden\0".as_slice()));
        assert!(output.append(b"b\0ignored"));
        assert_eq!(output.bytes(), Some(b"ab\0".as_slice()));
        assert_eq!(output.printed_len(), 2);
        assert_eq!(output.printable(|b| b.is_ascii_graphic()).unwrap(), b"ab\0");
    }

    #[test]
    fn nested_outputs_transfer_ownership_and_restore_reported_length() {
        let mut output = Output::default();
        output.append(b"outer");
        let outer = output.push(17);
        output.append(b"middle");
        let middle = output.push(29);
        output.append(b"inner");
        assert_eq!(middle.offset, 29);
        assert_eq!(output.pop(middle).unwrap(), b"inner\0");
        assert_eq!(output.bytes().unwrap(), b"middle\0");
        assert_eq!(outer.offset, 17);
        assert_eq!(output.pop(outer).unwrap(), b"middle\0");
        assert_eq!(output.bytes().unwrap(), b"outer\0");
        assert_eq!(output.printed_len(), 5);
    }

    #[test]
    fn escaping_and_separator_trimming_keep_the_reported_length() {
        let mut output = Output::default();
        output.append(b"a\x01\xff\n- ");
        assert_eq!(
            output
                .printable(|b| b.is_ascii_graphic() || b == b' ')
                .unwrap(),
            b"a\\001\\377\\012- \0"
        );
        output.trim_separator();
        assert_eq!(output.printed_len(), 6);
        assert_eq!(&output.visible_mut().unwrap()[..], b"a\x01\xff\0");
    }

    #[test]
    fn continuation_growth_preserves_offsets_and_zeroes_new_levels() {
        let mut original = Continuations::new().unwrap();
        original.level(0).offset = 91;
        original.level(0).matched = 1;
        let mut nested = original.copy().unwrap();
        nested.check(51).unwrap();
        assert_eq!(nested.level(51).offset, 0);
        nested.check(0).unwrap();
        assert_eq!(nested.level(0).offset, 91);
        assert_eq!(nested.level(0).matched, 0);
        assert_eq!(original.level(0).matched, 1);
    }

    #[test]
    fn native_storage_is_excluded_from_request_accounting() {
        crate::mem::calibrate();
        let before = crate::mem::usage_now();
        let root = super::super::state::magic_open(0).unwrap();
        let mut output = Output::default();
        output.append(&[b'x'; 17000]);
        output.printable(|_| false).unwrap();
        let saved = output.push(71);
        output.append(b"nested");
        drop(output.pop(saved));
        let mut levels = Continuations::new().unwrap();
        levels.check(99).unwrap();
        let nested = levels.copy().unwrap();
        assert_eq!(crate::mem::usage_now(), before);
        drop((root, output, levels, nested));
        assert_eq!(crate::mem::usage_now(), before);
    }
}
