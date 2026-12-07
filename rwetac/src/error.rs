// Useful for error reporting
use crate::parser::ParserError;
use crate::resolver::ResolveError;
use crate::token::LexicalError;
use crate::typecheck::TypeError;
use logos::Span;
use std::fmt;
use std::fmt::Display;
use std::write;

//Not sure if we need it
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
            ErrorKind::Parse(err) => write!(f, "{}", err.to_string().trim_end()),
            ErrorKind::Type(err) => write!(f, "{}", err),
            ErrorKind::Resolve(err) => write!(f, "{}", err),
        }
    }
}

impl Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let span = self.kind.span();
        writeln!(
            f,
            "{:?} ({}..{}): {}",
            self.severity, span.start, span.end, self.kind
        )?;

        if let Some((sec_span, note)) = &self.secondary_span {
            writeln!(
                f,
                "  = note ({}..{}): {}",
                sec_span.start, sec_span.end, note
            )?;
        }

        if let Some(suggestion) = &self.suggestion {
            writeln!(f, "  = help: {}", suggestion)?;
        }

        Ok(())
    }
}

// The Display trait won't work, ove this logic to compile.rs
/*impl Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Lexical(e) => {
                let _ = write!(f, "Lexical Error: {}", e);
            }
            Parse(e) => {
                //let (line, col) = ;
                //anyhow::anyhow!("Parsing failed at {}:{}. {}", line, col, e)
                let _ = write!(f, "Parse Error: {}", e);
            }
            Type(e) => {
                /*let msg = match e {
                crate::typecheck::TypeError::MismatchedTypes { msg, span, .. }
                | crate::typecheck::TypeError::Generic { msg, span } => {
                    let (line, col) = source_map.get_span_location(&span);
                    format!("Type Error at {}:{}.  {}", line, col, msg)
                    }
                };
                anyhow::anyhow!("Typechecking failed: {}", msg)*/
                let _ = write!(f, "Type Error: {}", e);
            }
            Resolve(e) => {
                /*let (line, col) = source_map.get_span_location(&e.span);
                anyhow::anyhow!("Resolving failed at {}:{}. {}", line, col, e.msg)*/
                let _ = write!(f, "Resolve Error: {}", e);
            }
        }
        Ok(())
    }
}*/
