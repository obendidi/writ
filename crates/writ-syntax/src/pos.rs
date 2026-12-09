//! Source positions: byte offsets to 1-based line/column (columns count characters), and a
//! diagnostic builder bound to one source file.

use crate::ast::Span;
use crate::diag::{Diagnostic, Severity};

/// Byte offset of the start of every line.
#[derive(Debug, Clone)]
pub struct LineIndex {
    starts: Vec<u32>,
}

impl LineIndex {
    pub fn new(src: &str) -> Self {
        let mut starts = vec![0];
        for (i, b) in src.bytes().enumerate() {
            if b == b'\n' {
                starts.push(i as u32 + 1);
            }
        }
        LineIndex { starts }
    }

    /// 1-based line and character column of a byte offset.
    pub fn line_col(&self, src: &str, offset: u32) -> (u32, u32) {
        let offset = offset.min(src.len() as u32);
        let line = match self.starts.binary_search(&offset) {
            Ok(i) => i,
            Err(i) => i - 1,
        };
        let start = self.starts[line] as usize;
        let col = src
            .get(start..offset as usize)
            .map_or(offset as usize - start, |s| s.chars().count());
        (line as u32 + 1, col as u32 + 1)
    }

    /// Number of lines (a trailing newline starts an empty last line).
    pub fn line_count(&self) -> u32 {
        self.starts.len() as u32
    }

    /// Text of a 1-based line, without its newline.
    pub fn line_text<'s>(&self, src: &'s str, line: u32) -> &'s str {
        let i = (line as usize).saturating_sub(1);
        let Some(&start) = self.starts.get(i) else {
            return "";
        };
        let end = self
            .starts
            .get(i + 1)
            .map_or(src.len(), |&e| e as usize - 1);
        src.get(start as usize..end)
            .unwrap_or("")
            .trim_end_matches('\r')
    }
}

/// One source file plus its path, for building diagnostics from spans.
pub struct SourceMap<'a> {
    pub path: &'a str,
    pub src: &'a str,
    pub index: LineIndex,
}

impl<'a> SourceMap<'a> {
    pub fn new(path: &'a str, src: &'a str) -> Self {
        SourceMap {
            path,
            src,
            index: LineIndex::new(src),
        }
    }

    /// A span from byte offsets.
    pub fn span(&self, start: u32, end: u32) -> Span {
        let (line, col) = self.index.line_col(self.src, start);
        Span {
            start,
            end,
            line,
            col,
        }
    }

    pub fn error(&self, code: &str, span: Span, message: impl Into<String>) -> Diagnostic {
        self.diag(code, Severity::Error, span, message)
    }

    pub fn warning(&self, code: &str, span: Span, message: impl Into<String>) -> Diagnostic {
        self.diag(code, Severity::Warning, span, message)
    }

    pub fn diag(
        &self,
        code: &str,
        severity: Severity,
        span: Span,
        message: impl Into<String>,
    ) -> Diagnostic {
        let (line, col) = if span.line == 0 {
            self.index.line_col(self.src, span.start)
        } else {
            (span.line, span.col)
        };
        let (end_line, end_col) = self.index.line_col(self.src, span.end.max(span.start));
        Diagnostic {
            code: code.to_string(),
            severity,
            file: self.path.to_string(),
            line,
            col,
            end_line,
            end_col,
            message: message.into(),
            expected: None,
            found: None,
            fix: None,
        }
    }
}
