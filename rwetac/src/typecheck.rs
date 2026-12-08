//! Type checking for the ETA language.
//!
//! The [`Typechecker`] walks the resolved AST and verifies that all operations
//! are well-typed. It populates a [`SymbolTable`] with type information that is
//! consumed by WTAC generation.
//!
//! Typechecking uses two passes over top-level declarations: first, all function
//! signatures and record definitions are registered (to support mutual recursion
//! and forward references), then each declaration body is checked.
//!
//! Statements produce a [`StatementType`] (`Unit` or `Void`) rather than a value
//! type. This tracks whether control flow can continue past a statement, which is
//! needed to verify that all function branches return a value.

use std::collections::HashMap;

use tracing::{debug, instrument};

use crate::{
    ast::*,
    error::{Diagnostic, ErrorKind, Severity},
    symbols::{Attr, Entry, MemberEntry, RecordEntry, SymbolTable},
    types::{self, Type},
};

//     my_func(b: bool): int {
//   if (b) {
//     return 1
//   } else {
//     // This branch falls through
//   }
// }
// This should fail since function body has void type!
/// The result type of statement typechecking.
///
/// This is not a data type — it describes control flow behavior.
/// A function body must have type `Void` to guarantee that every path returns.
#[derive(Debug, Clone, PartialEq)]
pub enum StatementType {
    /// The statement may complete normally (control passes to the next statement).
    Unit,
    /// The statement never passes control to the next one (e.g. it returns).
    Void,
}

impl StatementType {
    /// Computes the least upper bound of two statement types.
    ///
    /// If either branch might complete normally (`Unit`), the combination is `Unit`.
    /// Only if both branches return (`Void`) is the result `Void`.
    pub fn lub(s1: &StatementType, s2: &StatementType) -> StatementType {
        match (s1, s2) {
            (StatementType::Unit, _) => StatementType::Unit,
            (_, StatementType::Unit) => StatementType::Unit,
            _ => s1.clone(), // They are equal
        }
    }
}

/// An error produced during typechecking.
#[derive(Debug, Clone)]
pub enum TypeError {
    /// A type mismatch where the expected type is known.
    MismatchedTypes {
        msg: String,
        expected: Type,
        span: logos::Span,
    },
    /// A general type error without a single expected type.
    Generic {
        msg: String,
        span: logos::Span,
    },
}

impl From<TypeError> for Diagnostic {
    fn from(err: TypeError) -> Self {
        Diagnostic {
            severity: Severity::Error,
            secondary_span: None,
            suggestion: None,
            kind: ErrorKind::Type(err),
        }
    }
    
}

impl TypeError {
    pub fn generic(msg: impl Into<String>, span: logos::Span) -> Self {
        TypeError::Generic {
            msg: msg.into(),
            span,
        }
    }

    pub fn mismatched(msg: impl Into<String>, expected: Type, span: logos::Span) -> Self {
        TypeError::MismatchedTypes {
            msg: msg.into(),
            expected,
            span,
        }
    }

    pub fn with_suggestion(self, hint: impl Into<String>) -> Diagnostic {
        Diagnostic {
            severity: Severity::Error,
            secondary_span: None,
            suggestion: Some(hint.into()),
            kind: ErrorKind::Type(self),
        }
    }

    pub fn with_opt_suggestion(self, hint: Option<String>) -> Diagnostic {
        Diagnostic {
            severity: Severity::Error,
            secondary_span: None,
            suggestion: hint,
            kind: ErrorKind::Type(self),
        }
    }

    pub fn span(&self) -> &logos::Span {
        match self {
            TypeError::MismatchedTypes { span, .. } | TypeError::Generic { span, .. } => span,
        }
    }
}

impl std::fmt::Display for TypeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TypeError::MismatchedTypes { msg, .. } | TypeError::Generic { msg, .. } => {
                write!(f, "{}", msg)
            }
        }
    }
}

impl std::error::Error for TypeError {}

type TypeResult = Result<(), TypeError>;

/// The typechecker for the ETA language.
///
/// Maintains a [`SymbolTable`] that is populated during checking and later
/// consumed by the [`WtacGen`](crate::wtac::wtac_gen::WtacGen).
/// The built-in `length` function (takes any array, returns `int`) is
/// pre-registered.
pub struct Typechecker {
    pub symtab: SymbolTable,
    pub errors: Vec<Diagnostic>,
    record_names: Vec<String>,
    decl_spans: HashMap<String, logos::Span>,
    current_fun: Option<(String, logos::Span)>,
}

impl Default for Typechecker {
    fn default() -> Self {
        Self::new()
    }
}

impl Typechecker {
    /// Creates a new typechecker with a fresh symbol table.
    ///
    /// Pre-registers the built-in `length` function.
    pub fn new() -> Self {
        let mut symtab = SymbolTable::new();
        let length_f_type = Type::FunType {
            param_types: vec![Type::Array {
                elem_type: Box::new(Type::Unknown),
            }],
            ret_type: vec![Type::Int],
        };
        symtab.add_fun("length".to_string(), length_f_type, true);
        Typechecker {
            symtab,
            errors: Vec::new(),
            record_names: Vec::new(),
            decl_spans: HashMap::new(),
            current_fun: None,
        }
    }
    fn emit(&mut self, diag: impl Into<Diagnostic>) {
        self.errors.push(diag.into());
    }

    fn emit_with_secondary(
        &mut self,
        diag: impl Into<Diagnostic>,
        secondary: Option<(logos::Span, String)>,
    ) {
        let mut diag = diag.into();
        diag.secondary_span = secondary;
        self.errors.push(diag);
    }

    fn decl_secondary(&self, name: &str, msg: String) -> Option<(logos::Span, String)> {
        self.decl_spans.get(name).map(|s| (s.clone(), msg))
    }

    fn var_decl_secondary(&self, expr: &Expression, ty: &Type) -> Option<(logos::Span, String)> {
        if let ExpressionKind::Var(name) = &expr.kind {
            self.decl_secondary(
                name,
                format!("'{}' was declared here as '{}'", display_name(name), ty),
            )
        } else {
            None
        }
    }

    fn first_error_since(&self, start: usize) -> Option<TypeError> {
        self.errors[start..].iter().find_map(|d| match &d.kind {
            ErrorKind::Type(err) => Some(err.clone()),
            _ => None,
        })
    }

    /// Segnala i tipi record mai dichiarati (es. `x: Foo` senza `record Foo`).
    /// Né il parser né il resolver controllano i nomi dei tipi.
    fn check_type_exists(&mut self, t: &Type, span: &logos::Span) {
        match t {
            Type::Array { elem_type } => self.check_type_exists(elem_type, span),
            Type::Record(name) => {
                let is_record = matches!(
                    self.symtab.get_opt(name),
                    Some(Entry {
                        attr: Attr::Record(_),
                        ..
                    })
                );
                if !is_record {
                    let hint = match name.as_str() {
                        "string" | "String" | "str" => {
                            "Strings in Eta have type 'int[]'".to_string()
                        }
                        "Int" | "integer" | "i32" | "i64" => "Did you mean 'int'?".to_string(),
                        "Bool" | "boolean" => "Did you mean 'bool'?".to_string(),
                        _ => {
                            match closest_match(name, self.record_names.iter().map(String::as_str))
                            {
                                Some(best) => format!("Did you mean record '{}'?", best),
                                None => format!(
                                    "Define 'record {} {{ ... }}' before using it as a type",
                                    name
                                ),
                            }
                        }
                    };
                    self.emit(
                        TypeError::generic(
                            format!("Record type {} is not defined", name),
                            span.clone(),
                        )
                        .with_suggestion(hint),
                    );
                }
            }
            _ => (),
        }
    }
    /// Entry point: typechecks an entire program.
    ///
    /// First registers all top-level names, then checks each declaration body.
    pub fn typecheck(&mut self, prog: &Program) -> TypeResult {
        for decl in &prog.decls {
            self.add_top_level(decl);
        }
        debug!(sym_tab = %self.symtab, "Top-Level SymbolTable");
        for decl in &prog.decls {
            self.typecheck_declarations(decl);
        }
        debug!(sym_tab = %self.symtab, "Final SymbolTable");
        if let Some(first) = self.first_error_since(0) {
            Err(first)
        } else {
            Ok(())
        }
    }
    //rimossi i ? nei 2 cicli add_top_level e typecheck_declarations per permettere di raccogliere tutti gli errori in self.errors

