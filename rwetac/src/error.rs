// Useful for error reporting

use crate::token::LexicalError;
use crate::parser::ParserError;
use crate::typecheck::TypeError;
use crate::resolver::ResolveError;
use logos::Span;
use std::fmt::Display;
use std::fmt;


//Not sure if we need it
pub enum ErrorKind{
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
    severity: Severity, //we keeep only warning and error 
    primary_span: Span,
    message: String,
    secondary_span: Option<Span>, //option becouse not all the error might need it 
    suggestion: Option<String>,
    kind : ErrorKind, 
}

impl Display for Diagnostic{
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        
        //todo() -> write this function properly

        write!(f, "{}", self.message)
    }
}
impl Display for ErrorKind{
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        /*match(self){
            Lexical(LexicalError),
            Parse(ParserError),
            Type(TypeError),
            Resolve(ResolveError),
        }*/
        
        write!(f, "{}", self.message)
    } 
} 