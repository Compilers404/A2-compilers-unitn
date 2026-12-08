//! Maps byte offsets to source locations.
//!
//! The [`SourceMap`] converts byte indices (from [`Span`](logos::Span)s on AST nodes)
//! back to human-readable `(line, column)` positions. It is used by every compilation
//! phase to produce error messages with source locations.

// Simple implementation. In this case only line starts for later look up
// An extended version could be used to print the source at that location and add little arrows to it
// Similar to Rust compiler

use crate::error::{Diagnostic, Severity};

/// Maps byte offsets in source code to `(line, column)` positions.
///
/// Precomputes line start offsets at construction time and uses binary search
/// for lookups, so repeated queries are efficient.
pub struct SourceMap {
    _source: String,
    line_starts: Vec<usize>,
}

impl SourceMap {
    pub fn new(source: String) -> Self {
        let mut line_starts = vec![0]; // The first line always starts at index 0.
        // Find the start of each subsequent line.
        line_starts.extend(source.match_indices('\n').map(|(i, _)| i + 1));

        SourceMap {
            _source: source,
            line_starts,
        }
    }

    /// Converts a byte index into a `(line, column)` tuple.
    ///
    /// Both line and column numbers are 1-based.
    pub fn get_line_column(&self, byte_idx: usize) -> (usize, usize) {
        // Use binary search to find the line the byte_idx is on.
        let line_num = match self.line_starts.binary_search(&byte_idx) {
            Ok(line_idx) => line_idx + 1, // Exact match, byte is start of this line.
            Err(next_line_idx) => next_line_idx, // Not an exact match, belongs to the previous line.
        };

        // The column is the offset from the start of that line.
        let line_start_idx = self.line_starts[line_num - 1];
        let col_num = byte_idx - line_start_idx + 1;

        (line_num, col_num)
    }

    /// A convenience function to convert an entire Span.
    pub fn get_span_location(&self, span: &logos::Span) -> (usize, usize) {
        self.get_line_column(span.start)
    }

    fn get_line_source(&self, line_num: usize) -> String {
        if line_num == 0 || line_num > self.line_starts.len() || self._source.is_empty() {
            return String::new();
        }

        let start_idx = self.line_starts[line_num - 1];
        let end_idx = if line_num == self.line_starts.len() {
            self._source.len()
        } else {
            self.line_starts[line_num] - 1
        };

        if start_idx <= end_idx
            && self._source.is_char_boundary(start_idx)
            && self._source.is_char_boundary(end_idx)
        {
            let line = &self._source[start_idx..end_idx];
            line.strip_suffix('\r').unwrap_or(line).to_string()
        } else {
            String::new()
        }
    }

    pub fn get_span_source(
        &self,
        span: &logos::Span,
        is_terminal: bool,
        severity: &Severity,
    ) -> String {
        let (start_line, _) = self.get_line_column(span.start);
        let (end_line, _) = self.get_line_column(span.end);

        let mut out = String::new();

        for line in start_line..=end_line {
            let line_source = self.get_line_source(line);
            let line_start = self.line_starts[line - 1];
            let line_end = line_start + line_source.len();

            let pipe_str = Diagnostic::blue_bold("|".to_string(), is_terminal);
            let line_str = Diagnostic::blue_bold(format!("{}", line), is_terminal);

            out.push_str(&format!("{} {} {}\n", line_str, pipe_str, line_source));

            let overlaps = line_start <= span.end && span.start <= line_end;

            if overlaps {
                let mut arrow_line = String::new();
                for i in 0..line_source.len() {
                    let byte_pos = line_start + i;
                    let under_span = byte_pos >= span.start && byte_pos < span.end;

                    if under_span {
                        arrow_line.push('^');
                    } else {
                        arrow_line.push(' ');
                    }
                }

                let colored_arrows = match severity {
                    Severity::Error => Diagnostic::error(arrow_line, is_terminal),
                    Severity::Warning => Diagnostic::warning(arrow_line, is_terminal),
                };

                let space_width = line.to_string().len();
                out.push_str(&format!(
                    "{:space_width$} {} {}\n",
                    "", pipe_str, colored_arrows
                ));
            }
        }

        out
    }
}
