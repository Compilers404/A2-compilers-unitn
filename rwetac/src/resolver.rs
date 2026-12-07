//! Variable resolution and duplicate detection.
//!
//! The [`Resolver`] walks the AST and renames all variables to globally unique names,
//! eliminating the need for later phases to reason about scoping. It also rejects
//! duplicate declarations within the same scope.
//!
//! After resolution, a program like:
//! ```text
//! x: int = 5
//! { x: int = 7 }
//! ```
//! becomes:
//! ```text
//! x.0: int = 5
//! { x.1: int = 7 }
//! ```
//!
//! This is a precondition for the [`Typechecker`](crate::typecheck::Typechecker) and
//! the [`SymbolTable`](crate::symbols::SymbolTable), which use a flat namespace.

use std::collections::HashMap;
use std::fmt;

use logos::Span;
use tracing::{debug, trace};

use crate::{ast::*, error::Diagnostic, error::ErrorKind, error::Severity};

/// An error produced during resolution.
#[derive(Debug)]
pub struct ResolveError {
    pub msg: String,
    pub span: logos::Span,
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.msg)
    }
}

impl std::error::Error for ResolveError {}

type ResolveResult = (); //Result<(), ResolveError>;

/// An entry in the [`StackMap`], recording the unique name assigned to an identifier.
#[derive(Debug)]
#[allow(dead_code)] // global is not read right now
pub struct IdEntry {
    unique_name: String,
    global: bool,
    declaration_span: Option<Span>, //build-in functions have None as their span
}

/// A stack of hash maps that mirrors the lexical scope structure of the program.
///
/// Each map represents one scope level. Lookups search from the innermost
/// scope outward, so inner declarations shadow outer ones.
/// Pushing creates a new scope (e.g. entering a block), popping discards it.
#[derive(Debug)]
pub struct StackMap {
    stack: Vec<HashMap<String, IdEntry>>,
}

impl Default for StackMap {
    fn default() -> Self {
        Self::new()
    }
}

impl StackMap {
    /// Creates a new stack map with a single empty scope (the global scope).
    pub fn new() -> Self {
        StackMap {
            stack: vec![HashMap::new()],
        }
    }

    /// Pushes a new empty scope onto the stack (e.g. entering a block or function body).
    pub fn push(&mut self) {
        self.stack.push(HashMap::new());
        trace!("push              {self}");
    }

    /// Pops the innermost scope (e.g. leaving a block).
    ///
    /// # Panics
    ///
    /// Panics if the stack is empty.
    pub fn pop(&mut self) {
        match self.stack.pop() {
            Some(_) => trace!("pop               {self}"),
            None => panic!("Internal Error: Tried to Pop empty Stack Map"),
        }
    }

    /// Adds a binding to the current (innermost) scope.
    pub fn add(&mut self, k: String, v: IdEntry) {
        match self.stack.last_mut() {
            Some(map) => {
                map.insert(k, v);
            }
            None => panic!("Internal Error: Stack Map was empty"),
        }
        trace!("add               {self}");
    }

    /// Looks up a name starting from the innermost scope and searching outward.
    ///
    /// Returns `None` if the name is not found in any scope.
    pub fn find(&self, k: &str) -> Option<&IdEntry> {
        // In reverse order. Since on top is innermost Scope
        let found = self.stack.iter().rev().find_map(|map| map.get(k));
        let op = format!("lookup({k})");
        trace!(
            "{op:<18}-> {}",
            found.map_or("undefined", |e| &e.unique_name)
        );
        found
    }

    /// Looks up a name in the current scope only, without searching outer scopes.
    ///
    /// Used to detect duplicate declarations within the same scope.
    pub fn find_curr(&self, k: &str) -> Option<&IdEntry> {
        let found = self.stack.last().and_then(|map| map.get(k));
        let op = format!("lookup_curr({k})");
        trace!("{op:<18}-> {}", found.map_or("free", |e| &e.unique_name));
        found
    }
}

/// Prints the stack in the lecture's notation, innermost scope last:
/// `[glob, fun]::[x ↦ x.0]::[y ↦ y.1, x ↦ x.2]`. Renamed locals show their
/// unique name; globals and functions keep their own and are shown bare.
impl fmt::Display for StackMap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scopes: Vec<String> = self
            .stack
            .iter()
            .map(|map| {
                let mut entries: Vec<_> = map.iter().collect();
                // A local's suffix is its declaration order; bare names first.
                entries.sort_by_key(|(name, e)| {
                    let n = e
                        .unique_name
                        .rsplit_once('.')
                        .map(|(_, n)| n.parse::<usize>().unwrap_or(0));
                    (n, (*name).clone())
                });
                let shown: Vec<String> = entries
                    .iter()
                    .map(|(name, e)| {
                        if **name == e.unique_name {
                            name.to_string()
                        } else {
                            format!("{name} ↦ {}", e.unique_name)
                        }
                    })
                    .collect();
                format!("[{}]", shown.join(", "))
            })
            .collect();
        write!(f, "{}", scopes.join("::"))
    }
}