    /// Registers a top-level declaration (function signature or record type)
    /// without checking its body.

    fn add_top_level(&mut self, decl: &Declaration) {
        match decl {
            Declaration::FunDecl(Function {
                name, f_type, span, ..
            }) => {
                self.symtab.add_fun(name.clone(), f_type.clone(), false);
                self.decl_spans.insert(name.clone(), span.clone());
            }
            Declaration::RecordDecl(rec) => self.typecheck_record(rec),
            _ => (),
        }
    }
    //cambiato il return type da TypeResult a () per permettere di raccogliere tutti gli errori in self.errors

    /// Typechecks a single top-level declaration.
    fn typecheck_declarations(&mut self, decl: &Declaration) {
        match decl {
            Declaration::Global(VarDeclaration {
                name,
                init,
                var_type,
                dims,
                span,
            }) if dims.is_empty() => {
                self.check_type_exists(var_type, span);
                if let Type::Record(_) = var_type {
                    self.emit(
                        TypeError::generic("Global Record declarations are not allowed", span.clone())
                            .with_suggestion(format!(
                                "Move '{}' inside a function as a local variable, or declare separate global scalar variables",
                                display_name(name)
                            )),
                    );
                }
                self.symtab.add_global_var(name.clone(), var_type.clone());
                self.decl_spans.insert(name.clone(), span.clone());
                if let Some(e) = init.as_ref() {
                    let t = self.check_expression(e);
                    if !is_error(&t) && t != *var_type {
                        self.emit(
                            TypeError::mismatched(
                                "Type of global and its initializer mismatch",
                                var_type.clone(),
                                span.clone(),
                            )
                            .with_suggestion(format!(
                                "Change the type of '{}' to '{}', or provide an initializer of type '{}'",
                                display_name(name),
                                t,
                                var_type
                            )),
                        );
                    }
                }
            }
            // Array globals
            Declaration::Global(vd) => {
                self.check_type_exists(&vd.var_type, &vd.span);
                if vd.init.is_some() {
                    self.emit(
                        TypeError::generic(
                            format!(
                                "Global Array declaration {} is not allowed to have initializer",
                                vd.name
                            ),
                            vd.span.clone(),
                        )
                        .with_suggestion(format!(
                            "Remove the initializer here and initialize '{}' inside a function (e.g., in 'main')",
                            display_name(&vd.name)
                        )),
                    );
                } else {
                    self.typecheck_arr_decl(vd);
                }
                self.symtab
                    .add_global_var(vd.name.clone(), vd.var_type.clone());
                self.decl_spans.insert(vd.name.clone(), vd.span.clone());
            }
            Declaration::FunDecl(function) => self.typecheck_fun(function),
            Declaration::RecordDecl(rec) => self.check_record_cycles(rec),
        }
    }
    //cambiato il tipeo di ritorno in () e sostituire i return err() con self.emit() per registeare sempre i globali in symtab ed evitare panic! o falsi errori quando vengono usati in funzioni o record successivi

    // Nothing to check while a record cannot contain a record: the field
    /// typecheck rejects that outright, so no cycle can be built. Adding nested
    /// records means implementing this — walk members recursively, keeping the
    /// records already seen, and report a cycle on revisiting one.
    fn check_record_cycles(&self, _cur_rec: &Record) {}
    //rimosso il return type TypeResult per permettere di raccogliere tutti gli errori in self.errors

    /// Typechecks a record declaration: verifies that no two fields share a name
    /// and computes byte offsets for each field. Registers the record in the
    /// symbol table.
    fn typecheck_record(&mut self, rec: &Record) {
        let mut seen: HashMap<String, logos::Span> = HashMap::new();
        let mut members = Vec::new();
        let mut offset = 0;
        // Natural alignment: a field starts at the next multiple of its own
        // alignment, and the record's alignment is the widest of its fields.
        let mut align = 1;

        for MemberDecl { name, t, span } in &rec.members {
            if let Some(prev_span) = seen.get(name) {
                let secondary = Some((
                    prev_span.clone(),
                    format!("Field '{}' was previously declared here", name),
                ));
                self.emit_with_secondary(
                    TypeError::generic(
                        format!("Duplicate member in Record {}", rec.tag),
                        span.clone(),
                    )
                    .with_suggestion(format!(
                        "Remove or rename the duplicate field '{}' in record '{}'",
                        name, rec.tag
                    )),
                    secondary,
                );
                continue;
            }
            seen.insert(name.clone(), span.clone());
            match t {
                Type::FunType { .. } => {
                    self.emit(
                        TypeError::generic(
                            format!(
                                "Function Type not allowed inside records. Record {}",
                                rec.tag
                            ),
                            span.clone(),
                        )
                        .with_suggestion(format!(
                            "Use a primitive or array type for field '{}'",
                            name
                        )),
                    );
                    continue;
                }
                Type::Record(inner) => {
                    self.emit(
                        TypeError::generic(
                            "Record Types currently not allowed inside records!.",
                            span.clone(),
                        )
                        .with_suggestion(format!(
                            "Flatten the fields of '{}' directly into record '{}', or pass them separately",
                            inner, rec.tag
                        )),
                    );
                    continue;
                }
                Type::Error | Type::Unknown | Type::Tuple { .. } => continue,
                _ => (),
            }
            let member_align = types::get_align(t);
            align = align.max(member_align);
            offset = crate::util::round_to_n(offset as isize, member_align as isize) as usize;

            let mem_entry = MemberEntry {
                member_t: t.clone(),
                offset,
            };
            offset += types::get_size(t);
            members.push((name.clone(), mem_entry));
        }

        let rec_entry = RecordEntry { members, align };
        self.record_names.push(rec.tag.clone());
        self.decl_spans.insert(rec.tag.clone(), rec.span.clone());
        self.symtab.add_record(rec.tag.clone(), rec_entry);
    }
    // cambiati i return type in () e sostituito i return err() con self.emit() per permettere di raccogliere tutti gli errori in self.errors
    // un campo duplicato o di tipo vietato non deve impedire la registrazione del record nella symbol table, altrimenti non si potrebbero usare i record successivi

