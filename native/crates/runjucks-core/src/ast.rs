//! Abstract syntax tree for templates after [`crate::parser::parse`].
//!
//! [`Expr`] covers outputs (`{{ … }}`) including literals, variables, and operators
//! (aligned with Nunjucks [`parseExpression`](https://github.com/mozilla/nunjucks/blob/master/nunjucks/src/parser.js)).

use serde_json::Value;
use std::sync::Arc;

/// One branch of an `{% if %}` / `{% elif %}` / `{% else %}` chain.
#[derive(Debug, PartialEq)]
pub struct IfBranch {
    /// Condition; [`None`] for `{% else %}`.
    pub cond: Option<Expr>,
    pub body: Vec<Node>,
}

/// One formal parameter in a `{% macro %}` header (`a` or `a = expr`).
#[derive(Debug, PartialEq)]
pub struct MacroParam {
    pub name: String,
    /// Default expression evaluated in the **caller's** scope when the argument is omitted.
    pub default: Option<Expr>,
}

/// A template macro definition (`{% macro name(args) %}…{% endmacro %}`).
#[derive(Debug, PartialEq)]
pub struct MacroDef {
    pub name: String,
    pub params: Vec<MacroParam>,
    pub body: Vec<Node>,
}

/// Loop binding list after `for` (`x` or `k, v` or `a, b, c`).
#[derive(Debug, Clone, PartialEq)]
pub enum ForVars {
    Single(String),
    Multi(Vec<String>),
}

/// One `{% case expr %}…` branch inside `{% switch %}`.
#[derive(Debug, PartialEq)]
pub struct SwitchCase {
    pub cond: Expr,
    pub body: Vec<Node>,
}