/// Resolves variable names and checks for duplicates.
///
/// Resolution happens in two passes over the top-level declarations:
/// first, all function and record names are registered (to allow mutual recursion
/// and forward references), then each declaration body is resolved.
pub struct Resolver {
    pub scope_map: StackMap,
    // Local to this resolver, so renaming is reproducible across runs.
    next_id: usize,
    pub errors: Vec<Diagnostic>,
}

impl Default for Resolver {
    fn default() -> Self {
        Self::new()
    }
}

impl Resolver {
    pub fn new() -> Self {
        Resolver {
            scope_map: StackMap::new(),
            next_id: 0,
            errors: Vec::new(),
        }
    }

    /// Resolves all names in a program, mutating the AST in place.
    ///
    /// Top-level functions and records are registered first (so they can
    /// reference each other), then each body is resolved.
    ///
    /// # Errors
    ///
    /// Returns a [`ResolveError`] if a variable is used before declaration,
    /// or if a name is declared twice in the same scope.
    pub fn resolve(&mut self, p: &mut Program) {
        // Add length function here
        self.scope_map.add(
            "length".to_string(),
            IdEntry {
                unique_name: "length".to_string(),
                global: true,
                declaration_span: None,
            },
        );
        p.decls.iter().for_each(|d| self.resolve_only_top_level(d));

        debug!(scope_map = %self.scope_map, "Resolved Top Level");

        p.decls.iter_mut().for_each(|d| self.resolve_decl(d))
    }

    /// Registers top-level function and record names without resolving their bodies.
    fn resolve_only_top_level(&mut self, decl: &Declaration) -> ResolveResult {
        match decl {
            Declaration::Global(_) => (),
            Declaration::FunDecl(fun) => match self.scope_map.find(&fun.name) {
                Some(id) => {
                    let suggestion: String;
                    let secondary_span: Option<(Span, String)> = if let Some(span) =
                        &id.declaration_span
                    {
                        let secondary_msg =
                            format!("{} was previously declared here", id.unique_name);
                        suggestion = String::from(
                            "Rename one of the declarations so top-level names are unique",
                        );
                        Some((span.clone(), secondary_msg))
                    } else {
                        suggestion = format!(
                            "{} is a build-in function and cannot be redeclared. Rename your {} declaration",
                            id.unique_name, id.unique_name
                        );
                        None
                    };

                    let error_kind = ResolveError {
                        msg: format!("Function {} was already defined", fun.name),
                        span: fun.span.clone(),
                    };

                    let diagn = Diagnostic {
                        severity: Severity::Error,
                        secondary_span,
                        suggestion: Some(suggestion),
                        kind: ErrorKind::Resolve(error_kind),
                    };

                    self.errors.push(diagn);
                }
                None => self.scope_map.add(
                    fun.name.clone(),
                    IdEntry {
                        unique_name: fun.name.clone(),
                        global: true,
                        declaration_span: Some(fun.span.clone()),
                    },
                ),
            },
            Declaration::RecordDecl(record) => match self.scope_map.find(&record.tag) {
                Some(id) => {
                    let suggestion: String;
                    let secondary_span: Option<(Span, String)> = if let Some(span) =
                        &id.declaration_span
                    {
                        let secondary_msg =
                            format!("{} was previously declared here", id.unique_name);
                        suggestion = String::from(
                            "Rename one of the declarations so top-level names are unique",
                        );
                        Some((span.clone(), secondary_msg))
                    } else {
                        suggestion = format!(
                            "{} is a build-in record and cannot be redeclared. Rename your {} declaration",
                            id.unique_name, id.unique_name
                        );
                        None
                    };

                    let error_kind = ResolveError {
                        msg: format!("Record {} was already defined", record.tag),
                        span: record.span.clone(),
                    };

                    let diagn = Diagnostic {
                        severity: Severity::Error,
                        secondary_span,
                        suggestion: Some(suggestion),
                        kind: ErrorKind::Resolve(error_kind),
                    };

                    self.errors.push(diagn);
                }
                None => self.scope_map.add(
                    record.tag.clone(),
                    IdEntry {
                        unique_name: record.tag.clone(),
                        global: true,
                        declaration_span: Some(record.span.clone()),
                    },
                ),
            },
        }
    }