    /// Typechecks a function: adds parameters to the symbol table, checks the body,
    /// and verifies that the body has [`StatementType::Void`] (i.e. all paths return).
    #[instrument(name="Function", skip(self, fun), fields(n = %fun.name))]
    fn typecheck_fun(&mut self, fun: &Function) {
        let (params_t, ret_t) = match &fun.f_type {
            Type::FunType {
                param_types,
                ret_type,
            } => (param_types, ret_type),
            _ => panic!("Internal Error: Function has non-function type"),
        };

        // I duplicati li segnala già il resolver: qui registriamo e basta
        self.symtab
            .add_fun(fun.name.clone(), fun.f_type.clone(), true);
        // Add parameters to Symbol Table and then check the body
        for (p, ty) in fun.params.iter().zip(params_t.iter()) {
            self.check_type_exists(ty, &fun.span);
            self.symtab.add_local_var(p.clone(), ty.clone());
            self.decl_spans.insert(p.clone(), fun.span.clone());
        }
        // Add return type as tuple here!
        let tuple_ret_t = Type::Tuple {
            elems: ret_t.clone(),
        };

        // If function has return type then the body has to have type void
        // otherwise just return it
        self.current_fun = Some((fun.name.clone(), fun.span.clone()));
        let block_t = self.typecheck_block(&fun.body, &tuple_ret_t);
        self.current_fun = None;
        if !ret_t.is_empty() && block_t != StatementType::Void {
            self.emit(
                TypeError::generic(
                    "Function block does not have void as its type!",
                    fun.span.clone(),
                )
                .with_suggestion(format!(
                    "Ensure every path in '{}' ends with a 'return' returning ({}) (check for a missing 'else' branch)",
                    fun.name,
                    format_type_list(ret_t)
                )),
            );
        }
    }
    // cambia il return type in () e sostituito i return err() con self.emit() per permettere di raccogliere tutti gli errori in self.errors7
    // anche se la frima ha un problema o il corpo della funzione contiene codice pulito che b
    // va comunqeue controllato; mantenere il borrow su symtab per permettere di registrare la funzione nella symbol table anche se ha problemi

    // In some cases we need to have the types without tuples. For example
    // x, y = add2()
    // add2() returns a tuple type. However, for assignment check we need the elements of the tuple
    // Second return Point(x,y)
    // Here Point returns a tuple which we need to comparew with the return_type. SO we need to wrap the type in tuple
    // which is wrong for function calls. So we first unfold the tuple type in those cases
    /// Flattens nested tuples into a single flat list of types.
    ///
    /// Multi-return functions produce `Tuple` types, and when multiple such
    /// calls appear on the RHS of an assignment, their types need to be
    /// flattened before comparing against the LHS.
    pub fn unfold_tuple_types(tys: Vec<Type>) -> Vec<Type> {
        let mut unfolded_tys = Vec::new();

        for ty in tys {
            match ty {
                // I do not think we need to do that recusrively here
                Type::Tuple { elems } => unfolded_tys.extend(elems),
                Type::FunType { .. } => panic!("Internal Error: Cant unfold Function Type"),
                _ => unfolded_tys.push(ty),
            }
        }
        unfolded_tys
    }

    /// Compares two types for equality, treating [`Type::Unknown`] as matching
    /// any type.
    ///
    /// This is needed for empty array literals (`{}`) whose element type
    /// is unknown until the context provides it.
    fn eq_mod_unknown(t1: &Type, t2: &Type) -> bool {
        match (t1, t2) {
            (Type::Error, _) | (_, Type::Error) => true,
            (Type::Unknown, _) => true,
            (_, Type::Unknown) => true,
            // pretty hacky I would say. Just used for length function. Does not cover all cases. Also used for Binary add on arrays
            (Type::Array { elem_type: et1 }, Type::Array { elem_type: et2 }) => {
                Self::eq_mod_unknown(et1, et2)
            }
            (t1_, t2_) => *t1_ == *t2_,
        }
    }
    // aggiunta in testa al match il case Type::Error per evitare di propagare l'errore e generare errori a cascata
    // così che in tutti i punti che usano eq_mod_unknown si possa fare un early return se uno dei due tipi è Type::Error
    /// Unifies two types, preferring the more specific one.
    ///
    /// When one side is [`Type::Unknown`] (e.g. from an empty array literal `{}`),
    /// the other side's type is returned. For arrays, unification recurses into
    /// the element type. Used after [`eq_mod_unknown`](Self::eq_mod_unknown)
    /// confirms the types are compatible.
    fn unify(t1: &Type, t2: &Type) -> Type {
        match (t1, t2) {
            (Type::Error, _) | (_, Type::Error) => Type::Error,
            (Type::Unknown, _) => t2.clone(),
            (_, Type::Unknown) => t1.clone(),
            // pretty hacky I would say. Just used for length function. Does not cover all cases. Also used for Binary add on arrays
            (Type::Array { elem_type: et1 }, Type::Array { elem_type: et2 }) => Type::Array {
                elem_type: Box::new(Self::unify(et1, et2)),
            },
            (t1_, t2_) if t1_ == t2_ => t1_.clone(),
            _ => panic!(
                "Internal Error: Unification only allowed for arrays and simple types right now!"
            ),
        }
    }
    // aggiunta in testa al match il case Type::Error per evitare di propagare l'errore e generare errori a cascata
    // così che in tutti i punti che usano unify si possa fare un early return se uno dei due tipi è Type::Error

    fn typecheck_block(&mut self, block: &Block, ret_t: &Type) -> StatementType {
        if block.stmts.is_empty() {
            return StatementType::Unit;
        }
        let (last_stmt, preceding_stmts) = block.stmts.split_last().unwrap();
        let mut has_void = false;
        // All except last have to have type unit
        for s in preceding_stmts {
            let stmt_t = self.check_statement(s, ret_t);
            if stmt_t != StatementType::Unit {
                self.emit(Diagnostic {
                    severity: Severity::Warning,
                    secondary_span: None,
                    suggestion: Some(
                        "Remove the statements after this 'return', or move this 'return' to the end of the block"
                            .to_string(),
                    ),
                    kind: ErrorKind::Type(TypeError::generic(
                        "This statement always returns, so the statements after it are unreachable",
                        s.span.clone(),
                    )),
                });
                has_void = true;
            }
        }
        // Result of Block is result of last stmt (or Void if an earlier stmt already returned)
        let last_t = self.check_statement(last_stmt, ret_t);
        if has_void {
            StatementType::Void
        } else {
            last_t
        }
    }
    // cambiato il return type in StatementType e sostituito i return err() con self.emit() per permettere di raccogliere tutti gli errori in self.errors7
    // consente di trovare errrori anche se la frima ha un problema o il corpo della funzione contiene codice pulito che b

    /// Typechecks a statement, returning its [`StatementType`].
    ///
    /// `ret_t` is the expected return type of the enclosing function, passed
    /// down so that `return` statements can be checked against it.
    #[instrument(skip(self, ret_t), level = "debug")]
    pub fn typecheck_statement(
        &mut self,
        stmt: &Statement,
        ret_t: &Type,
    ) -> Result<StatementType, TypeError> {
        let err_start = self.errors.len();
        let res = self.check_statement(stmt, ret_t);
        if let Some(err) = self.first_error_since(err_start) {
            Err(err)
        } else {
            Ok(res)
        }
    }