/// Template structure produced by the parser.
///
/// - [`Node::Root`]: sequence of top-level fragments (text + outputs).
/// - [`Node::Text`]: literal characters from the template.
/// - [`Node::Output`]: one or more [`Expr`] values to evaluate and concatenate (filters etc. are future work).
#[derive(Debug, PartialEq)]
pub enum Node {
    /// Container for sibling template fragments.
    Root(Vec<Node>),
    /// Raw text between (or outside) template tags (shared across clones of the AST).
    Text(Arc<str>),
    /// Content inside `{{` … `}}` after expression parsing.
    Output(Vec<Expr>),
    /// `{% if %}`, optional `{% elif %}`, optional `{% else %}`, `{% endif %}`.
    If { branches: Vec<IfBranch> },
    /// `{% for var in iter %} … {% endfor %}` (optional `{% else %}` before `endfor`).
    For {
        vars: ForVars,
        iter: Expr,
        body: Vec<Node>,
        else_body: Option<Vec<Node>>,
    },
    /// `{% set a = expr %}`, `{% set a, b = expr %}`, or `{% set a %}…{% endset %}`.
    Set {
        targets: Vec<String>,
        value: Option<Expr>,
        body: Option<Vec<Node>>,
    },
    /// `{% include expr %}` with optional `ignore missing` — template name from expression.
    ///
    /// `with_context`: `None` / `Some(true)` — current frame stack; `Some(false)` — isolated root
    /// context (template globals only; matches Jinja `without context` / Nunjucks-style isolation).
    Include {
        template: Expr,
        ignore_missing: bool,
        with_context: Option<bool>,
    },
    /// `{% switch expr %}{% case c %}…{% default %}…{% endswitch %}`.
    Switch {
        expr: Expr,
        cases: Vec<SwitchCase>,
        default_body: Option<Vec<Node>>,
    },
    /// `{% extends expr %}` — template name from any expression (e.g. quoted string or variable); must appear before meaningful child content.
    Extends { parent: Expr },
    /// `{% block name %}…{% endblock %}` — default body when used in a base layout.
    /// Body shared across clones so block collection and block rendering stay linear in nesting depth.
    Block { name: String, body: Arc<[Node]> },
    /// `{% macro name(a, b) %}…{% endmacro %}` — emits no output; registers a macro for the current template.
    MacroDef(MacroDef),
    /// `{% import expr as alias %}` — loads a template and exposes its top-level macros under `alias` (`alias.macro()`).
    Import {
        template: Expr,
        alias: String,
        /// `Some(true)` = `with context` (parent context when evaluating top-level `{% set %}` and macro bodies);
        /// `Some(false)` or omitted = isolated (Nunjucks default).
        with_context: Option<bool>,
    },
    /// `{% from expr import a, b as c %}` — imports named macros into the current macro scope.
    FromImport {
        template: Expr,
        /// `(exported_name, alias)` where `alias` is the local name (same as exported if `None`).
        names: Vec<(String, Option<String>)>,
        with_context: Option<bool>,
    },
    /// `{% filter name %}…{% endfilter %}` — render body to a string, then apply a builtin filter.
    FilterBlock {
        name: String,
        args: Vec<Expr>,
        /// `name = value` keyword arguments (passed as trailing `__keywords: true` object, Nunjucks-style).
        kwargs: Vec<(String, Expr)>,
        body: Vec<Node>,
    },
    /// `{% call macro(args) %}…{% endcall %}` — macro may invoke `caller()` to render this body.
    /// Optional `{% call(a, b) m() %}` — `caller(x, y)` passes arguments into the call body scope.
    CallBlock {
        caller_params: Arc<[MacroParam]>,
        callee: Expr,
        body: Arc<[Node]>,
    },
    /// `{% asyncEach var in iter %} … {% endeach %}` — sequential async iteration.
    /// Each iteration body is awaited sequentially; async filters/globals within the body can suspend.
    AsyncEach {
        vars: ForVars,
        iter: Expr,
        body: Vec<Node>,
        else_body: Option<Vec<Node>>,
    },
    /// `{% asyncAll var in iter %} … {% endall %}` — parallel async iteration.
    /// All iteration bodies are rendered concurrently; results are concatenated in iteration order.
    AsyncAll {
        vars: ForVars,
        iter: Expr,
        body: Vec<Node>,
        else_body: Option<Vec<Node>>,
    },
    /// `{% ifAsync cond %} … {% endif %}` — async condition evaluation.
    IfAsync { branches: Vec<IfBranch> },
    /// Custom extension tag (`addExtension` / [`Environment::register_extension`](crate::environment::Environment::register_extension)).
    ExtensionTag {
        extension_name: String,
        /// Opening tag name (e.g. `echo`).
        tag: String,
        /// Raw source after the tag name until `%}` (trimmed).
        args: String,
        /// Block body when the extension declares an end tag.
        body: Option<Vec<Node>>,
    },
}

/// Comparison operators in a Nunjucks-style chain (`a == b < c`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompareOp {
    Eq,
    StrictEq,
    Ne,
    StrictNe,
    Lt,
    Gt,
    Le,
    Ge,
}

/// Binary operators (arithmetic, logical short-circuit forms use these in the AST).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Mod,
    Pow,
    /// String concatenation (`~`), compiled as `+ "" +` in Nunjucks JS output.
    Concat,
    And,
    Or,
    /// Membership ([`runtime.inOperator` in Nunjucks](https://github.com/mozilla/nunjucks/blob/master/nunjucks/src/lib.js)).
    In,
    /// `is` test (right-hand side is typically a variable naming the test).
    Is,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Not,
    Neg,
    Pos,
    /// Parenthesized `+`/`-` chain, e.g. `(1 + 2)`. Evaluates to its inner expression;
    /// it only records that the parentheses stop the JS-level reassociation of a
    /// preceding `~` (compiled as `+ "" +`) with the chain.
    Group,
}

