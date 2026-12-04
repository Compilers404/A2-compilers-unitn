// Useful for error reporting

use crate::error::ErrorKind::Lexical;
use crate::error::ErrorKind::Parse;
use crate::error::ErrorKind::Resolve;
use crate::error::ErrorKind::Type;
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
    pub severity: Severity,           //we keeep only warning and error
    pub primary_span: (usize, usize), // row and column of the error
    pub message: String,
    pub secondary_span: Option<(Span, String)>, // option because not all the error might need it
    pub suggestion: Option<String>,
    pub kind: ErrorKind,
}

impl Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        //todo() -> write this function properly
        let _ = write!(
            f,
            "{:?} - Line {}:{} - ",
            self.severity, self.primary_span.0, self.primary_span.1
        );
        let _ = writeln!(f, "{}", self.message);
        Ok(())
    }
}

// The Display trait won't work, ove this logic to compile.rs
impl Display for ErrorKind {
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
}