    fn check_statement(&mut self, stmt: &Statement, ret_t: &Type) -> StatementType {
        match &stmt.kind {
            StatementKind::Return(es) => self.typecheck_return(es, &stmt.span, ret_t),
            StatementKind::LocalDecl(vd) => {
                self.check_type_exists(&vd.var_type, &vd.span);
                self.symtab
                    .add_local_var(vd.name.clone(), vd.var_type.clone());
                self.decl_spans.insert(vd.name.clone(), vd.span.clone());
                if vd.dims.is_empty() {
                    self.typecheck_scalar_decl(vd)
                } else {
                    // Arrays
                    self.typecheck_arr_decl(vd);
                    StatementType::Unit
                }
            }
            StatementKind::Assign { lhs, rhs } => self.typecheck_assign(lhs, rhs, &stmt.span),
            StatementKind::Compound(block) => self.typecheck_block(block, ret_t),
            StatementKind::If {
                guard,
                then_br,
                else_br,
            } => {
                let e_t = self.check_expression(guard);
                if !is_error(&e_t) && e_t != Type::Bool {
                    let hint = if e_t == Type::Int {
                        "Eta does not coerce 'int' to 'bool'; use an explicit comparison such as '<expr> != 0'"
                    } else {
                        "Use a 'bool' expression as the 'if' condition"
                    };
                    let secondary = self.var_decl_secondary(guard, &e_t);
                    self.emit_with_secondary(
                        TypeError::mismatched(
                            format!("Guard of If has to have Type bool. Found {}", e_t),
                            Type::Bool,
                            guard.span.clone(),
                        )
                        .with_suggestion(hint),
                        secondary,
                    );
                }

                let then_t = self.check_statement(then_br, ret_t);
                if let Some(s) = else_br.as_ref() {
                    let else_t = self.check_statement(s, ret_t);
                    StatementType::lub(&then_t, &else_t)
                } else {
                    // No else branch then if has to be unit since it can be skipped
                    StatementType::Unit
                }
            }
            StatementKind::While { guard, body } => {
                let e_t = self.check_expression(guard);
                if !is_error(&e_t) && e_t != Type::Bool {
                    let hint = if e_t == Type::Int {
                        "Eta does not coerce 'int' to 'bool'; use an explicit comparison such as '<expr> != 0'"
                    } else {
                        "Use a 'bool' expression as the 'while' condition"
                    };
                    let secondary = self.var_decl_secondary(guard, &e_t);
                    self.emit_with_secondary(
                        TypeError::mismatched(
                            format!("Guard of While has to have Type bool. Found {}", e_t),
                            Type::Bool,
                            guard.span.clone(),
                        )
                        .with_suggestion(hint),
                        secondary,
                    );
                }
                self.check_statement(body, ret_t);
                StatementType::Unit
            }
            StatementKind::Procedure { name, args, resolved } => {
                // Early return if the current Procedure triggered an error inside the resolver
                if !resolved {
                    return StatementType::Unit;
                }
                
                match self.check_fun_args(name, args, &stmt.span) {
                    Type::Error => StatementType::Unit,
                    Type::Tuple { elems } if elems.is_empty() => StatementType::Unit,
                    other => {
                        let n = match &other {
                            Type::Tuple { elems } => elems.len(),
                            _ => 1,
                        };
                        let underscores = vec!["_"; n].join(", ");
                        let secondary = self.decl_secondary(
                            name,
                            format!("'{}' defined here with return type '{}'", name, other),
                        );
                        self.emit_with_secondary(
                            TypeError::generic(
                                "Procedure call needs empty return type",
                                stmt.span.clone(),
                            )
                            .with_suggestion(format!(
                                "Assign the return value(s) or discard them with '{} = {}(...)'",
                                underscores, name
                            )),
                            secondary,
                        );
                        StatementType::Unit
                    }
                }
            }
        }
    }
    // spsotata la logica per la gestione degli errori in typecheck_statement() per permettere di raccogliere tutti gli errori in self.errors
    // mantenere il borrow su symtab per permettere di registrare la funzione nella symbol table anche se ha problemi

    //
    /// Typechecks a `return` statement.
    ///
    /// Evaluates each return expression, flattens tuple types (from multi-return
    /// function calls), and verifies that the resulting types match the enclosing
    /// function's declared return type `ret_t` in both number and kind.
    fn typecheck_return(
        &mut self,
        es: &[Expression],
        span: &logos::Span,
        ret_t: &Type,
    ) -> StatementType {
        let es_ty: Vec<Type> = es.iter().map(|e| self.check_expression(e)).collect();
        // Function calls return tuples
        let unfold_es_ty = Self::unfold_tuple_types(es_ty);

        let tuple_es_ty = Type::Tuple {
            elems: unfold_es_ty,
        };
        match (tuple_es_ty, ret_t) {
            (Type::Tuple { elems: elems1 }, Type::Tuple { elems: ret_elems }) => {
                let fun_secondary = self.current_fun.as_ref().map(|(fname, fspan)| {
                    let ret_desc = if ret_elems.is_empty() {
                        "no return type".to_string()
                    } else {
                        format!("return type '{}'", format_type_list(ret_elems))
                    };
                    (
                        fspan.clone(),
                        format!("Function '{}' declared here with {}", fname, ret_desc),
                    )
                });
                if elems1.len() != ret_elems.len() {
                    if !elems1.iter().any(is_error) {
                        let hint = if ret_elems.is_empty() {
                            "This is a procedure (no return type); use a bare 'return'".to_string()
                        } else {
                            format!(
                                "Return {} value(s) of type ({}), or update the function signature",
                                ret_elems.len(),
                                format_type_list(ret_elems)
                            )
                        };
                        self.emit_with_secondary(
                            TypeError::mismatched(
                                format!(
                                    "Return has wrong type!. Number of types do not match. Found {:?}",
                                    elems1
                                ),
                                ret_t.clone(),
                                span.clone(),
                            )
                            .with_suggestion(hint),
                            fun_secondary,
                        );
                    }
                } else if !elems1
                    .iter()
                    .zip(ret_elems.iter())
                    .all(|(a, b)| is_error(a) || a == b)
                {
                    let hint = elems1
                        .iter()
                        .zip(ret_elems.iter())
                        .enumerate()
                        .find(|(_, (a, b))| !is_error(a) && a != b)
                        .map(|(i, (a, b))| {
                            if ret_elems.len() == 1 {
                                format!("Return a value of type '{}' instead of '{}'", b, a)
                            } else {
                                format!("Return value {} has type '{}', expected '{}'", i + 1, a, b)
                            }
                        });
                    self.emit_with_secondary(
                        TypeError::generic(
                            format!(
                                "One Return type does not match with the return statement. Found {:?}. Expected {:?}",
                                elems1, ret_elems
                            ),
                            span.clone(),
                        )
                        .with_opt_suggestion(hint),
                        fun_secondary,
                    );
                }
                StatementType::Void
            }
            _ => panic!("Internal Error: Provided Return Type was not a Tuple!"),
        }
    }
    // cambiateo il returb in StatementType e sostituito i return err() con self.emit() per permettere di raccogliere tutti gli errori in self.errors7
    // evita errori a cascata se uno dei tipi è Type::Error e permette di raccogliere tutti gli errori in self.errors
    /// Typechecks a scalar variable declaration (no array dimensions).
    ///
    /// Checks the initializer (if present) against the declared type.
    /// Single-element tuples returned by function calls are unwrapped before comparison.
    fn typecheck_scalar_decl(&mut self, vd: &VarDeclaration) -> StatementType {
        match &vd.init {
            Some(e) => {
                let e_ty = self.check_expression(e);
                if is_error(&e_ty) {
                    return StatementType::Unit;
                }
                let e_ty_unfold = if let Type::Tuple { elems } = &e_ty {
                    let es_unfold = Self::unfold_tuple_types(elems.clone());
                    if es_unfold.len() != 1 {
                        if !es_unfold.iter().any(is_error) {
                            let hint = if es_unfold.len() > 1 {
                                let rest = vec!["_"; es_unfold.len() - 1].join(", ");
                                format!(
                                    "Use a multi-assignment to unpack all {} values (e.g., '{}: {}, {} = ...')",
                                    es_unfold.len(),
                                    display_name(&vd.name),
                                    es_unfold[0],
                                    rest
                                )
                            } else {
                                format!("Provide a value of type '{}'", vd.var_type)
                            };
                            let secondary = if let ExpressionKind::Call { name, .. } = &e.kind {
                                self.decl_secondary(
                                    name,
                                    format!(
                                        "'{}' defined here with return type '{}'",
                                        name,
                                        Type::Tuple {
                                            elems: elems.clone()
                                        }
                                    ),
                                )
                            } else {
                                None
                            };
                            self.emit_with_secondary(
                                TypeError::mismatched(
                                    format!(
                                        "Initializer has wrong Tuple type. Length does not works. Found {}",
                                        Type::Tuple {
                                            elems: elems.clone()
                                        }
                                    ),
                                    vd.var_type.clone(),
                                    e.span.clone(),
                                )
                                .with_suggestion(hint),
                                secondary,
                            );
                        }
                        return StatementType::Unit;
                    }
                    es_unfold[0].clone()
                } else {
                    e_ty.clone()
                };
                if !is_error(&e_ty_unfold) && e_ty_unfold != vd.var_type {
                    self.emit(
                        TypeError::mismatched(
                            format!("Initializer has wrong type. Found {}", e_ty.clone()),
                            vd.var_type.clone(),
                            e.span.clone(),
                        )
                        .with_suggestion(format!(
                            "Change the type of '{}' to '{}', or provide a '{}' expression",
                            display_name(&vd.name),
                            e_ty_unfold,
                            vd.var_type
                        )),
                    );
                }
                StatementType::Unit
            }
            None => StatementType::Unit,
        }
    }
    // cambiato il retrun type in StatementType e sostituito i return err() con self.emit() per permettere di raccogliere tutti gli errori in self.errors7
    // se l'espressione ha tipo Type::Error non si fa il check del tipo e si ritorna StatementType::Unit per evitare errori a cascata