/// Expression inside a variable tag or tag body (when wired up).
#[derive(Debug, PartialEq)]
pub enum Expr {
    /// JSON literal (numbers, strings, booleans, null).
    Literal(Value),
    /// Context key; non-existent keys render as empty (Nunjucks-style).
    Variable(String),
    /// Attribute access: `base.attr` (Nunjucks `LookupVal`).
    GetAttr {
        base: Box<Expr>,
        attr: String,
    },
    /// Subscript: `base[index]` or Jinja-style `base[start:stop:step]`.
    GetItem {
        base: Box<Expr>,
        /// Single index, or [`Expr::Slice`] for `:` subscripts.
        index: Box<Expr>,
    },
    /// Slice inside `[ … ]` (`start:stop:step`; any part may be omitted).
    Slice {
        start: Option<Box<Expr>>,
        stop: Option<Box<Expr>>,
        step: Option<Box<Expr>>,
    },
    /// Function-style call `callee(args…)` (runtime may be limited until globals exist).
    Call {
        callee: Box<Expr>,
        args: Vec<Expr>,
        /// `name = value` arguments (applied after positionals; unknown names ignored, Nunjucks-style).
        kwargs: Vec<(String, Expr)>,
    },
    /// Filter pipeline step: `input | name` or `input | name(arg, …, k=v)`.
    Filter {
        name: String,
        input: Box<Expr>,
        args: Vec<Expr>,
        /// `name = value` keyword arguments (passed as trailing `__keywords: true` object, Nunjucks-style).
        kwargs: Vec<(String, Expr)>,
    },
    /// Array literal `[a, b, …]` with arbitrary expressions.
    List(Vec<Expr>),
    /// Object literal `{ key: val, …}` (keys are expressions, usually strings or identifiers).
    Dict(Vec<(Expr, Expr)>),
    /// Python-style conditional: `body if cond else else_`.
    InlineIf {
        cond: Box<Expr>,
        then_expr: Box<Expr>,
        else_expr: Option<Box<Expr>>,
    },
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    /// Chained comparisons (`a == b < c` → left-associative JS-style emit in Nunjucks).
    Compare {
        head: Box<Expr>,
        rest: Vec<(CompareOp, Expr)>,
    },
    /// JavaScript-style regex literal `r/pattern/flags` ([Nunjucks lexer](https://github.com/mozilla/nunjucks/blob/master/nunjucks/src/lexer.js)).
    RegexLiteral {
        /// Raw pattern body between slashes (may contain `\/` escapes).
        pattern: String,
        /// Flag letters `g`, `i`, `m`, `y` (subset of ECMAScript).
        flags: String,
    },
}

/// Iterative teardown of deeply nested ASTs.
///
/// The derived drop glue recurses once per nesting level, so dropping the AST of a deeply nested
/// template (or a long operator chain) can overflow the stack. These implementations move children
/// onto a heap worklist instead, which keeps teardown stack usage constant.
mod iterative_drop {
    use super::{Expr, IfBranch, MacroDef, MacroParam, Node, SwitchCase};

    enum Item {
        Node(Node),
        Expr(Expr),
    }

    fn take_nodes(nodes: &mut Vec<Node>, out: &mut Vec<Item>) {
        out.extend(std::mem::take(nodes).into_iter().map(Item::Node));
    }

    fn take_exprs(exprs: &mut Vec<Expr>, out: &mut Vec<Item>) {
        out.extend(std::mem::take(exprs).into_iter().map(Item::Expr));
    }

    fn take_expr(e: &mut Expr, out: &mut Vec<Item>) {
        out.push(Item::Expr(std::mem::replace(e, Expr::Variable(String::new()))));
    }

    fn take_boxed(e: &mut Box<Expr>, out: &mut Vec<Item>) {
        take_expr(e.as_mut(), out);
    }

    fn take_branches(branches: &mut [IfBranch], out: &mut Vec<Item>) {
        for b in branches {
            if let Some(c) = b.cond.as_mut() {
                take_expr(c, out);
            }
            take_nodes(&mut b.body, out);
        }
    }

    fn take_params(params: &mut [MacroParam], out: &mut Vec<Item>) {
        for p in params {
            if let Some(d) = p.default.as_mut() {
                take_expr(d, out);
            }
        }
    }

