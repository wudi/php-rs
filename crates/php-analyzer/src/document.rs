//! Open document text, line indexing and incremental edits.
//!
//! LSP positions use UTF-16 code units; the parser uses byte offsets. All
//! conversions live here. Documents are always valid UTF-8 (the JSON text
//! already is), so no malformed-byte policy is needed.

use std::path::PathBuf;

use lsp_types::{Position, TextDocumentContentChangeEvent};

/// Byte offset of each line start.
pub struct LineIndex {
    starts: Vec<u32>,
}

impl LineIndex {
    pub fn new(text: &str) -> Self {
        let mut starts = vec![0];
        for (i, byte) in text.bytes().enumerate() {
            if byte == b'\n' {
                starts.push((i + 1) as u32);
            }
        }
        Self { starts }
    }

    pub fn line_count(&self) -> usize {
        self.starts.len()
    }

    fn start_of(&self, line: usize) -> usize {
        self.starts[line.min(self.starts.len() - 1)] as usize
    }

    /// End of the line's content, excluding a trailing `\n` and `\r`.
    fn end_of(&self, text: &str, line: usize) -> usize {
        let start = self.starts[line] as usize;
        let mut end = self
            .starts
            .get(line + 1)
            .map_or(text.len(), |next| *next as usize);
        if end > start && text.as_bytes().get(end - 1) == Some(&b'\n') {
            end -= 1;
        }
        if end > start && text.as_bytes().get(end - 1) == Some(&b'\r') {
            end -= 1;
        }
        end
    }

    fn line_of(&self, offset: usize) -> usize {
        match self.starts.binary_search(&(offset as u32)) {
            Ok(line) => line,
            Err(line) => line - 1,
        }
    }

    pub fn position(&self, text: &str, offset: usize) -> Position {
        let offset = floor_char_boundary(text, offset.min(text.len()));
        let line = self.line_of(offset);
        let character = text[self.start_of(line)..offset]
            .chars()
            .map(|c| c.len_utf16() as u32)
            .sum();
        Position::new(line as u32, character)
    }

    pub fn offset(&self, text: &str, position: Position) -> usize {
        let line = position.line as usize;
        let start = self.start_of(line);
        let end = self.end_of(text, line.min(self.starts.len() - 1));
        let mut byte = start;
        let mut units = 0;
        for c in text[start..end].chars() {
            let width = c.len_utf16() as u32;
            if units + width > position.character {
                break;
            }
            units += width;
            byte += c.len_utf8();
        }
        byte
    }
}

fn floor_char_boundary(text: &str, mut offset: usize) -> usize {
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// An open text document.
pub struct Document {
    pub path: PathBuf,
    pub(crate) client_uri: Option<lsp_types::Uri>,
    pub version: i32,
    pub text: String,
    pub lines: LineIndex,
}

impl Document {
    pub fn new(path: PathBuf, version: i32, text: String) -> Self {
        let lines = LineIndex::new(&text);
        Self {
            path,
            client_uri: None,
            version,
            text,
            lines,
        }
    }

    pub fn position(&self, offset: usize) -> Position {
        self.lines.position(&self.text, offset)
    }

    pub fn offset(&self, position: Position) -> usize {
        self.lines.offset(&self.text, position)
    }

    /// Applies LSP changes in order; each range is relative to the text as
    /// changed by the previous entries.
    pub fn apply(&mut self, changes: &[TextDocumentContentChangeEvent]) {
        for change in changes {
            match change.range {
                None => self.text.clone_from(&change.text),
                Some(range) => {
                    let mut start = self.offset(range.start);
                    let mut end = self.offset(range.end);
                    if start > end {
                        std::mem::swap(&mut start, &mut end);
                    }
                    self.text.replace_range(start..end, &change.text);
                }
            }
            self.lines = LineIndex::new(&self.text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lsp_types::{Range, TextDocumentContentChangeEvent};

    fn doc(text: &str) -> Document {
        Document::new(PathBuf::from("t.php"), 1, text.to_owned())
    }

    fn change(start: (u32, u32), end: (u32, u32), text: &str) -> TextDocumentContentChangeEvent {
        TextDocumentContentChangeEvent {
            range: Some(Range::new(
                Position::new(start.0, start.1),
                Position::new(end.0, end.1),
            )),
            range_length: None,
            text: text.to_owned(),
        }
    }

    #[test]
    fn ascii_round_trips() {
        let d = doc("<?php\necho 1;\n");
        for offset in [0, 5, 6, 12, 13, 14] {
            let position = d.position(offset);
            assert_eq!(d.offset(position), offset);
        }
        assert_eq!(d.position(7), Position::new(1, 1));
    }

    #[test]
    fn utf16_units() {
        // "é" is 1 unit, "😀" is 2 units, "中" is 1 unit.
        let d = doc("é😀中x");
        assert_eq!(d.position("é".len()), Position::new(0, 1));
        assert_eq!(d.position("é😀".len()), Position::new(0, 3));
        assert_eq!(d.position("é😀中".len()), Position::new(0, 4));
        assert_eq!(d.offset(Position::new(0, 3)), "é😀".len());
        // A position inside the surrogate pair clamps before it.
        assert_eq!(d.offset(Position::new(0, 2)), "é".len());
    }

    #[test]
    fn crlf_and_line_clamping() {
        let d = doc("a\r\nbb\r\n");
        assert_eq!(d.position(1), Position::new(0, 1));
        assert_eq!(d.position(3), Position::new(1, 0));
        assert_eq!(d.offset(Position::new(0, 5)), 1);
        assert_eq!(d.offset(Position::new(99, 99)), 7);
    }

    #[test]
    fn applies_changes_in_order() {
        let mut d = doc("<?php\necho 1;\n");
        d.apply(&[change((1, 5), (1, 6), "42")]);
        assert_eq!(d.text, "<?php\necho 42;\n");
        d.apply(&[change((1, 5), (1, 5), "0")]);
        assert_eq!(d.text, "<?php\necho 042;\n");
    }

    #[test]
    fn full_replacement() {
        let mut d = doc("old");
        d.apply(&[TextDocumentContentChangeEvent {
            range: None,
            range_length: None,
            text: "new\ntext".to_owned(),
        }]);
        assert_eq!(d.text, "new\ntext");
        assert_eq!(d.lines.line_count(), 2);
    }

    #[test]
    fn empty_document() {
        let d = doc("");
        assert_eq!(d.position(0), Position::new(0, 0));
        assert_eq!(d.offset(Position::new(0, 0)), 0);
        assert_eq!(d.lines.line_count(), 1);
    }
}