    /// Typechecks an assignment statement.
    ///
    /// Verifies that all LHS entries are valid l-values, typechecks both sides,
    /// flattens tuple types on the RHS (to handle multi-return function calls),
    /// and checks that the LHS and RHS match in length and types.
    /// Uses [`eq_mod_unknown`](Self::eq_mod_unknown) for comparison so that
    /// the wildcard `_` (typed as `Unknown`) is accepted on the LHS.
    fn typecheck_assign(
        &mut self,
        lhs: &[LVal],
        rhs: &[Expression],
        span: &logos::Span,
    ) -> StatementType {
        let all_valid_lvals = lhs.iter().all(is_lval);
        if !all_valid_lvals {
            self.emit(
                TypeError::generic(
                    format!("Not all expression on LHS are Lvalues. LVals : {:?}", lhs),
                    span.clone(),
                )
                .with_suggestion(
                    "Only variables, array elements ('a[i]'), record fields ('r.f'), or '_' can appear on the left-hand side of '='",
                ),
            );
        }

        let lhs_t: Vec<Type> = lhs.iter().map(|s| self.check_lval(s)).collect();
        let rhs_t: Vec<Type> = rhs.iter().map(|e| self.check_expression(e)).collect();

        if !all_valid_lvals {
            return StatementType::Unit;
        }

        let rhs_t_unfolded = Self::unfold_tuple_types(rhs_t);
        if lhs_t.len() != rhs_t_unfolded.len() {
            if !lhs_t.iter().any(is_error) && !rhs_t_unfolded.iter().any(is_error) {
                let hint = if lhs_t.len() < rhs_t_unfolded.len() {
                    format!(
                        "Add {} more target(s) on the left-hand side (use '_' to ignore extra values)",
                        rhs_t_unfolded.len() - lhs_t.len()
                    )
                } else {
                    format!(
                        "Provide {} value(s) on the right-hand side, or remove extra targets from the left-hand side",
                        lhs_t.len()
                    )
                };
                self.emit(
                    TypeError::generic(
                        format!(
                            "Amount of Lvalues and rhs value mismatch. Lvals: {:?}, RVals: {:?}",
                            lhs, rhs
                        ),
                        span.clone(),
                    )
                    .with_suggestion(hint),
                );
            }
            return StatementType::Unit;
        }
        if !lhs_t
            .iter()
            .zip(rhs_t_unfolded.iter())
            .all(|(l, r)| Self::eq_mod_unknown(l, r))
        {
            let first_mismatch = lhs_t
                .iter()
                .zip(rhs_t_unfolded.iter())
                .enumerate()
                .find(|(_, (l, r))| !Self::eq_mod_unknown(l, r));
            let hint = first_mismatch.map(|(i, (l, r))| {
                if lhs_t.len() == 1 {
                    format!("Assign a value of type '{}' instead of '{}'", l, r)
                } else {
                    format!(
                        "Target {} expects '{}', but RHS expression has type '{}'",
                        i + 1,
                        l,
                        r
                    )
                }
            });
            let secondary = first_mismatch.and_then(|(i, (l, _))| match &lhs[i] {
                LVal::E(expr) => self.var_decl_secondary(expr, l),
                LVal::V(_) => None,
            });
            self.emit_with_secondary(
                TypeError::generic(
                    format!(
                        "Types of LHS and RHS are mismatched. LHS: {:?} RHS: {:?}",
                        lhs_t, rhs_t_unfolded
                    ),
                    span.clone(),
                )
                .with_opt_suggestion(hint),
                secondary,
            );
        }
        StatementType::Unit
    }
    // inculdere ExpressionKind::Call in is_lval() per permettere di fare l'assegnamento a funzioni che ritornano tuple
    /// Validates that array dimensions are well-formed.
    ///
    /// A specified dimension (e.g. `[3]`) cannot follow an unspecified one (`[]`).
    /// For example, `int[3][]` is valid but `int[][3]` is not, because the
    /// inner dimension must be known if the outer one is.
    fn dim_check(dims_b: &[bool]) -> bool {
        let mut unspec_bool = false;
        for d_b in dims_b {
            if !*d_b {
                unspec_bool = true;
            }

            if *d_b && unspec_bool {
                return false;
            }
        }
        true
    }