    fn detach_node_children(node: &mut Node, out: &mut Vec<Item>) {
        match node {
            Node::Root(nodes) => take_nodes(nodes, out),
            Node::Text(_) => {}
            Node::Output(exprs) => take_exprs(exprs, out),
            Node::If { branches } | Node::IfAsync { branches } => take_branches(branches, out),
            Node::For {
                iter,
                body,
                else_body,
                ..
            }
            | Node::AsyncEach {
                iter,
                body,
                else_body,
                ..
            }
            | Node::AsyncAll {
                iter,
                body,
                else_body,
                ..
            } => {
                take_expr(iter, out);
                take_nodes(body, out);
                if let Some(e) = else_body.as_mut() {
                    take_nodes(e, out);
                }
            }
            Node::Set { value, body, .. } => {
                if let Some(v) = value.as_mut() {
                    take_expr(v, out);
                }
                if let Some(b) = body.as_mut() {
                    take_nodes(b, out);
                }
            }
            Node::Include { template, .. }
            | Node::Extends { parent: template }
            | Node::Import { template, .. }
            | Node::FromImport { template, .. } => take_expr(template, out),
            Node::Switch {
                expr,
                cases,
                default_body,
            } => {
                take_expr(expr, out);
                for c in cases.iter_mut() {
                    let SwitchCase { cond, body } = c;
                    take_expr(cond, out);
                    take_nodes(body, out);
                }
                if let Some(d) = default_body.as_mut() {
                    take_nodes(d, out);
                }
            }
            Node::Block { body, .. } => {
                if let Some(nodes) = std::sync::Arc::get_mut(body) {
                    for n in nodes.iter_mut() {
                        out.push(Item::Node(std::mem::replace(
                            n,
                            Node::Text(std::sync::Arc::from("")),
                        )));
                    }
                }
            }
            Node::MacroDef(MacroDef { params, body, .. }) => {
                take_params(params, out);
                take_nodes(body, out);
            }
            Node::FilterBlock {
                args, kwargs, body, ..
            } => {
                take_exprs(args, out);
                for (_, v) in kwargs.iter_mut() {
                    take_expr(v, out);
                }
                take_nodes(body, out);
            }
            Node::CallBlock {
                caller_params,
                callee,
                body,
            } => {
                if let Some(params) = std::sync::Arc::get_mut(caller_params) {
                    take_params(params, out);
                }
                take_expr(callee, out);
                if let Some(nodes) = std::sync::Arc::get_mut(body) {
                    for n in nodes.iter_mut() {
                        out.push(Item::Node(std::mem::replace(n, Node::Text(std::sync::Arc::from("")))));
                    }
                }
            }
            Node::ExtensionTag { body, .. } => {
                if let Some(b) = body.as_mut() {
                    take_nodes(b, out);
                }
            }
        }
    }

    fn detach_expr_children(expr: &mut Expr, out: &mut Vec<Item>) {
        match expr {
            Expr::Literal(_) | Expr::Variable(_) | Expr::RegexLiteral { .. } => {}
            Expr::GetAttr { base, .. } => take_boxed(base, out),
            Expr::GetItem { base, index } => {
                take_boxed(base, out);
                take_boxed(index, out);
            }
            Expr::Slice { start, stop, step } => {
                for s in [start, stop, step].into_iter().flatten() {
                    take_boxed(s, out);
                }
            }
            Expr::Call { callee, args, kwargs } => {
                take_boxed(callee, out);
                take_exprs(args, out);
                for (_, v) in kwargs.iter_mut() {
                    take_expr(v, out);
                }
            }
            Expr::Filter {
                input, args, kwargs, ..
            } => {
                take_boxed(input, out);
                take_exprs(args, out);
                for (_, v) in kwargs.iter_mut() {
                    take_expr(v, out);
                }
            }
            Expr::List(items) => take_exprs(items, out),
            Expr::Dict(pairs) => {
                for (k, v) in pairs.iter_mut() {
                    take_expr(k, out);
                    take_expr(v, out);
                }
            }
            Expr::InlineIf {
                cond,
                then_expr,
                else_expr,
            } => {
                take_boxed(cond, out);
                take_boxed(then_expr, out);
                if let Some(e) = else_expr.as_mut() {
                    take_boxed(e, out);
                }
            }
            Expr::Unary { expr, .. } => take_boxed(expr, out),
            Expr::Binary { left, right, .. } => {
                take_boxed(left, out);
                take_boxed(right, out);
            }
            Expr::Compare { head, rest } => {
                take_boxed(head, out);
                for (_, e) in rest.iter_mut() {
                    take_expr(e, out);
                }
            }
        }
    }

