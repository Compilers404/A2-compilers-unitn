# **Assignment 2**: Better diagnostics

**Group 404** ([repo link](https://github.com/Compilers404/A2-compilers-unitn/)): Francesco Bertaiola, Serena Federici, Maria Eduarda Tosetti Guerra

## Solution

In summary, our solution consisted of replacing early exits across the compiler pipeline with non-blocking error collection, using a shared `Diagnostic` type that stores the error type that was previously returned, along with secondary span, suggestion and severity.

In particular, the parser collects lexical errors without aborting, recovers from syntax errors via context-specific synchronization, and emits `Error` placeholders so later passes can keep walking the AST. The resolver similarly accumulates errors while continuing to traverse all scopes and declarations and marking unresolved nodes so that typechecking can continue safely. All the compiler phases track declaration spans to attach secondary spans and suggestions when they could be meaningful.

Finally, the compilation driver gathers and sorts all diagnostics by span before halting prior to IR generation.

It is important to notice that we added two severity types: *Error* and *Warning*. If the compiler checks that only warnings were added to the `Diagnostic` vector, it prints the warning and proceeds with the IR generation.

## Files changed

- `rwetac/src/error.rs`: New file created to add useful types for error reporting. Added the *Diagnostic* struct, *ErrorKind* struct and *Severity* enum, with nice error formatting.
- `rwetac/src/types.rs`: Added *Type::Error*.
- `rwetac/src/lexer.rs`: Added error propagation.
- `rwetac/src/parser.rs`: Added the *Diagnostic* vector to the **Parser** and changed error recovery logic. Introduced *Error* variant creation and synchronization logic.
- `rwetac/src/resolver.rs`: Added a *Diagnostic* vector to the **Resolver** and changed error reporting and recovery logic. An edit distance algorithm (Damerau-Levenshtein distance) was implemented to provide typo suggestions for undeclared identifiers by finding the closest matching name in scope.
- `rwetac/src/typecheck.rs`: Added a *Diagnostic* vector to the **Typechecker** and updated the typechecker to skip the AST nodes that contain errors.
- `rwetac/src/compile.rs`: Adapted to the changes on the previously mentioned files. Stores all errors in a `Diagnostic` vector and stops the compilation process before WTAC generation if any errors are found.
- `rwetac/src/source_map.rs`: Added the methods `get_span_source` and `get_line_source` to the *SourceMap*, which return a specific part of the source code in Rustc-style rendering.
- `rwetac/src/ast.rs`: *ExpressionKind::Error* node was added to the *ExpressionKind* enum and *resolved* field was added to *StatementKind::Procedure*.
- `rwetac/src/stmt.rs`: Small change to add the new `resolved` field to a *StatementKind::Procedure* instance.
- `rwetac/src/wtac/wtac_gen/expr.rs`: Added the *ExpressionKind::Error* variant to a match.
- `tests/`: The 10 tests requested by the assignment were added in this folder.

## Lessons learnt

The main one: this assignment forced us to deeply learn the various problems and errors that can arise from compilation. We are all used to reading and following them, but we never thought about the logic behind it. For example, we realized that it is particularly important, for each stage of the compiler, to signal found errors to later stages. Other lessons we have learned:

- Useful diagnostics require carrying data from the start.
- Synchronization is vital to make progress in reporting errors while preserving valid code.
