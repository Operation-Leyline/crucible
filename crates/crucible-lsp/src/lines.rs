//! Byte offsets to LSP positions. LSP counts columns in UTF-16 code units by
//! default; `crucible-lang` spans are byte offsets.

use lsp_types::{Position, Range};

pub struct Lines<'a> {
    text: &'a str,
    starts: Vec<usize>,
}

impl<'a> Lines<'a> {
    pub fn new(text: &'a str) -> Self {
        let mut starts = vec![0];
        starts.extend(
            text.bytes()
                .enumerate()
                .filter(|(_, byte)| *byte == b'\n')
                .map(|(index, _)| index + 1),
        );
        Self { text, starts }
    }

    pub fn position(&self, offset: usize) -> Position {
        let mut offset = offset.min(self.text.len());
        while !self.text.is_char_boundary(offset) {
            offset -= 1;
        }
        let line = self.starts.partition_point(|start| *start <= offset) - 1;
        let start = self.starts[line];
        let column: usize = self.text[start..offset].chars().map(char::len_utf16).sum();
        Position::new(line as u32, column as u32)
    }

    pub fn range(&self, start: u32, end: u32) -> Range {
        Range::new(self.position(start as usize), self.position(end as usize))
    }

    /// The byte offset of `position`, clamped to its line.
    pub fn offset(&self, position: Position) -> usize {
        let Some(&start) = self.starts.get(position.line as usize) else {
            return self.text.len();
        };
        // Exclude a CRLF carriage return so positions past the line end
        // clamp to the line's content rather than landing after `\r`.
        let end = match self.starts.get(position.line as usize + 1) {
            Some(&next) => {
                let end = next - 1;
                self.text[start..end]
                    .strip_suffix('\r')
                    .map_or(end, |line| start + line.len())
            }
            None => self.text.len(),
        };
        let mut units = 0;
        for (index, ch) in self.text[start..end].char_indices() {
            if units >= position.character as usize {
                return start + index;
            }
            units += ch.len_utf16();
        }
        end
    }

    /// The whole first line: where problems with no better place are shown.
    pub fn first_line(&self) -> Range {
        let end = self.starts.get(1).map_or(self.text.len(), |next| next - 1);
        let end = self.text[..end].trim_end_matches('\r').len();
        self.range(0, end as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_count_utf16_units() {
        let lines = Lines::new("a\n// é😀x\n");
        let x = "a\n// é😀x".len() - 1;
        assert_eq!(lines.position(x), Position::new(1, 6));
        assert_eq!(lines.offset(Position::new(1, 6)), x);
        assert_eq!(lines.offset(Position::new(1, 99)), "a\n// é😀x".len());
        assert_eq!(lines.offset(Position::new(9, 0)), "a\n// é😀x\n".len());
    }

    #[test]
    fn positions_handle_surrogate_pairs_combining_accents_and_crlf() {
        // Line 0: `a🦀é` + combining `e\u{0301}` + `z` with CRLF.
        // UTF-16 columns: a=0, 🦀=1..3, é=3..4, e=4..5, \u{0301}=5..6, z=6..7.
        let text = "a🦀ée\u{0301}z\r\nsecond\r\n";
        let lines = Lines::new(text);
        let crab = text.find('🦀').unwrap();
        let acute = text.find('é').unwrap();
        let combined = text.find("e\u{0301}").unwrap();
        let accent = combined + 1;
        let z = text.find('z').unwrap();
        let line0_end = z + 1;

        assert_eq!(lines.position(crab), Position::new(0, 1));
        assert_eq!(lines.position(acute), Position::new(0, 3));
        assert_eq!(lines.position(combined), Position::new(0, 4));
        assert_eq!(lines.position(accent), Position::new(0, 5));
        assert_eq!(lines.position(z), Position::new(0, 6));
        assert_eq!(lines.position(line0_end), Position::new(0, 7));

        // Just before, inside (between UTF-16 surrogate units), and just after 🦀.
        assert_eq!(lines.offset(Position::new(0, 1)), crab);
        let inside = lines.offset(Position::new(0, 2));
        assert!(text.is_char_boundary(inside));
        assert!(inside == crab || inside == acute);
        assert_eq!(lines.offset(Position::new(0, 3)), acute);

        // Two-byte character and combining accent.
        assert_eq!(lines.offset(Position::new(0, 4)), combined);
        assert_eq!(lines.offset(Position::new(0, 5)), accent);
        assert_eq!(lines.offset(Position::new(0, 6)), z);

        // Past the end of a CRLF line clamps before `\r`, not after it.
        assert_eq!(lines.offset(Position::new(0, 7)), line0_end);
        assert_eq!(lines.offset(Position::new(0, 99)), line0_end);

        // Past the end of the file clamps to `text.len()`.
        assert_eq!(lines.offset(Position::new(99, 0)), text.len());

        // A mid-character byte offset passed to `position` does not panic.
        assert_eq!(lines.position(crab + 1), Position::new(0, 1));

        // A bare terminal `\r` without a following `\n` is not CRLF and stays addressable.
        let bare_cr = Lines::new("abc\r");
        assert_eq!(bare_cr.offset(Position::new(0, 4)), 4);
    }
}
