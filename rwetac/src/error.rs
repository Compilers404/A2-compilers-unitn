// Useful for error reporting

use crate::token::LexicalError;
use crate::parser::ParserError;
use crate::typecheck::TypeError;
use crate::resolver::ResolveError;
use logos::Span;
use std::fmt::Display;
use std::fmt;


//Not sure if we need it
enum ErrorKind{
    Lexical(LexicalError),
    Parse(ParserError),
    Type(TypeError),
    Resolve(ResolveError),
}

enum Severity{
    Error,
    Warning,
}

struct Diagnostic{
    severity: Severity,
    primary_span: Span,
    message: String,
    secondary_span: Span,
    suggestion: Option<String>,
}

impl Display for Diagnostic{
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        
        //todo() -> write this function properly

        write!(f, "{}", self.message)
    }
}