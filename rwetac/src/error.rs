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

pub struct Diagnostic{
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

// The Display trait won't work, ove this logic to compile.rs
/* impl Display for ErrorKind{
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match(self){
            Lexical(e) =>write!(f, "Lexical Error"),
            Parse(e) =>{
                /*let (line, col) = source_map.get_span_location(e.span());
                anyhow::anyhow!("Parsing failed at {}:{}. {}", line, col, e)*/
                write!(f, "Parse Error")
            },
            Type(e)=>{
                let msg = match e {
                crate::typecheck::TypeError::MismatchedTypes { msg, span, .. }
                | crate::typecheck::TypeError::Generic { msg, span } => {
                    let (line, col) = source_map.get_span_location(&span);
                    format!("Type Error at {}:{}.  {}", line, col, msg)
                    }
                };
                anyhow::anyhow!("Typechecking failed: {}", msg)
            },
            Resolve(e)=>{
                let (line, col) = source_map.get_span_location(&e.span);
                anyhow::anyhow!("Resolving failed at {}:{}. {}", line, col, e.msg)
            },
        }
        
    } 
} */