    fn drain(mut stack: Vec<Item>) {
        while let Some(item) = stack.pop() {
            match item {
                // Dropping the emptied node/expression afterwards is shallow.
                Item::Node(mut n) => detach_node_children(&mut n, &mut stack),
                Item::Expr(mut e) => detach_expr_children(&mut e, &mut stack),
            }
        }
    }

    impl Drop for Node {
        fn drop(&mut self) {
            let mut stack = Vec::new();
            detach_node_children(self, &mut stack);
            drain(stack);
        }
    }

    impl Drop for Expr {
        fn drop(&mut self) {
            let mut stack = Vec::new();
            detach_expr_children(self, &mut stack);
            drain(stack);
        }
    }
}

/// Stack-safe cloning of deeply nested ASTs.
///
/// The derived `Clone` recurses once per nesting level, so cloning the body of a deeply nested
/// block/macro (or a long postfix chain) can overflow the stack. Each clone step grows the stack
/// on demand instead.
mod guarded_clone {
    use super::{Expr, IfBranch, MacroDef, MacroParam, Node, SwitchCase};

    impl Clone for IfBranch {
        fn clone(&self) -> Self {
            crate::stack_guard::grow(|| IfBranch {
                cond: self.cond.clone(),
                body: self.body.clone(),
            })
        }
    }

    impl Clone for MacroParam {
        fn clone(&self) -> Self {
            crate::stack_guard::grow(|| MacroParam {
                name: self.name.clone(),
                default: self.default.clone(),
            })
        }
    }

    impl Clone for MacroDef {
        fn clone(&self) -> Self {
            crate::stack_guard::grow(|| MacroDef {
                name: self.name.clone(),
                params: self.params.clone(),
                body: self.body.clone(),
            })
        }
    }

    impl Clone for SwitchCase {
        fn clone(&self) -> Self {
            crate::stack_guard::grow(|| SwitchCase {
                cond: self.cond.clone(),
                body: self.body.clone(),
            })
        }
    }