    /// Resolves a single declaration (global, function, or record).
    pub fn resolve_decl(&mut self, decl: &mut Declaration) -> ResolveResult {
        match decl {
            Declaration::Global(vd) => match self.scope_map.find_curr(&vd.name) {
                Some(id) => {
                    let suggestion: String;
                    let secondary_span: Option<(Span, String)> = if let Some(span) =
                        &id.declaration_span
                    {
                        let secondary_msg =
                            format!("{} was previously declared here", id.unique_name);
                        suggestion =
                            String::from("Rename one of the declarations so names are unique");
                        Some((span.clone(), secondary_msg))
                    } else {
                        suggestion = format!(
                            "{} is a build-in global variable and cannot be redeclared. Rename your {} declaration",
                            id.unique_name, id.unique_name
                        );
                        None
                    };

                    let error_kind = ResolveError {
                        msg: format!("Global {} already exists! Entry : {:?}", vd.name, id),
                        span: vd.span.clone(),
                    };

                    let diagn = Diagnostic {
                        severity: Severity::Error,
                        secondary_span,
                        suggestion: Some(suggestion),
                        kind: ErrorKind::Resolve(error_kind),
                    };

                    self.errors.push(diagn);
                }
                None => self.scope_map.add(
                    vd.name.clone(),
                    IdEntry {
                        unique_name: vd.name.clone(),
                        global: true,
                        declaration_span: Some(vd.span.clone()),
                    },
                ),
            },
            Declaration::FunDecl(fun) => self.resolve_function(fun),
            Declaration::RecordDecl(record) => self.resolve_record(record),
        }
    }

    /// Resolves a function: opens a new scope, renames parameters, then resolves the body.
    pub fn resolve_function(&mut self, fun: &mut Function) -> ResolveResult {
        self.scope_map.push();
        for p in &mut fun.params {
            *p = self.add_local_var(p, &fun.span)
        }
        self.scope_map.push(); // Scope for body
        fun.body.stmts.iter_mut().for_each(|s| self.resolve_stmt(s));
        self.scope_map.pop(); // body
        self.scope_map.pop(); // parameters
    }

    /// Resolves a record declaration.
    pub fn resolve_record(&mut self, rec: &mut Record) -> ResolveResult {
        let resolve_member = |_m| {
            //  I do not think we need to do anything here
        };
        rec.members.iter_mut().for_each(resolve_member)
    }

    /// Adds a local variable to the current scope with a fresh unique name.
    ///
    /// # Errors
    ///
    /// Returns a [`ResolveError`] if the name already exists in the current scope.
    fn add_local_var(&mut self, name: &str, span: &logos::Span) -> String {
        // Check if var is already defined
        if let Some(id) = self.scope_map.find_curr(name) {
            let mut suggestion = None;

            let secondary_span: Option<(Span, String)> = if let Some(span) = &id.declaration_span {
                let secondary_msg = format!("{} was previously declared here", id.unique_name);
                suggestion = Some(String::from(
                    "Rename one of the declarations so names are unique",
                ));
                Some((span.clone(), secondary_msg))
            } else {
                None
            };

            let error_kind = ResolveError {
                msg: format!("Duplicate Variable {} found!", name),
                span: span.clone(),
            };

            let diagn = Diagnostic {
                severity: Severity::Error,
                secondary_span,
                suggestion: suggestion,
                kind: ErrorKind::Resolve(error_kind),
            };

            self.errors.push(diagn);
        }

        let unique_name = format!("{}.{}", name, self.next_id);
        self.next_id += 1;
        self.scope_map.add(
            name.to_string(),
            IdEntry {
                unique_name: unique_name.clone(),
                global: false,
                declaration_span: Some(span.clone()),
            },
        );
        unique_name
    }

    /// Resolves a local variable declaration, including its initializer if present.
    ///
    /// The initializer is resolved *before* the name is added to the scope,
    /// so `x: int = x` refers to an outer `x`, not itself.
    fn resolve_local_var_declaration(&mut self, vd: &mut VarDeclaration) -> ResolveResult {
        if let Some(e) = vd.init.as_mut() {
            self.resolve_expr(e)
        }
        let unique_name = self.add_local_var(&vd.name, &vd.span);
        vd.name = unique_name;
    }

    /// Resolves the left-hand side of an assignment.
    pub fn resolve_lval(&mut self, lval: &mut LVal) -> ResolveResult {
        match lval {
            LVal::V(vd) => {
                self.resolve_local_var_declaration(vd);
            }
            LVal::E(e) => self.resolve_expr(e),
        }
    }