    /// Typechecks an array declaration, verifying that dimension expressions
    /// are integers and that the initializer (if present) matches the declared type.
    fn typecheck_arr_decl(&mut self, vd: &VarDeclaration) {
        // Check out dimensions Convert dims with value to true empty ones to false
        // [1][][2] -> true, false, true
        debug!("Inside array initialzer");
        let dims_bool: Vec<bool> = vd.dims.iter().map(|d| d.is_some()).collect();
        if !Self::dim_check(&dims_bool) {
            self.emit(
                TypeError::generic(
                    format!(
                        "A specified dimension cannot follow after an unspecified one, Array {}",
                        vd.name
                    ),
                    vd.span.clone(),
                )
                .with_suggestion(
                    "Place all sized dimensions before unsized ones (e.g., 'int[3][]' instead of 'int[][3]')",
                ),
            );
        }

        // Only Int indices allowed!
        let dims_e: Vec<Type> = vd
            .dims
            .iter()
            .flatten()
            .map(|e| self.check_expression(e))
            .collect();
        if !dims_e.iter().all(|e_t| is_error(e_t) || *e_t == Type::Int) {
            self.emit(
                TypeError::generic(
                    format!("Non-Int value used as Index into Array!, Array {}", vd.name),
                    vd.span.clone(),
                )
                .with_suggestion("Use an 'int' expression for every array dimension size"),
            );
        }

        // If dimension is specified an initializer is not allowed!
        let has_spec_dim = dims_bool.iter().any(|b| *b);
        match &vd.init {
            Some(e) if has_spec_dim => {
                self.emit(
                    TypeError::generic(
                        "Cannot specify dimensions and initialize array. Not allowed.",
                        vd.span.clone(),
                    )
                    .with_suggestion(format!(
                        "Either omit the dimension sizes (e.g., '{}: {} = ...') or remove the initializer",
                        display_name(&vd.name),
                        vd.var_type
                    )),
                );
                self.check_expression(e);
            }
            Some(e) => {
                let e_t = self.check_expression(e);
                if !is_error(&e_t) {
                    match e_t {
                        Type::Array { elem_type } if *elem_type == Type::Unknown => (),
                        t if t == vd.var_type => (),
                        // Happens when array is returned by function call
                        Type::Tuple { elems } if elems.len() == 1 && elems[0] == vd.var_type => (),
                        t => {
                            self.emit(
                                TypeError::mismatched(
                                    format!("Initializer has wrong type for the array. Found {}", t),
                                    vd.var_type.clone(),
                                    e.span.clone(),
                                )
                                .with_suggestion(format!(
                                    "Provide an initializer of type '{}' (or an empty array literal '{{}}')",
                                    vd.var_type
                                )),
                            );
                        }
                    }
                }
            }
            None => (),
        }
    }
    // cambiato il return type in () e sostituito i return err() con self.emit() per permettere di raccogliere tutti gli errori in self.errors7
    // raccoglie tutti gli errori indipendenti sulla dichiarazione array senza fermerasi al primo panic!
    /// Typechecks the left-hand side of an assignment.
    ///
    /// For [`LVal::V`], adds the variable to the symbol table.
    /// For [`LVal::E`], checks that the expression is a valid l-value.
    pub fn typecheck_lval(&mut self, l: &LVal) -> Result<Type, TypeError> {
        let err_start = self.errors.len();
        let res = self.check_lval(l);
        if let Some(err) = self.first_error_since(err_start) {
            Err(err)
        } else {
            Ok(res)
        }
    }

    fn check_lval(&mut self, l: &LVal) -> Type {
        match l {
            LVal::E(Expression {
                kind: ExpressionKind::Var(n),
                ..
            }) if n == "_" => Type::Unknown,
            LVal::E(e) => self.check_expression(e),
            LVal::V(vd) => {
                self.check_type_exists(&vd.var_type, &vd.span);
                // add to symbol table
                self.symtab
                    .add_local_var(vd.name.clone(), vd.var_type.clone());
                self.decl_spans.insert(vd.name.clone(), vd.span.clone());
                vd.var_type.clone()
            }
        }
    }
    // estrarre fn check_ival e mettere una funzione pubblica typecheck_ival() che gestisce gli errori in modo da raccoglierli tutti in self.errors
    // mantiene la borrow su symtab per permettere di registrare la variabile anche se ha problemi

    /// Typechecks an expression, returning its [`Type`].
    ///
    /// Public wrapper kept for WTAC generation: `Err` holds the first error
    /// emitted while checking this expression.
    pub fn typecheck_expression(&mut self, expr: &Expression) -> Result<Type, TypeError> {
        let err_start = self.errors.len();
        let t = self.check_expression(expr);
        if let Some(err) = self.first_error_since(err_start) {
            Err(err)
        } else {
            Ok(t)
        }
    }

    /// Typechecks an expression. New errors are emitted; the returned type is
    /// `Type::Error` when the expression is ill-typed (or already broken).
    fn check_expression(&mut self, expr: &Expression) -> Type {
        match &expr.kind {
            // Nodo rotto dal parser: errore già segnalato, non emettere nulla
            ExpressionKind::Error => Type::Error,
            ExpressionKind::Var(name) => self.check_var(name, &expr.span),
            ExpressionKind::Int(_) => Type::Int,
            ExpressionKind::Bool(_) => Type::Bool,
            ExpressionKind::ArrayLit(es) => {
                let es_t: Vec<Type> = es.iter().map(|e| self.check_expression(e)).collect();
                if es_t.iter().any(is_error) {
                    return Type::Error;
                }
                match es_t.as_slice() {
                    [] => Type::Array {
                        elem_type: Box::new(Type::Unknown),
                    }, // {} case
                    [x, rest @ ..] => {
                        if !rest.iter().all(|e_t| *x == *e_t) {
                            self.emit(
                                TypeError::generic(
                                    format!(
                                        "Not all elements in array literal have same type. Types: {:?}",
                                        es_t
                                    ),
                                    expr.span.clone(),
                                )
                                .with_suggestion(format!(
                                    "Make all elements in the array literal have the same type (the first element is '{}')",
                                    x
                                )),
                            );
                            return Type::Error;
                        }
                        Type::Array {
                            elem_type: Box::new(x.clone()),
                        }
                    }
                }
            }
            ExpressionKind::Unary(op, e) => {
                let e_ty = self.check_expression(e);
                if is_error(&e_ty) {
                    return Type::Error;
                }
                let expected = match op {
                    UnaryOp::Neg => Type::Int,
                    UnaryOp::Not => Type::Bool,
                };
                if e_ty != expected {
                    let hint = match (op, &e_ty) {
                        (UnaryOp::Neg, Type::Bool) => {
                            "Use '!' for boolean negation (unary '-' requires 'int')".to_string()
                        }
                        (UnaryOp::Not, Type::Int) => {
                            "Use '-' for integer negation or '== 0' to test for zero (unary '!' requires 'bool')"
                                .to_string()
                        }
                        (UnaryOp::Neg, _) => "Unary '-' requires an 'int' operand".to_string(),
                        (UnaryOp::Not, _) => "Unary '!' requires a 'bool' operand".to_string(),
                    };
                    self.emit(
                        TypeError::mismatched(
                            format!("Expression has wrong type in Unary. Found {}", e_ty),
                            expected,
                            expr.span.clone(),
                        )
                        .with_suggestion(hint),
                    );
                    return Type::Error;
                }
                e_ty
            }
            ExpressionKind::Binary(bin_op, e1, e2) => self.typecheck_binary(bin_op, e1, e2),
            ExpressionKind::Call { name, args } => self.typecheck_fun_call(name, args, &expr.span),
            ExpressionKind::Subscript(e1, e2) => {
                let arr_t = self.check_expression(e1);
                let idx_t = self.check_expression(e2);
                if is_error(&arr_t) || is_error(&idx_t) {
                    return Type::Error;
                }
                match (&arr_t, &idx_t) {
                    (Type::Array { elem_type }, Type::Int) => *elem_type.clone(),
                    (_, Type::Int) => {
                        let hint = match &arr_t {
                            Type::Record(rec_name) => format!(
                                "Use '.' to access fields of record '{}' (only arrays can be indexed with '[...]')",
                                rec_name
                            ),
                            _ => "Only array types ('T[]') can be indexed with '[...]'".to_string(),
                        };
                        let secondary = self.var_decl_secondary(e1, &arr_t);
                        self.emit_with_secondary(
                            TypeError::generic(
                                format!("Trying to Index into non-array. Found {}", arr_t),
                                expr.span.clone(),
                            )
                            .with_suggestion(hint),
                            secondary,
                        );
                        Type::Error
                    }
                    (_, _) => {
                        self.emit(
                            TypeError::generic(
                                format!("Array Index must be an integer. Found {}", idx_t),
                                expr.span.clone(),
                            )
                            .with_suggestion("Use an expression of type 'int' as the array index"),
                        );
                        Type::Error
                    }
                }
            }
            ExpressionKind::Dot(e, field) => {
                let e_ty = self.check_expression(e);
                if is_error(&e_ty) {
                    return Type::Error;
                }
                let Type::Record(name) = &e_ty else {
                    let hint = if is_arr(&e_ty) && field == "length" {
                        "In Eta, get an array's length with 'length(arr)' instead of 'arr.length'"
                            .to_string()
                    } else {
                        format!("Field access '.{}' is only valid on record values", field)
                    };
                    let secondary = self.var_decl_secondary(e, &e_ty);
                    self.emit_with_secondary(
                        TypeError::generic(
                            format!("Expression in Dot has to be Record Type! Found {}", e_ty),
                            expr.span.clone(),
                        )
                        .with_suggestion(hint),
                        secondary,
                    );
                    return Type::Error;
                };
                // get_opt invece di get_attr: il record potrebbe non esistere
                let lookup = match self.symtab.get_opt(name) {
                    Some(Entry {
                        attr: Attr::Record(rec),
                        ..
                    }) => match rec.find(field) {
                        Some(m) => Ok(Some(m.member_t.clone())),
                        None => {
                            let fields: Vec<String> =
                                rec.members.iter().map(|(n, _)| n.clone()).collect();
                            Err(fields)
                        }
                    },
                    _ => Ok(None),
                };
                match lookup {
                    Ok(Some(t)) => t,
                    Err(fields) => {
                        let hint = if fields.is_empty() {
                            format!("Record '{}' defines no fields", name)
                        } else if let Some(best) =
                            closest_match(field, fields.iter().map(String::as_str))
                        {
                            format!(
                                "Did you mean '.{}'? Available fields on '{}': {}",
                                best,
                                name,
                                fields.join(", ")
                            )
                        } else {
                            format!("Available fields on '{}': {}", name, fields.join(", "))
                        };
                        let secondary =
                            self.decl_secondary(name, format!("Record '{}' defined here", name));
                        self.emit_with_secondary(
                            TypeError::generic(
                                format!("Field {} does not exist in Record {}", field, name),
                                expr.span.clone(),
                            )
                            .with_suggestion(hint),
                            secondary,
                        );
                        Type::Error
                    }
                    // Record inesistente: già segnalato da check_type_exists
                    // sulla dichiarazione della variabile, qui silenzio
                    Ok(None) => Type::Error,
                }
            }
        }
    }