    impl Clone for Node {
        fn clone(&self) -> Self {
            crate::stack_guard::grow(|| match self {
                Node::Root(nodes) => Node::Root(nodes.clone()),
                Node::Text(t) => Node::Text(t.clone()),
                Node::Output(exprs) => Node::Output(exprs.clone()),
                Node::If { branches } => Node::If {
                    branches: branches.clone(),
                },
                Node::IfAsync { branches } => Node::IfAsync {
                    branches: branches.clone(),
                },
                Node::For {
                    vars,
                    iter,
                    body,
                    else_body,
                } => Node::For {
                    vars: vars.clone(),
                    iter: iter.clone(),
                    body: body.clone(),
                    else_body: else_body.clone(),
                },
                Node::AsyncEach {
                    vars,
                    iter,
                    body,
                    else_body,
                } => Node::AsyncEach {
                    vars: vars.clone(),
                    iter: iter.clone(),
                    body: body.clone(),
                    else_body: else_body.clone(),
                },
                Node::AsyncAll {
                    vars,
                    iter,
                    body,
                    else_body,
                } => Node::AsyncAll {
                    vars: vars.clone(),
                    iter: iter.clone(),
                    body: body.clone(),
                    else_body: else_body.clone(),
                },
                Node::Set {
                    targets,
                    value,
                    body,
                } => Node::Set {
                    targets: targets.clone(),
                    value: value.clone(),
                    body: body.clone(),
                },
                Node::Include {
                    template,
                    ignore_missing,
                    with_context,
                } => Node::Include {
                    template: template.clone(),
                    ignore_missing: *ignore_missing,
                    with_context: *with_context,
                },
                Node::Switch {
                    expr,
                    cases,
                    default_body,
                } => Node::Switch {
                    expr: expr.clone(),
                    cases: cases.clone(),
                    default_body: default_body.clone(),
                },
                Node::Extends { parent } => Node::Extends {
                    parent: parent.clone(),
                },
                Node::Block { name, body } => Node::Block {
                    name: name.clone(),
                    body: body.clone(),
                },
                Node::MacroDef(def) => Node::MacroDef(def.clone()),
                Node::Import {
                    template,
                    alias,
                    with_context,
                } => Node::Import {
                    template: template.clone(),
                    alias: alias.clone(),
                    with_context: *with_context,
                },
                Node::FromImport {
                    template,
                    names,
                    with_context,
                } => Node::FromImport {
                    template: template.clone(),
                    names: names.clone(),
                    with_context: *with_context,
                },
                Node::FilterBlock {
                    name,
                    args,
                    kwargs,
                    body,
                } => Node::FilterBlock {
                    name: name.clone(),
                    args: args.clone(),
                    kwargs: kwargs.clone(),
                    body: body.clone(),
                },
                Node::CallBlock {
                    caller_params,
                    callee,
                    body,
                } => Node::CallBlock {
                    caller_params: caller_params.clone(),
                    callee: callee.clone(),
                    body: body.clone(),
                },
                Node::ExtensionTag {
                    extension_name,
                    tag,
                    args,
                    body,
                } => Node::ExtensionTag {
                    extension_name: extension_name.clone(),
                    tag: tag.clone(),
                    args: args.clone(),
                    body: body.clone(),
                },
            })
        }
    }

    impl Clone for Expr {
        fn clone(&self) -> Self {
            crate::stack_guard::grow(|| match self {
                Expr::Literal(v) => Expr::Literal(v.clone()),
                Expr::Variable(name) => Expr::Variable(name.clone()),
                Expr::GetAttr { base, attr } => Expr::GetAttr {
                    base: base.clone(),
                    attr: attr.clone(),
                },
                Expr::GetItem { base, index } => Expr::GetItem {
                    base: base.clone(),
                    index: index.clone(),
                },
                Expr::Slice { start, stop, step } => Expr::Slice {
                    start: start.clone(),
                    stop: stop.clone(),
                    step: step.clone(),
                },
                Expr::Call {
                    callee,
                    args,
                    kwargs,
                } => Expr::Call {
                    callee: callee.clone(),
                    args: args.clone(),
                    kwargs: kwargs.clone(),
                },
                Expr::Filter {
                    name,
                    input,
                    args,
                    kwargs,
                } => Expr::Filter {
                    name: name.clone(),
                    input: input.clone(),
                    args: args.clone(),
                    kwargs: kwargs.clone(),
                },
                Expr::List(items) => Expr::List(items.clone()),
                Expr::Dict(pairs) => Expr::Dict(pairs.clone()),
                Expr::InlineIf {
                    cond,
                    then_expr,
                    else_expr,
                } => Expr::InlineIf {
                    cond: cond.clone(),
                    then_expr: then_expr.clone(),
                    else_expr: else_expr.clone(),
                },
                Expr::Unary { op, expr } => Expr::Unary {
                    op: *op,
                    expr: expr.clone(),
                },
                Expr::Binary { op, left, right } => Expr::Binary {
                    op: *op,
                    left: left.clone(),
                    right: right.clone(),
                },
                Expr::Compare { head, rest } => Expr::Compare {
                    head: head.clone(),
                    rest: rest.clone(),
                },
                Expr::RegexLiteral { pattern, flags } => Expr::RegexLiteral {
                    pattern: pattern.clone(),
                    flags: flags.clone(),
                },
            })
        }
    }
}
