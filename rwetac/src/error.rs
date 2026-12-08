use crate::parser::ParserError;
use crate::resolver::ResolveError;
use crate::source_map::SourceMap;
use crate::token::LexicalError;
use crate::typecheck::TypeError;
use logos::Span;
use std::fmt::Display;
use std::io::{self, IsTerminal};
use std::path::Path;
use std::write;
use std::{fmt, println};

pub enum ErrorKind {
    Lexical(LexicalError),
    Parse(ParserError),
    Type(TypeError),
    Resolve(ResolveError),
}

#[derive(Debug)]
pub enum Severity {
    Error,
    Warning,
}

pub struct Diagnostic {
    pub severity: Severity,                     //we keep only warning and error
    pub secondary_span: Option<(Span, String)>, // option because not all the error might need it
    pub suggestion: Option<String>,
    pub kind: ErrorKind,
}

impl ErrorKind {
    pub fn span(&self) -> &Span {
        match self {
            ErrorKind::Lexical(LexicalError::InvalidToken(span)) => span,
            ErrorKind::Parse(err) => err.span(),
            ErrorKind::Type(err) => err.span(),
            ErrorKind::Resolve(err) => &err.span,
        }
    }
}

impl Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ErrorKind::Lexical(err) => write!(f, "{}", err),
            ErrorKind::Parse(err) => write!(f, "{}", err),
            ErrorKind::Type(err) => write!(f, "{}", err),
            ErrorKind::Resolve(err) => write!(f, "{}", err),
        }
    }
}

impl Diagnostic {
    pub fn print_error_rendering(&self, source: &SourceMap, path: &Path) {
        let is_terminal = io::stdout().is_terminal();

        let (line, col) = source.get_span_location(self.kind.span());

        let severity_str = match self.severity {
            Severity::Error => Self::error("Error".to_string(), is_terminal),
            Severity::Warning => Self::warning("Warning".to_string(), is_terminal),
        };

        println!("{}: {}", severity_str, self.kind);
        println!(
            "{} {:?}: {}:{}",
            Self::blue_bold("-->".to_string(), is_terminal),
            path,
            line,
            col
        );
        print!(
            "{}",
            source.get_span_source(self.kind.span(), is_terminal, &self.severity)
        );

        if let Some((span, msg)) = &self.secondary_span {
            let (line, col) = source.get_span_location(span);
            println!(
                "{} {} ({}:{})",
                Self::blue_bold("= note:".to_string(), is_terminal),
                msg,
                line,
                col
            );
            print!(
                "{}",
                source.get_span_source(span, is_terminal, &self.severity)
            );
        }
        if let Some(sug) = &self.suggestion {
            println!(
                "{} {} ",
                Self::blue_bold("= help:".to_string(), is_terminal),
                sug
            );
        }

        println!()
    }

    fn paint(code: &str, text: String, is_terminal: bool) -> String {
        if is_terminal {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text
        }
    }

    pub(crate) fn error(text: String, is_terminal: bool) -> String {
        // Bold red
        Self::paint("1;31", text, is_terminal)
    }

    pub(crate) fn warning(text: String, is_terminal: bool) -> String {
        // Bold yellow
        Self::paint("1;33", text, is_terminal)
    }

    pub(crate) fn blue_bold(text: String, is_terminal: bool) -> String {
        // Bold blue (great for `-->`, `|`, and `= note:` / `= help:`)
        Self::paint("1;36", text, is_terminal)
    }
}