    /// Type of a variable used as a value.
    fn check_var(&mut self, name: &str, span: &logos::Span) -> Type {
        if name == "_" {
            self.emit(
                TypeError::generic(
                    "'_' can only be used on the left-hand side of an assignment",
                    span.clone(),
                )
                .with_suggestion("Replace '_' with a declared variable or value expression"),
            );
            return Type::Error;
        }
        let lookup = match self.symtab.get_opt(name) {
            // Il resolver ha già segnalato "Undefined Variable": silenzio
            None => return Type::Error,
            Some(Entry {
                t,
                attr: Attr::Local | Attr::Global,
            }) => Ok(t.clone()),
            Some(Entry {
                attr: Attr::Fun { .. },
                ..
            }) => Err((
                format!("To call '{}', add parentheses: '{}(...)'", name, name),
                format!("Function '{}' defined here", name),
            )),
            Some(Entry {
                attr: Attr::Record(_),
                ..
            }) => Err((
                format!(
                    "To construct a '{}', call its constructor: '{}(...)'",
                    name, name
                ),
                format!("Record '{}' defined here", name),
            )),
        };
        match lookup {
            Ok(t) => t,
            Err((hint, sec_msg)) => {
                let secondary = self.decl_secondary(name, sec_msg);
                self.emit_with_secondary(
                    TypeError::generic(
                        format!("{} is a function or a record, not a variable", name),
                        span.clone(),
                    )
                    .with_suggestion(hint),
                    secondary,
                );
                Type::Error
            }
        }
    }

    /// Typechecks a function call expression.
    ///
    /// Rejects calls to functions with no return value (those are procedure calls
    /// and must appear as statements).
    fn typecheck_fun_call(&mut self, name: &str, args: &[Expression], span: &logos::Span) -> Type {
        match self.check_fun_args(name, args, span) {
            Type::Tuple { elems } if elems.is_empty() => {
                let secondary = self.decl_secondary(
                    name,
                    format!("'{}' defined here with no return type", name),
                );
                self.emit_with_secondary(
                    TypeError::generic(
                        format!(
                            "Function call needs non-empty return type. Function was {}",
                            name
                        ),
                        span.clone(),
                    )
                    .with_suggestion(format!(
                        "Call '{}(...)' as a standalone statement instead of in an expression, or add a return type to '{}'",
                        name, name
                    )),
                    secondary,
                );
                Type::Error
            }
            t => t,
        }
    }

    /// Shared helper for function and procedure calls. Verifies that argument
    /// types match the parameter types in the function signature.
    fn check_fun_args(&mut self, name: &str, args: &[Expression], span: &logos::Span) -> Type {
        let args_t: Vec<Type> = args.iter().map(|arg| self.check_expression(arg)).collect();

        // Copiamo la firma per rilasciare il borrow su symtab prima di emit()
        let sig: Result<(Vec<Type>, Vec<Type>), Type> = match self.symtab.get_opt(name) {
            // Il resolver ha già segnalato "Function ... was not declared": silenzio
            None => return Type::Error,
            Some(Entry {
                t:
                    Type::FunType {
                        param_types,
                        ret_type,
                    },
                attr: Attr::Fun { .. },
            }) => Ok((param_types.clone(), ret_type.clone())),
            // Record Constructor!
            Some(Entry {
                t,
                attr: Attr::Record(rec_entry),
            }) => Ok((
                rec_entry
                    .members
                    .iter()
                    .map(|(_, m)| m.member_t.clone())
                    .collect(),
                vec![t.clone()],
            )),
            // Esiste ma è una variabile (es. x(3) con x: int)
            Some(Entry { t, .. }) => Err(t.clone()),
        };
        let (param_t, ret_t) = match sig {
            Ok(s) => s,
            Err(var_t) => {
                let secondary = self.decl_secondary(
                    name,
                    format!("'{}' was declared here as '{}'", display_name(name), var_t),
                );
                self.emit_with_secondary(
                    TypeError::generic(format!("{} is not a function", name), span.clone())
                        .with_suggestion(format!(
                            "'{}' is a variable of type '{}', not a function; remove '(...)' or check the function name",
                            display_name(name),
                            var_t
                        )),
                    secondary,
                );
                return Type::Error;
            }
        };

        if param_t.len() != args.len() {
            let secondary = self.decl_secondary(
                name,
                format!(
                    "'{}' defined here expecting {} argument(s) ({})",
                    name,
                    param_t.len(),
                    format_type_list(&param_t)
                ),
            );
            self.emit_with_secondary(
                TypeError::generic(
                    format!(
                        "Number of arguments provided does not fit with function type.\n Function {} Param Type : {:?} and Arguments {:?}",
                        name, param_t, args
                    ),
                    span.clone(),
                )
                .with_suggestion(format!(
                    "'{}' expects {} argument(s) ({}), but {} were passed",
                    name,
                    param_t.len(),
                    format_type_list(&param_t),
                    args.len()
                )),
                secondary,
            );
        } else if !param_t
            .iter()
            .zip(args_t.iter())
            .all(|(t1, t2)| Self::eq_mod_unknown(t1, t2))
        {
            let hint = param_t
                .iter()
                .zip(args_t.iter())
                .enumerate()
                .find(|(_, (expected, found))| !Self::eq_mod_unknown(expected, found))
                .map(|(i, (expected, found))| {
                    format!(
                        "Argument {} of '{}' expects '{}', but found '{}'",
                        i + 1,
                        name,
                        expected,
                        found
                    )
                });
            let secondary = self.decl_secondary(
                name,
                format!(
                    "'{}' defined here with parameter types ({})",
                    name,
                    format_type_list(&param_t)
                ),
            );
            self.emit_with_secondary(
                TypeError::generic(
                    format!(
                        "Some arguments do not have the the correct type.\n Function {}",
                        name
                    ),
                    span.clone(),
                )
                .with_opt_suggestion(hint),
                secondary,
            );
        }
        // Anche con argomenti sbagliati il tipo di ritorno è noto:
        // restituirlo evita errori a cascata nel chiamante
        match ret_t.len() {
            0 => Type::Tuple { elems: vec![] }, // Used for procedures!
            1 => ret_t[0].clone(),
            _ => Type::Tuple { elems: ret_t },
        }
    }