    /// Resolves a statement, opening new scopes for compound blocks.
    pub fn resolve_stmt(&mut self, s: &mut Statement) -> ResolveResult {
        match &mut s.kind {
            StatementKind::LocalDecl(vd) if vd.dims.is_empty() => {
                self.resolve_local_var_declaration(vd);
            }
            // Array decl
            StatementKind::LocalDecl(vd) => {
                self.resolve_local_var_declaration(vd);

                vd.dims.iter_mut().for_each(|e_opt| {
                    if let Some(e) = e_opt {
                        self.resolve_expr(e)
                    } else {
                        return;
                    }
                });
            }
            StatementKind::Return(es) => es.iter_mut().for_each(|e| self.resolve_expr(e)),
            StatementKind::Assign { lhs, rhs } => {
                rhs.iter_mut().for_each(|e| self.resolve_expr(e));
                lhs.iter_mut().for_each(|lval| self.resolve_lval(lval));
            }
            StatementKind::Compound(block) => {
                // New Scope
                self.scope_map.push();
                block.stmts.iter_mut().for_each(|s| self.resolve_stmt(s));
                self.scope_map.pop();
            }
            StatementKind::If {
                guard,
                then_br,
                else_br,
            } => {
                self.resolve_expr(guard);
                self.resolve_stmt(then_br);
                if let Some(els) = else_br.as_mut() {
                    self.resolve_stmt(els);
                }
            }
            StatementKind::While { guard, body } => {
                self.resolve_expr(guard);
                self.resolve_stmt(body);
            }
            StatementKind::Procedure { name, args } => {
                // Check name
                let pos_entry = self.scope_map.find(name);
                match pos_entry {
                    None => {
                        let suggestion = None;

                        let error_kind = ResolveError {
                            msg: format!("Procedure {} not declared!", name),
                            span: s.span.clone(),
                        };

                        let diagn = Diagnostic {
                            severity: Severity::Error,
                            secondary_span: None,
                            suggestion: suggestion,
                            kind: ErrorKind::Resolve(error_kind),
                        };

                        self.errors.push(diagn);
                    }
                    Some(entry) => *name = entry.unique_name.clone(),
                }
                args.iter_mut().for_each(|e| self.resolve_expr(e));
            }
        }
    }

    /// Resolves an expression, replacing variable names with their unique names.
    ///
    /// The wildcard identifier `_` is left unchanged.
    pub fn resolve_expr(&mut self, e: &mut Expression) -> ResolveResult {
        match &mut e.kind {
            ExpressionKind::Var(n) if n == "_" => (),
            ExpressionKind::Var(x) => match self.scope_map.find(x) {
                Some(entry) => *x = entry.unique_name.clone(),
                None => {
                    let suggestion = None;

                    let error_kind = ResolveError {
                        msg: format!("Undefined Variable {} found!", x),
                        span: e.span.clone(),
                    };

                    let diagn = Diagnostic {
                        severity: Severity::Error,
                        secondary_span: None,
                        suggestion: suggestion,
                        kind: ErrorKind::Resolve(error_kind),
                    };

                    self.errors.push(diagn);
                }
            },
            ExpressionKind::ArrayLit(es) => es.iter_mut().for_each(|e| self.resolve_expr(e)),
            ExpressionKind::Binary(_, e1, e2) => {
                self.resolve_expr(e1);
                self.resolve_expr(e2)
            }
            ExpressionKind::Unary(_, e) => self.resolve_expr(e),
            ExpressionKind::Subscript(e, e1) => {
                self.resolve_expr(e);
                self.resolve_expr(e1);
            }
            ExpressionKind::Dot(e, _) => self.resolve_expr(e),
            ExpressionKind::Call { name, args } => {
                let pos_entry = self.scope_map.find(name);
                match pos_entry {
                    None => {
                        let suggestion = None;

                        let error_kind = ResolveError {
                            msg: format!("Function {} was not declared!", name),
                            span: e.span.clone(),
                        };

                        let diagn = Diagnostic {
                            severity: Severity::Error,
                            secondary_span: None,
                            suggestion: suggestion,
                            kind: ErrorKind::Resolve(error_kind),
                        };

                        self.errors.push(diagn);
                    }
                    Some(entry) => *name = entry.unique_name.clone(),
                }
                args.iter_mut().for_each(|e| self.resolve_expr(e));
            }
            ExpressionKind::Error => (),
            _ => (),
        }
    }
}