    /// Typechecks a binary operation. Arithmetic operators require `int` operands,
    /// comparison operators require matching types and return `bool`, and
    /// logical operators require `bool` operands.
    fn typecheck_binary(&mut self, op: &BinOp, e1: &Expression, e2: &Expression) -> Type {
        let e1_ty = self.check_expression(e1);
        let e2_ty = self.check_expression(e2);
        if is_error(&e1_ty) || is_error(&e2_ty) {
            return Type::Error;
        }

        match op {
            BinOp::Add if is_arr(&e1_ty) && is_arr(&e2_ty) => {
                if !Self::eq_mod_unknown(&e1_ty, &e2_ty) {
                    self.emit(
                        TypeError::generic(
                            format!("Array Types are not equal. Found {} and {}", e1_ty, e2_ty),
                            e1.span.clone(),
                        )
                        .with_suggestion(format!(
                            "Both sides of array concatenation '+' must have the same array type (found '{}' and '{}')",
                            e1_ty, e2_ty
                        )),
                    );
                    return Type::Error;
                }
                Self::unify(&e1_ty, &e2_ty)
            }
            BinOp::Add | BinOp::Sub | BinOp::Mult | BinOp::Div | BinOp::Mod
                if e1_ty == Type::Int && e2_ty == Type::Int =>
            {
                Type::Int
            }
            BinOp::Lt | BinOp::Leq | BinOp::Gt | BinOp::Geq
                if e1_ty == Type::Int && e2_ty == Type::Int =>
            {
                Type::Bool
            }
            BinOp::And | BinOp::Or if e1_ty == Type::Bool && e2_ty == Type::Bool => Type::Bool,
            BinOp::Eq | BinOp::Neq if e1_ty == e2_ty => Type::Bool,
            _ => {
                let sym = binop_str(op);
                let hint = match op {
                    BinOp::Add => {
                        "Use two 'int' operands or two arrays of the same type with '+'".to_string()
                    }
                    BinOp::Sub | BinOp::Mult | BinOp::Div | BinOp::Mod => {
                        format!("Use two 'int' operands with '{}'", sym)
                    }
                    BinOp::Lt | BinOp::Leq | BinOp::Gt | BinOp::Geq => {
                        format!("Use two 'int' operands with '{}'", sym)
                    }
                    BinOp::And | BinOp::Or => format!("Use two 'bool' operands with '{}'", sym),
                    BinOp::Eq | BinOp::Neq => format!(
                        "Both sides of '{}' must have the same type (found '{}' and '{}')",
                        sym, e1_ty, e2_ty
                    ),
                };
                self.emit(
                    TypeError::generic(
                        format!(
                            "Binary Operation with invalid Type! e1 : {} e2 : {}",
                            e1_ty, e2_ty
                        ),
                        e1.span.clone(),
                    )
                    .with_suggestion(hint),
                );
                Type::Error
            }
        }
    }
}

/// Returns `true` if an [`LVal`] is a valid assignment target.
///
/// Variables, subscripts, and field accesses are valid l-values.
/// Literals, binary operations, and function calls are not.
fn is_lval(l: &LVal) -> bool {
    match l {
        LVal::V(_) => true,
        LVal::E(e) => matches!(
            e.kind,
            ExpressionKind::Var(..) | ExpressionKind::Dot(..) | ExpressionKind::Subscript(..)
        ),
    }
}

/// Returns `true` if the type is an array type.
pub fn is_arr(t: &Type) -> bool {
    matches!(t, Type::Array { .. })
}
/// Returns `true` if `t` is `Type::Error` or contains `Type::Error`.
fn is_error(t: &Type) -> bool {
    match t {
        Type::Error => true,
        Type::Array { elem_type } => is_error(elem_type),
        Type::Tuple { elems } => elems.iter().any(is_error),
        _ => false,
    }
}

/// Rimuove il suffisso `.N` aggiunto dal resolver (es. `n.2` -> `n`).
fn display_name(name: &str) -> &str {
    name.split('.').next().unwrap_or(name)
}

/// Formatta una lista di tipi in modo leggibile (`int, bool`).
fn format_type_list(tys: &[Type]) -> String {
    tys.iter()
        .map(|t| t.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Rappresentazione sorgente di un operatore binario (`BinOp` non implementa `Display`).
fn binop_str(op: &BinOp) -> &'static str {
    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mult => "*",
        BinOp::Div => "/",
        BinOp::Mod => "%",
        BinOp::And => "&",
        BinOp::Or => "|",
        BinOp::Lt => "<",
        BinOp::Leq => "<=",
        BinOp::Gt => ">",
        BinOp::Geq => ">=",
        BinOp::Eq => "==",
        BinOp::Neq => "!=",
    }
}

/// Distanza di Levenshtein per suggerimenti "Did you mean ...?".
fn levenshtein(a: &str, b: &str) -> usize {
    let b_chars: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    let mut curr = vec![0; b_chars.len() + 1];
    for (i, ca) in a.chars().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b_chars.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b_chars.len()]
}

/// Trova il candidato più simile entro distanza <= 2 (<= 1 per nomi brevi).
fn closest_match<'a>(
    needle: &str,
    candidates: impl IntoIterator<Item = &'a str>,
) -> Option<&'a str> {
    let max_dist = match needle.len() {
        0 | 1 => 0,
        2 | 3 => 1,
        _ => 2,
    };
    candidates
        .into_iter()
        .filter_map(|c| {
            let d = levenshtein(needle, c);
            (d > 0 && d <= max_dist).then_some((d, c))
        })
        .min_by_key(|(d, c)| (*d, *c))
        .map(|(_, c)| c)
}
