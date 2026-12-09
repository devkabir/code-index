use ignore::WalkBuilder;
use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use tree_sitter::{Node, Parser, Query, QueryCursor};

// Context: pattern order is the pattern_index used in extract_calls; #eq?/#not-eq? are evaluated by QueryCursor::matches in tree-sitter 0.20.10.
const CALL_QUERY: &str = r#"
(member_call_expression object: (_) @target name: (name) @name (#eq? @target "$this"))
(nullsafe_member_call_expression object: (_) @target name: (name) @name (#eq? @target "$this"))
(member_call_expression object: (_) @target name: (name) @name (#not-eq? @target "$this"))
(nullsafe_member_call_expression object: (_) @target name: (name) @name (#not-eq? @target "$this"))
(scoped_call_expression scope: (relative_scope) @target name: (name) @name)
(scoped_call_expression scope: [(name) (qualified_name)] @target name: (name) @name)
(function_call_expression function: [(name) (qualified_name)] @target)
"#;

#[derive(Default, Clone, Debug)]
pub struct ChainOpts {
    pub list: bool,
    pub show: Option<String>,
    pub depth: Option<usize>,
}

#[derive(Clone, Debug)]
enum Target {
    Own(String),
    Parent(String),
    Class(String, String),
    Prop(String, String),
    CallResult(Box<Target>, String),
    Func(Vec<String>),
    Dynamic,
}

#[derive(Clone, Debug)]
enum ReturnType {
    SelfType,
    StaticType,
    Parent,
    Class(String),
}

#[derive(Clone, Debug)]
enum HookConst {
    Class(ConstRef),
    Global(Vec<String>),
}

#[derive(Clone, Debug)]
struct ConstInfo {
    key: String,
    value: String,
    file_path: PathBuf,
    line: usize,
}

#[derive(Clone, Debug)]
struct Call {
    text: String,
    line: usize,
    target: Target,
}

#[derive(Clone, Debug)]
struct HookReg {
    hook: String,
    hook_const: Option<HookConst>,
    priority: String,
    priority_num: i64,
    target: Target,
    line: usize,
    raw: String,
    from_method: Option<usize>,
    file_path: PathBuf,
    resolved: Option<usize>,
    note: Option<String>,
}

#[derive(Clone, Debug)]
struct HookEdge {
    hook: String,
    priority: String,
    target: usize,
}

// Context: `Own` covers self:: and static::, which read the enclosing class when the chain is printed.
#[derive(Clone, Debug)]
enum ConstOwner {
    Own,
    Parent,
    Class(String),
}

#[derive(Clone, Debug)]
struct ConstRef {
    display: String,
    owner: ConstOwner,
    name: String,
}

#[derive(Clone, Debug)]
struct MethodSnippet {
    key: String,
    file_path: PathBuf,
    start_line: usize,
    end_line: usize,
    code: String,
    class: Option<usize>,
    return_type: Option<ReturnType>,
    calls: Vec<Call>,
    edges: Vec<usize>,
    hook_edges: Vec<HookEdge>,
    const_refs: Vec<ConstRef>,
    notes: Vec<String>,
}

#[derive(Clone, Debug)]
enum LocalType {
    Class(String),
    Call(Box<Target>),
}

// Context: per variable, (byte offset where the assignment takes effect, type or None when unknown); the latest entry at or before a use wins.
#[derive(Default)]
struct Locals(HashMap<String, Vec<(usize, Option<LocalType>)>>);

impl Locals {
    fn set(&mut self, var: &str, at: usize, ty: Option<LocalType>) {
        self.0.entry(var.to_string()).or_default().push((at, ty));
    }

    fn get(&self, var: &str, at: usize) -> Option<&LocalType> {
        self.0.get(var)?.iter().filter(|(p, _)| *p <= at).max_by_key(|(p, _)| *p)?.1.as_ref()
    }
}

struct Extracted {
    calls: Vec<Call>,
    hooks: Vec<HookReg>,
    defines: Vec<(String, String, usize)>,
}

struct ChainWalk {
    seen: Vec<bool>,
    queue: VecDeque<(usize, usize)>,
    out: String,
    notes: Vec<String>,
}

#[derive(Default)]
struct ClassInfo {
    fqn: String,
    parent: Option<String>,
    interfaces: Vec<String>,
    traits: Vec<String>,
    // Context: (trait fqn lowercase, method lowercase) removed by `insteadof`.
    excluded: Vec<(String, String)>,
    // Context: (source trait, original method lowercase, alias lowercase) from `as`.
    aliases: Vec<(Option<String>, String, String)>,
    methods: HashMap<String, usize>,
    props: HashMap<String, String>,
}

// Context: imports reset at every namespace declaration; keys are lowercase aliases, values are FQNs.
#[derive(Default)]
struct Scope {
    ns: String,
    classes: HashMap<String, String>,
    functions: HashMap<String, String>,
}

enum Found {
    Hits(Vec<usize>),
    Conflict(Vec<usize>),
}

fn text<'a>(node: Node, src: &'a str) -> Option<&'a str> {
    (!node.is_missing()).then(|| node.utf8_text(src.as_bytes()).ok()).flatten()
}

fn field<'a>(node: Node, name: &str, src: &'a str) -> Option<&'a str> {
    node.child_by_field_name(name).and_then(|n| text(n, src))
}

fn join(ns: &str, name: &str) -> String {
    if ns.is_empty() { name.to_string() } else { format!("{ns}\\{name}") }
}

fn last_segment(name: &str) -> &str {
    name.rsplit('\\').next().unwrap_or(name)
}

fn uniq(mut ids: Vec<usize>) -> Vec<usize> {
    ids.sort_unstable();
    ids.dedup();
    ids
}

// Context: fully qualified names skip imports; otherwise the first segment goes through the import table, else the namespace is prepended.
fn resolve_class(scope: &Scope, name: &str) -> String {
    if let Some(abs) = name.strip_prefix('\\') {
        return abs.to_string();
    }
    let (first, rest) = name.split_once('\\').map_or((name, None), |(f, r)| (f, Some(r)));
    match scope.classes.get(&first.to_lowercase()) {
        Some(fqn) => rest.map_or(fqn.clone(), |r| format!("{fqn}\\{r}")),
        None => join(&scope.ns, name),
    }
}

// Context: unqualified function calls try `use function`, then the current namespace, then the global function.
fn function_candidates(scope: &Scope, name: &str) -> Vec<String> {
    if let Some(abs) = name.strip_prefix('\\') {
        return vec![abs.to_string()];
    }
    if name.contains('\\') {
        return vec![resolve_class(scope, name)];
    }
    if let Some(fqn) = scope.functions.get(&name.to_lowercase()) {
        return vec![fqn.clone()];
    }
    let mut out = vec![join(&scope.ns, name)];
    if !scope.ns.is_empty() {
        out.push(name.to_string());
    }
    out
}

fn has_keyword(node: Node, keyword: &str) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor).any(|c| !c.is_named() && c.kind().eq_ignore_ascii_case(keyword))
}

fn add_import(scope: &mut Scope, is_function: bool, fqn: &str, alias: Option<&str>) {
    let fqn = fqn.trim_start_matches('\\').to_string();
    let alias = alias.unwrap_or_else(|| last_segment(&fqn)).to_lowercase();
    let table = if is_function { &mut scope.functions } else { &mut scope.classes };
    table.insert(alias, fqn);
}

// Context: one clause is a name plus an optional `as` alias; group clauses hold only namespace_name and the alias.
fn parse_import_clause(clause: Node, src: &str, prefix: &str, decl_function: bool, scope: &mut Scope) {
    if has_keyword(clause, "const") {
        return;
    }
    let (mut name, mut alias) = (None, None);
    let mut cursor = clause.walk();
    for part in clause.named_children(&mut cursor) {
        if part.kind() == "namespace_aliasing_clause" {
            alias = alias.or_else(|| part.named_child(0).and_then(|n| text(n, src)));
        } else {
            name = name.or_else(|| text(part, src));
        }
    }
    if let Some(name) = name {
        add_import(scope, decl_function || has_keyword(clause, "function"), &join(prefix, name), alias);
    }
}

// Context: covers `use A\B;`, `use A\B as C;`, `use function A\f;`, and group `use A\{B, C as D};`; `use const` is ignored.
fn parse_imports(node: Node, src: &str, scope: &mut Scope) {
    let decl_function = has_keyword(node, "function");
    if has_keyword(node, "const") {
        return;
    }
    let mut prefix = "";
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        match child.kind() {
            "namespace_name" => prefix = text(child, src).unwrap_or(""),
            "namespace_use_clause" | "namespace_use_group_clause" => parse_import_clause(child, src, prefix, decl_function, scope),
            "namespace_use_group" => {
                let mut inner = child.walk();
                for clause in child.named_children(&mut inner) {
                    parse_import_clause(clause, src, prefix, decl_function, scope);
                }
            }
            _ => {}
        }
    }
}

// Context: `use T1, T2 { T1::m insteadof T2; T2::m as alias; m as protected; }` inside a class body.
fn parse_trait_use(node: Node, src: &str, scope: &Scope, class: &mut ClassInfo) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        match child.kind() {
            "name" | "qualified_name" => {
                if let Some(t) = text(child, src) {
                    class.traits.push(resolve_class(scope, t));
                }
            }
            "use_list" => {
                let mut inner = child.walk();
                for rule in child.named_children(&mut inner) {
                    let mut c = rule.walk();
                    let parts: Vec<Node> = rule.named_children(&mut c).collect();
                    let Some(&source) = parts.first() else { continue };
                    let (from, method) = if source.kind() == "class_constant_access_expression" {
                        let from = source.named_child(0).and_then(|n| text(n, src)).map(|t| resolve_class(scope, t));
                        (from, source.named_child(1).and_then(|n| text(n, src)))
                    } else {
                        (None, text(source, src))
                    };
                    let Some(method) = method.map(str::to_lowercase) else { continue };
                    let mut names = parts[1..].iter().filter(|p| p.kind() == "name").filter_map(|p| text(*p, src));
                    match rule.kind() {
                        "use_instead_of_clause" => {
                            for loser in names {
                                class.excluded.push((resolve_class(scope, loser).to_lowercase(), method.clone()));
                            }
                        }
                        "use_as_clause" => {
                            if let Some(alias) = names.next_back() {
                                class.aliases.push((from, method, alias.to_lowercase()));
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

fn extract_type_name(node: Node, src: &str, scope: &Scope) -> Option<String> {
    let node = unwrap_parens(node);
    match node.kind() {
        "optional_type" => node.named_child(0).and_then(|c| extract_type_name(c, src, scope)),
        "named_type" => node
            .named_child(0)
            .and_then(|c| extract_type_name(c, src, scope))
            .or_else(|| text(node, src).and_then(|t| class_type_from_str(t, scope))),
        "name" | "qualified_name" => text(node, src).and_then(|t| class_type_from_str(t, scope)),
        "union_type" => {
            let mut cursor = node.walk();
            let mut found: Vec<String> = node
                .named_children(&mut cursor)
                .filter_map(|c| extract_type_name(c, src, scope))
                .collect();
            found.sort_unstable();
            found.dedup();
            found.pop().filter(|_| found.is_empty())
        }
        _ => None,
    }
}

fn class_type_from_str(raw: &str, scope: &Scope) -> Option<String> {
    let t = raw.trim().trim_start_matches('?');
    let lower = t.to_lowercase();
    if matches!(
        lower.as_str(),
        "" | "string" | "int" | "integer" | "float" | "double" | "bool" | "boolean" | "array"
            | "callable" | "iterable" | "object" | "mixed" | "void" | "null" | "false" | "true" | "never"
    ) {
        return None;
    }
    Some(resolve_class(scope, t))
}

fn extract_return_type(node: Node, src: &str, scope: &Scope) -> Option<ReturnType> {
    let node = unwrap_parens(node);
    match node.kind() {
        "optional_type" => node.named_child(0).and_then(|c| extract_return_type(c, src, scope)),
        "named_type" => node
            .named_child(0)
            .and_then(|c| extract_return_type(c, src, scope))
            .or_else(|| text(node, src).and_then(|t| return_type_from_str(t, scope))),
        "name" | "qualified_name" | "relative_scope" => text(node, src).and_then(|t| return_type_from_str(t, scope)),
        "union_type" => {
            let mut cursor = node.walk();
            let found: Vec<ReturnType> = node
                .named_children(&mut cursor)
                .filter_map(|c| extract_return_type(c, src, scope))
                .collect();
            (found.len() == 1).then(|| found.into_iter().next().unwrap())
        }
        _ => text(node, src).and_then(|t| return_type_from_str(t, scope)),
    }
}

fn return_type_from_str(raw: &str, scope: &Scope) -> Option<ReturnType> {
    let t = raw.trim().trim_start_matches('?');
    if t.eq_ignore_ascii_case("self") {
        return Some(ReturnType::SelfType);
    }
    if t.eq_ignore_ascii_case("static") {
        return Some(ReturnType::StaticType);
    }
    if t.eq_ignore_ascii_case("parent") {
        return Some(ReturnType::Parent);
    }
    class_type_from_str(t, scope).map(ReturnType::Class)
}

fn resolve_new_expr(node: Node, src: &str, scope: &Scope) -> Option<Receiver> {
    let node = unwrap_parens(node);
    if node.kind() != "object_creation_expression" {
        return None;
    }
    let mut cursor = node.walk();
    let cls_node = node.named_children(&mut cursor).find(|c| {
        matches!(c.kind(), "name" | "qualified_name" | "relative_scope")
    })?;
    let cls = text(cls_node, src)?;
    if cls.eq_ignore_ascii_case("self") || cls.eq_ignore_ascii_case("static") {
        Some(Receiver::Own)
    } else if cls.eq_ignore_ascii_case("parent") {
        Some(Receiver::Parent)
    } else {
        Some(Receiver::Class(resolve_class(scope, cls)))
    }
}

fn collect_params(method_node: Node, src: &str, scope: &Scope) -> (Locals, Vec<(String, String)>) {
    let mut locals = Locals::default();
    let mut promoted = Vec::new();
    let Some(params) = method_node.child_by_field_name("parameters") else {
        return (locals, promoted);
    };
    let mut cursor = params.walk();
    for p in params.named_children(&mut cursor) {
        if !matches!(p.kind(), "simple_parameter" | "property_promotion_parameter") {
            continue;
        }
        let Some(ty) = p.child_by_field_name("type").and_then(|t| extract_type_name(t, src, scope)) else {
            continue;
        };
        let Some(var) = p.child_by_field_name("name").and_then(|n| text(n, src)) else {
            continue;
        };
        locals.set(var, 0, Some(LocalType::Class(ty.clone())));
        if p.kind() == "property_promotion_parameter" {
            promoted.push((var.trim_start_matches('$').to_lowercase(), ty));
        }
    }
    (locals, promoted)
}

// Context: post-order, so `$a = $b = new X()` records $b before $a reads it; closures and nested classes have their own variables.
fn collect_local_types(node: Node, src: &str, scope: &Scope, locals: &mut Locals, this_props: &mut Vec<(String, String)>) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if !matches!(child.kind(), "anonymous_function_creation_expression" | "arrow_function" | "class_declaration") {
            collect_local_types(child, src, scope, locals, this_props);
        }
    }
    if node.kind() != "assignment_expression" {
        return;
    }
    let (Some(left), Some(mut right)) = (node.child_by_field_name("left"), node.child_by_field_name("right")) else {
        return;
    };
    while right.kind() == "assignment_expression"
        && let Some(inner) = right.child_by_field_name("right")
    {
        right = inner;
    }
    let right = unwrap_parens(right);
    let rhs_ty = resolve_new_expr(right, src, scope)
        .or_else(|| resolve_di_get(right, src, scope))
        .and_then(|r| match r {
            Receiver::Class(c) => Some(LocalType::Class(c)),
            _ => None,
        })
        .or_else(|| {
            (right.kind() == "variable_name")
                .then(|| text(right, src).and_then(|v| locals.get(v, right.start_byte()).cloned()))
                .flatten()
        })
        .or_else(|| call_expr_target(right, src, scope, locals).map(|t| LocalType::Call(Box::new(t))));
    if left.kind() == "variable_name"
        && let Some(var) = text(left, src)
    {
        // Context: an unknown right-hand value is recorded too, so an older type stops applying after reassignment.
        locals.set(var, node.end_byte(), rhs_ty);
    } else if left.kind() == "member_access_expression"
        && left.child_by_field_name("object").and_then(|o| text(o, src)) == Some("$this")
        && let Some(prop) = field(left, "name", src)
        && let Some(LocalType::Class(cls)) = rhs_ty
    {
        this_props.push((prop.to_lowercase(), cls));
    }
}

fn parse_const_ref(node: Node, src: &str, scope: &Scope) -> Option<ConstRef> {
    let node = unwrap_parens(node);
    if node.kind() != "class_constant_access_expression" {
        return None;
    }
    let cls = node.named_child(0).and_then(|n| text(n, src))?;
    let cname = node
        .named_child(1)
        .or_else(|| node.child(node.child_count().saturating_sub(1)))
        .and_then(|n| text(n, src))?;
    if cname.eq_ignore_ascii_case("class") {
        return None;
    }
    let owner = if cls.eq_ignore_ascii_case("self") || cls.eq_ignore_ascii_case("static") {
        ConstOwner::Own
    } else if cls.eq_ignore_ascii_case("parent") {
        ConstOwner::Parent
    } else {
        ConstOwner::Class(resolve_class(scope, cls))
    };
    Some(ConstRef { display: format!("{cls}::{cname}"), owner, name: cname.to_string() })
}

fn collect_const_refs(node: Node, src: &str, scope: &Scope, out: &mut Vec<ConstRef>) {
    if let Some(cref) = parse_const_ref(node, src, scope)
        && !out.iter().any(|r| r.display == cref.display)
    {
        out.push(cref);
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_const_refs(child, src, scope, out);
    }
}

fn extract_calls(
    query: &Query,
    body: Node,
    src: &str,
    scope: &Scope,
    file: &Path,
    locals: &Locals,
) -> Extracted {
    let target_idx = query.capture_index_for_name("target");
    let name_idx = query.capture_index_for_name("name");
    let mut cursor = QueryCursor::new();
    let mut found = Extracted { calls: Vec::new(), hooks: Vec::new(), defines: Vec::new() };
    for m in cursor.matches(query, body, src.as_bytes()) {
        let get = |idx: Option<u32>| m.captures.iter().find(|c| Some(c.index) == idx).map(|c| c.node);
        let Some(target_node) = get(target_idx) else { continue };
        let Some(target) = text(target_node, src) else { continue };
        let name_node = get(name_idx);
        let name = name_node.and_then(|n| text(n, src)).unwrap_or("");
        let line = name_node.or(Some(target_node)).map_or(0, |n| n.start_position().row + 1);
        let lname = name.to_lowercase();
        // Context: a register_callback() call yields a @cron hook and keeps its call edge, so `callers` still finds the scheduler method.
        let cron_hook = (m.pattern_index <= 3 && lname == "register_callback")
            .then(|| target_node.parent().and_then(|p| parse_register_callback(p, src, scope, file, locals)))
            .flatten();
        let registers_cron = cron_hook.is_some();
        found.hooks.extend(cron_hook);
        let (text, target) = match m.pattern_index {
            0 | 1 => (format!("$this->{name}()"), Target::Own(lname)),
            2 | 3 => {
                if target_node.parent().is_some_and(|p| resolve_di_get(p, src, scope).is_some()) {
                    continue;
                }
                let resolved = match resolve_receiver(target_node, src, scope, locals) {
                    Some(Receiver::Own) => Target::Own(lname),
                    Some(Receiver::Parent) => Target::Parent(lname),
                    Some(Receiver::Class(c)) => Target::Class(c, lname),
                    Some(Receiver::Prop(p)) => Target::Prop(p, lname),
                    Some(Receiver::Call(c)) => Target::CallResult(c, lname),
                    None => Target::Dynamic,
                };
                (format!("{target}->{name}()"), resolved)
            }
            4 if target.eq_ignore_ascii_case("parent") => (format!("{target}::{name}()"), Target::Parent(lname)),
            4 => (format!("{target}::{name}()"), Target::Own(lname)),
            5 => (format!("{target}::{name}()"), Target::Class(resolve_class(scope, target), lname)),
            _ => {
                if let Some(call_node) = target_node.parent() {
                    if is_hook_fn(target)
                        && let Some(reg) = parse_hook_call(call_node, src, scope, file, locals)
                    {
                        found.hooks.push(reg);
                        continue;
                    }
                    if let Some((cname, value)) = define_const(call_node, src) {
                        found.defines.push((cname, value, line));
                    }
                }
                (format!("{target}()"), Target::Func(function_candidates(scope, target)))
            }
        };
        // Context: the @cron hook already records an untyped scheduler call, so its "receiver type unknown" note is noise.
        if registers_cron && matches!(target, Target::Dynamic) {
            continue;
        }
        found.calls.push(Call { text, line, target });
    }
    found
}

fn define_const(call_node: Node, src: &str) -> Option<(String, String)> {
    if !field(call_node, "function", src).is_some_and(|f| f.trim_start_matches('\\').eq_ignore_ascii_case("define")) {
        return None;
    }
    let args = call_args(call_node);
    let name = string_literal(*args.first()?, src)?;
    let value = text(*args.get(1)?, src)?.trim().to_string();
    Some((name, value))
}

enum Receiver {
    Own,
    Parent,
    Class(String),
    Prop(String),
    Call(Box<Target>),
}

fn unwrap_parens(mut node: Node) -> Node {
    while node.kind() == "parenthesized_expression" {
        match node.named_child(0) {
            Some(inner) => node = inner,
            None => break,
        }
    }
    node
}

fn call_args(call_node: Node) -> Vec<Node> {
    let Some(args) = call_node.child_by_field_name("arguments") else { return Vec::new() };
    let mut cursor = args.walk();
    args.named_children(&mut cursor)
        .filter_map(|child| {
            if child.kind() == "argument" {
                let mut inner = child.walk();
                child.named_children(&mut inner).last()
            } else {
                Some(child)
            }
        })
        .collect()
}

fn unquote_php_string(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if let Some(inner) = raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        Some(inner.replace("\\\\", "\\").replace("\\'", "'"))
    } else {
        raw.strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .map(|inner| inner.replace("\\\\", "\\").replace("\\\"", "\""))
    }
}

fn string_literal(node: Node, src: &str) -> Option<String> {
    let node = unwrap_parens(node);
    match node.kind() {
        "string" => unquote_php_string(text(node, src)?),
        "encapsed_string" => {
            let mut cursor = node.walk();
            if node.named_children(&mut cursor).any(|c| !matches!(c.kind(), "string_value" | "escape_sequence")) {
                return None;
            }
            unquote_php_string(text(node, src)?)
        }
        _ => None,
    }
}

fn resolve_class_const(node: Node, src: &str, scope: &Scope) -> Option<Receiver> {
    let node = unwrap_parens(node);
    if node.kind() != "class_constant_access_expression" {
        return None;
    }
    let const_name = node
        .named_child(1)
        .or_else(|| node.child(node.child_count().saturating_sub(1)))
        .and_then(|n| text(n, src))?;
    if !const_name.eq_ignore_ascii_case("class") {
        return None;
    }
    let cls = node.named_child(0).and_then(|n| text(n, src))?;
    if cls.eq_ignore_ascii_case("self") || cls.eq_ignore_ascii_case("static") {
        Some(Receiver::Own)
    } else if cls.eq_ignore_ascii_case("parent") {
        Some(Receiver::Parent)
    } else {
        Some(Receiver::Class(resolve_class(scope, cls)))
    }
}

fn resolve_di_get(node: Node, src: &str, scope: &Scope) -> Option<Receiver> {
    let node = unwrap_parens(node);
    if !matches!(node.kind(), "member_call_expression" | "nullsafe_member_call_expression") {
        return None;
    }
    if !field(node, "name", src).is_some_and(|n| n.eq_ignore_ascii_case("get")) {
        return None;
    }
    let obj = node.child_by_field_name("object").map(unwrap_parens)?;
    if obj.kind() != "function_call_expression" {
        return None;
    }
    let fn_name = field(obj, "function", src)?.trim_start_matches('\\');
    if !fn_name.eq_ignore_ascii_case("wd_di") {
        return None;
    }
    let arg0 = call_args(node).into_iter().next()?;
    resolve_class_const(arg0, src, scope)
        .or_else(|| string_literal(arg0, src).map(|s| Receiver::Class(resolve_class(scope, &s))))
}

fn call_expr_target(node: Node, src: &str, scope: &Scope, locals: &Locals) -> Option<Target> {
    let node = unwrap_parens(node);
    match node.kind() {
        "scoped_call_expression" => {
            let cls = field(node, "scope", src)?;
            let lname = field(node, "name", src)?.to_lowercase();
            if cls.eq_ignore_ascii_case("self") || cls.eq_ignore_ascii_case("static") {
                Some(Target::Own(lname))
            } else if cls.eq_ignore_ascii_case("parent") {
                Some(Target::Parent(lname))
            } else {
                Some(Target::Class(resolve_class(scope, cls), lname))
            }
        }
        "member_call_expression" | "nullsafe_member_call_expression" => {
            if resolve_di_get(node, src, scope).is_some() {
                return None;
            }
            let obj = node.child_by_field_name("object")?;
            let lname = field(node, "name", src)?.to_lowercase();
            if text(obj, src) == Some("$this") {
                return Some(Target::Own(lname));
            }
            match resolve_receiver(obj, src, scope, locals)? {
                Receiver::Own => Some(Target::Own(lname)),
                Receiver::Parent => Some(Target::Parent(lname)),
                Receiver::Class(c) => Some(Target::Class(c, lname)),
                Receiver::Prop(p) => Some(Target::Prop(p, lname)),
                Receiver::Call(c) => Some(Target::CallResult(c, lname)),
            }
        }
        "function_call_expression" => {
            let fn_node = node.child_by_field_name("function")?;
            if !matches!(fn_node.kind(), "name" | "qualified_name") {
                return None;
            }
            let name = text(fn_node, src)?;
            Some(Target::Func(function_candidates(scope, name)))
        }
        _ => None,
    }
}

fn resolve_receiver(node: Node, src: &str, scope: &Scope, locals: &Locals) -> Option<Receiver> {
    let node = unwrap_parens(node);
    if let Some(r) = resolve_di_get(node, src, scope).or_else(|| resolve_new_expr(node, src, scope)) {
        return Some(r);
    }
    if node.kind() == "variable_name"
        && let Some(var) = text(node, src)
        && let Some(ty) = locals.get(var, node.start_byte())
    {
        return Some(match ty {
            LocalType::Class(c) => Receiver::Class(c.clone()),
            LocalType::Call(t) => Receiver::Call(t.clone()),
        });
    }
    if node.kind() == "member_access_expression"
        && node.child_by_field_name("object").and_then(|o| text(o, src)) == Some("$this")
        && let Some(prop) = field(node, "name", src)
    {
        return Some(Receiver::Prop(prop.to_lowercase()));
    }
    call_expr_target(node, src, scope, locals).map(|t| Receiver::Call(Box::new(t)))
}

fn is_hook_fn(name: &str) -> bool {
    let bare = name.trim_start_matches('\\');
    bare.eq_ignore_ascii_case("add_action") || bare.eq_ignore_ascii_case("add_filter")
}

fn parse_hook_callback(cb: Node, src: &str, scope: &Scope, locals: &Locals) -> Target {
    let cb = unwrap_parens(cb);
    if cb.kind() == "array_creation_expression" {
        let mut cursor = cb.walk();
        let elems: Vec<Node> = cb
            .named_children(&mut cursor)
            .filter_map(|child| {
                if child.kind() == "array_element_initializer" {
                    let mut inner = child.walk();
                    child.named_children(&mut inner).last()
                } else {
                    Some(child)
                }
            })
            .collect();
        if elems.len() >= 2
            && let Some(method) = string_literal(elems[1], src)
        {
            let lname = method.to_lowercase();
            let recv = unwrap_parens(elems[0]);
            if let Some(r) = text(recv, src)
                && (r == "$this" || r.eq_ignore_ascii_case("__CLASS__"))
            {
                return Target::Own(lname);
            }
            if let Some(r) = resolve_class_const(recv, src, scope).or_else(|| resolve_receiver(recv, src, scope, locals)) {
                return match r {
                    Receiver::Own => Target::Own(lname),
                    Receiver::Parent => Target::Parent(lname),
                    Receiver::Class(c) => Target::Class(c, lname),
                    Receiver::Prop(p) => Target::Prop(p, lname),
                    Receiver::Call(c) => Target::CallResult(c, lname),
                };
            }
            if let Some(cls) = string_literal(recv, src) {
                return Target::Class(resolve_class(scope, &cls), lname);
            }
        }
        return Target::Dynamic;
    }
    if let Some(s) = string_literal(cb, src) {
        if let Some((cls, method)) = s.split_once("::") {
            let lname = method.to_lowercase();
            if cls.eq_ignore_ascii_case("self") || cls.eq_ignore_ascii_case("static") {
                return Target::Own(lname);
            }
            if cls.eq_ignore_ascii_case("parent") {
                return Target::Parent(lname);
            }
            return Target::Class(resolve_class(scope, cls), lname);
        }
        return Target::Func(function_candidates(scope, &s));
    }
    Target::Dynamic
}

fn parse_hook_name(arg: Node, src: &str, scope: &Scope) -> Option<(String, Option<HookConst>)> {
    let arg = unwrap_parens(arg);
    if let Some(s) = string_literal(arg, src) {
        return Some((s, None));
    }
    if let Some(cref) = parse_const_ref(arg, src, scope) {
        return Some((cref.display.clone(), Some(HookConst::Class(cref))));
    }
    let raw = text(arg, src)?.trim().to_string();
    if matches!(arg.kind(), "name" | "qualified_name") {
        let cands = function_candidates(scope, &raw);
        return Some((raw, Some(HookConst::Global(cands))));
    }
    Some((raw, None))
}

fn parse_register_callback(
    call_node: Node,
    src: &str,
    scope: &Scope,
    file: &Path,
    locals: &Locals,
) -> Option<HookReg> {
    if !matches!(call_node.kind(), "member_call_expression" | "nullsafe_member_call_expression") {
        return None;
    }
    if !field(call_node, "name", src).is_some_and(|n| n.eq_ignore_ascii_case("register_callback")) {
        return None;
    }
    let args = call_args(call_node);
    if args.len() < 2 {
        return None;
    }
    let (hook, hook_const) = parse_hook_name(args[0], src, scope)?;
    let target = parse_hook_callback(args[1], src, scope, locals);
    let line = call_node.start_position().row + 1;
    let raw = text(call_node, src).unwrap_or("register_callback(...)").lines().next().unwrap_or("").trim().to_string();
    Some(HookReg {
        hook,
        hook_const,
        priority: "cron".to_string(),
        priority_num: 10,
        target,
        line,
        raw,
        from_method: None,
        file_path: file.to_path_buf(),
        resolved: None,
        note: None,
    })
}

fn parse_hook_call(
    call_node: Node,
    src: &str,
    scope: &Scope,
    file: &Path,
    locals: &Locals,
) -> Option<HookReg> {
    if call_node.kind() != "function_call_expression" {
        return None;
    }
    if !field(call_node, "function", src).is_some_and(is_hook_fn) {
        return None;
    }
    let args = call_args(call_node);
    if args.len() < 2 {
        return None;
    }
    let (hook, hook_const) = parse_hook_name(args[0], src, scope)?;
    let target = parse_hook_callback(args[1], src, scope, locals);
    let (priority, priority_num) = match args.get(2).and_then(|n| text(*n, src)).map(str::trim) {
        Some(p) if !p.is_empty() => match p.parse::<i64>() {
            Ok(n) => (p.to_string(), n),
            // Context: constants like PHP_INT_MAX are not evaluated, so they sort last.
            Err(_) => (format!("{p} (unknown priority)"), i64::MAX),
        },
        _ => ("10".to_string(), 10),
    };
    let line = call_node.start_position().row + 1;
    let raw = text(call_node, src).unwrap_or("add_action(...)").lines().next().unwrap_or("").trim().to_string();
    Some(HookReg {
        hook,
        hook_const,
        priority,
        priority_num,
        target,
        line,
        raw,
        from_method: None,
        file_path: file.to_path_buf(),
        resolved: None,
        note: None,
    })
}

// Context: `name` is the call as written; a namespaced call such as `App\wp_x()` is project code, never a built-in.
fn is_builtin_or_wp_core(name: &str) -> bool {
    let bare = name.strip_prefix('\\').unwrap_or(name);
    if bare.contains('\\') {
        return false;
    }
    let bare = bare.to_lowercase();
    const PREFIXES: &[&str] = &[
        "wp_", "array_", "str_", "mb_", "preg_", "json_", "hash_", "openssl_", "curl_", "mysqli_",
        "spl_", "ctype_", "iconv_", "xml_", "simplexml_", "dom_", "ftp_", "posix_", "proc_",
        "socket_", "stream_", "filter_", "session_", "ob_", "dns_", "inet_",
        "esc_", "sanitize_", "get_option", "update_option", "delete_option",
        "add_option", "get_site_option", "update_site_option", "delete_site_option",
        "get_transient", "set_transient", "delete_transient", "get_site_transient",
        "set_site_transient", "delete_site_transient", "get_user_meta", "update_user_meta",
        "delete_user_meta", "get_post_meta", "update_post_meta", "delete_post_meta",
        "plugin_", "network_", "register_", "rest_", "remove_action", "remove_filter",
        "do_action", "apply_filters", "did_action", "doing_action", "doing_filter",
        "current_filter", "current_action", "check_ajax_referer", "check_admin_referer",
    ];
    if PREFIXES.iter().any(|p| bare.starts_with(p)) {
        return true;
    }
    matches!(
        bare.as_str(),
        "absint" | "untrailingslashit" | "trailingslashit" | "plugins_url" | "admin_url"
            | "home_url" | "site_url" | "current_user_can" | "current_time" | "human_time_diff"
            | "size_format" | "maybe_serialize" | "maybe_unserialize" | "nocache_headers"
            | "status_header" | "auth_redirect" | "dbdelta" | "submit_button" | "settings_fields"
            | "do_settings_sections" | "load_plugin_textdomain" | "locate_template" | "checked"
            | "selected" | "disabled" | "__" | "_e" | "_x" | "_n" | "_nx" | "_ex"
            | "number_format_i18n" | "date_i18n" | "mysql2date" | "zeroise" | "antispambot"
            | "send_origin_headers" | "get_current_user_id" | "get_current_blog_id"
            | "get_bloginfo" | "get_userdata" | "get_user_by" | "get_post" | "get_posts"
            | "get_permalink" | "get_template_directory" | "get_stylesheet_directory"
            | "in_array" | "count" | "sizeof" | "empty" | "isset" | "unset" | "strlen"
            | "substr" | "strpos" | "stripos" | "strrpos" | "strtolower" | "strtoupper"
            | "trim" | "ltrim" | "rtrim" | "explode" | "implode" | "join" | "sprintf"
            | "vsprintf" | "printf" | "sscanf" | "number_format" | "nl2br" | "wordwrap"
            | "htmlspecialchars" | "htmlentities" | "strip_tags" | "addslashes" | "stripslashes"
            | "urlencode" | "urldecode" | "rawurlencode" | "rawurldecode" | "base64_encode"
            | "base64_decode" | "parse_url" | "parse_str" | "md5" | "sha1" | "crc32" | "hash"
            | "uniqid" | "rand" | "mt_rand" | "random_int" | "random_bytes" | "time"
            | "microtime" | "mktime" | "gmmktime" | "strtotime" | "date" | "gmdate" | "min"
            | "max" | "abs" | "round" | "ceil" | "floor" | "pow" | "sqrt" | "intval"
            | "floatval" | "strval" | "boolval" | "settype" | "gettype" | "var_dump"
            | "var_export" | "print_r" | "serialize" | "unserialize" | "defined" | "define"
            | "constant" | "function_exists" | "class_exists" | "interface_exists"
            | "trait_exists" | "method_exists" | "property_exists" | "get_class"
            | "get_called_class" | "get_parent_class" | "get_object_vars" | "get_class_methods"
            | "class_implements" | "class_uses" | "call_user_func" | "call_user_func_array"
            | "func_get_args" | "func_num_args" | "debug_backtrace" | "error_log"
            | "trigger_error" | "ini_get" | "ini_set" | "phpversion" | "version_compare"
            | "extension_loaded" | "php_sapi_name" | "header" | "headers_sent" | "setcookie"
            | "setrawcookie" | "fopen" | "fclose" | "fread" | "fwrite" | "fgets" | "feof"
            | "fseek" | "ftell" | "fflush" | "flock" | "fputcsv" | "fgetcsv" | "unlink"
            | "rename" | "copy" | "mkdir" | "rmdir" | "chmod" | "chown" | "realpath"
            | "dirname" | "basename" | "pathinfo" | "glob" | "scandir" | "opendir" | "readdir"
            | "closedir" | "filesize" | "filemtime" | "filectime" | "fileatime" | "fileperms"
            | "stat" | "lstat" | "touch" | "tempnam" | "sys_get_temp_dir"
            | "move_uploaded_file" | "readfile" | "pack" | "unpack" | "chr" | "ord"
            | "bin2hex" | "hex2bin" | "range" | "compact" | "extract" | "sort" | "rsort"
            | "asort" | "arsort" | "ksort" | "krsort" | "usort" | "uasort" | "uksort"
            | "natsort" | "shuffle" | "reset" | "end" | "current" | "key" | "next" | "prev"
            | "sleep" | "usleep" | "exit" | "die" | "exec" | "shell_exec" | "system"
            | "passthru" | "escapeshellarg" | "escapeshellcmd" | "getenv" | "putenv"
            | "memory_get_usage" | "memory_get_peak_usage" | "set_time_limit"
            | "ignore_user_abort" | "set_error_handler" | "restore_error_handler"
            | "set_exception_handler" | "ip2long" | "long2ip" | "intdiv" | "fmod"
            | "http_build_query" | "file" | "file_get_contents" | "file_put_contents" | "file_exists"
            | "is_array" | "is_string" | "is_int" | "is_integer" | "is_long" | "is_numeric" | "is_bool"
            | "is_float" | "is_double" | "is_null" | "is_object" | "is_callable" | "is_iterable"
            | "is_countable" | "is_scalar" | "is_resource" | "is_a" | "is_subclass_of" | "is_dir"
            | "is_file" | "is_link" | "is_readable" | "is_writable" | "is_writeable"
            | "is_uploaded_file" | "is_nan" | "is_finite" | "is_infinite" | "is_admin"
            | "is_multisite" | "is_main_site" | "is_network_admin" | "is_user_logged_in" | "is_ssl"
            | "is_email" | "is_wp_error" | "is_super_admin" | "is_plugin_active"
            | "is_plugin_active_for_network" | "is_serialized" | "is_rtl" | "is_main_query"
            | "is_page" | "is_single" | "is_singular" | "is_home" | "is_front_page" | "is_404"
            | "is_feed" | "is_search" | "is_archive" | "has_action" | "has_filter"
    )
}

pub struct CodebaseChainScanner {
    methods: Vec<MethodSnippet>,
    classes: Vec<ClassInfo>,
    class_index: HashMap<String, Vec<usize>>,
    function_index: HashMap<String, Vec<usize>>,
    hooks: Vec<HookReg>,
    hook_index: HashMap<String, Vec<usize>>,
    reverse_edges: Vec<Vec<usize>>,
    hook_callers: HashMap<usize, Vec<usize>>,
    consts: Vec<ConstInfo>,
    const_index: HashMap<String, Vec<usize>>,
    call_query: Query,
}

impl Default for CodebaseChainScanner {
    fn default() -> Self {
        Self {
            methods: Vec::new(),
            classes: Vec::new(),
            class_index: HashMap::new(),
            function_index: HashMap::new(),
            hooks: Vec::new(),
            hook_index: HashMap::new(),
            reverse_edges: Vec::new(),
            hook_callers: HashMap::new(),
            consts: Vec::new(),
            const_index: HashMap::new(),
            call_query: Query::new(tree_sitter_php::language(), CALL_QUERY).expect("CALL_QUERY must compile against the bundled PHP grammar"),
        }
    }
}

impl CodebaseChainScanner {
    pub fn scan_dir(&mut self, root: &Path) {
        let mut parser = Parser::new();
        parser
            .set_language(tree_sitter_php::language())
            .expect("bundled PHP grammar must match the tree-sitter ABI");
        let walker = WalkBuilder::new(root)
            .standard_filters(false)
            .add_custom_ignore_filename(".csignore")
            .filter_entry(|e| !matches!(e.file_name().to_str(), Some(".git" | ".code-index" | "target")))
            .build();

        for entry in walker.flatten() {
            let path = entry.path();
            if path.is_file() && path.extension().and_then(|s| s.to_str()) == Some("php") {
                let Ok(source) = fs::read_to_string(path) else { continue };
                let Some(tree) = parser.parse(&source, None) else { continue };
                self.walk(tree.root_node(), &source, path, &mut Scope::default());
            }
        }

        self.link();
    }

    // Context: one tree walk carries namespace and import state, which query match order cannot.
    fn walk(&mut self, node: Node, src: &str, file: &Path, scope: &mut Scope) {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            match child.kind() {
                "namespace_definition" => {
                    let ns = field(child, "name", src).unwrap_or("").to_string();
                    match child.child_by_field_name("body") {
                        Some(body) => self.walk(body, src, file, &mut Scope { ns, ..Scope::default() }),
                        None => *scope = Scope { ns, ..Scope::default() },
                    }
                }
                "namespace_use_declaration" => parse_imports(child, src, scope),
                "class_declaration" | "interface_declaration" | "trait_declaration" | "enum_declaration" => {
                    self.index_class(child, src, file, scope)
                }
                "function_definition" => {
                    let Some(name) = field(child, "name", src) else { continue };
                    let fqn = join(&scope.ns, name);
                    let id = self.add_method(fqn.clone(), None, child, src, file, scope);
                    self.function_index.entry(fqn.to_lowercase()).or_default().push(id);
                }
                "const_declaration" => self.index_const_decl(child, src, file, &scope.ns, false),
                "function_call_expression" => {
                    if let Some(reg) = parse_hook_call(child, src, scope, file, &Locals::default()) {
                        self.hooks.push(reg);
                    } else if let Some((cname, value)) = define_const(child, src) {
                        self.add_const(cname, value, file, child.start_position().row + 1);
                    }
                    self.walk(child, src, file, scope);
                }
                "member_call_expression" | "nullsafe_member_call_expression" => {
                    if let Some(reg) = parse_register_callback(child, src, scope, file, &Locals::default()) {
                        self.hooks.push(reg);
                    }
                    self.walk(child, src, file, scope);
                }
                _ => self.walk(child, src, file, scope),
            }
        }
    }

    fn add_const(&mut self, key: String, value: String, file: &Path, line: usize) {
        let idx = self.consts.len();
        self.const_index.entry(key.to_lowercase()).or_default().push(idx);
        self.consts.push(ConstInfo {
            key,
            value,
            file_path: file.to_path_buf(),
            line,
        });
    }

    fn index_const_decl(&mut self, node: Node, src: &str, file: &Path, prefix: &str, is_class: bool) {
        let mut cursor = node.walk();
        for elem in node.named_children(&mut cursor) {
            if elem.kind() != "const_element" {
                continue;
            }
            let Some(cname) = elem.named_child(0).and_then(|n| text(n, src)) else { continue };
            let Some(val) = elem.named_child(1).and_then(|n| text(n, src)) else { continue };
            let key = if is_class {
                format!("{prefix}::{cname}")
            } else {
                join(prefix, cname)
            };
            self.add_const(key, val.trim().to_string(), file, elem.start_position().row + 1);
        }
    }

    fn index_class(&mut self, node: Node, src: &str, file: &Path, scope: &Scope) {
        let (Some(name), Some(body)) = (field(node, "name", src), node.child_by_field_name("body")) else { return };
        let fqn = join(&scope.ns, name);
        let mut class = ClassInfo { fqn: fqn.clone(), ..ClassInfo::default() };
        let mut cursor = node.walk();
        for clause in node.named_children(&mut cursor) {
            let mut inner = clause.walk();
            let names = clause.named_children(&mut inner).filter_map(|n| text(n, src)).map(|t| resolve_class(scope, t));
            match clause.kind() {
                // Context: an interface `extends` several interfaces through base_clause; the first stays the parent.
                "base_clause" => {
                    let mut names = names;
                    class.parent = names.next();
                    class.interfaces.extend(names);
                }
                "class_interface_clause" => class.interfaces.extend(names),
                _ => {}
            }
        }

        let members: Vec<Node> = body.named_children(&mut cursor).collect();
        for member in &members {
            match member.kind() {
                "use_declaration" => parse_trait_use(*member, src, scope, &mut class),
                "property_declaration" => {
                    if let Some(ty) = member.child_by_field_name("type").and_then(|t| extract_type_name(t, src, scope)) {
                        let mut pc = member.walk();
                        for child in member.named_children(&mut pc) {
                            if child.kind() == "property_element"
                                && let Some(var) = child.named_child(0).and_then(|n| text(n, src))
                            {
                                class.props.insert(var.trim_start_matches('$').to_lowercase(), ty.clone());
                            }
                        }
                    }
                }
                "const_declaration" => self.index_const_decl(*member, src, file, &fqn, true),
                _ => {}
            }
        }

        let idx = self.classes.len();
        self.classes.push(class);
        self.class_index.entry(fqn.to_lowercase()).or_default().push(idx);
        for member in members.into_iter().filter(|m| m.kind() == "method_declaration") {
            let Some(method) = field(member, "name", src) else { continue };
            let id = self.add_method(format!("{fqn}::{method}"), Some(idx), member, src, file, scope);
            self.classes[idx].methods.insert(method.to_lowercase(), id);
        }
    }

    fn add_method(&mut self, key: String, class: Option<usize>, node: Node, src: &str, file: &Path, scope: &Scope) -> usize {
        let (mut locals, promoted) = collect_params(node, src, scope);
        let mut this_props = promoted;
        let mut const_refs = Vec::new();
        let Extracted { calls, mut hooks, defines } = match node.child_by_field_name("body") {
            Some(body) => {
                collect_local_types(body, src, scope, &mut locals, &mut this_props);
                collect_const_refs(body, src, scope, &mut const_refs);
                extract_calls(&self.call_query, body, src, scope, file, &locals)
            }
            None => Extracted { calls: Vec::new(), hooks: Vec::new(), defines: Vec::new() },
        };
        if let Some(c_idx) = class {
            for (prop, ty) in this_props {
                self.classes[c_idx].props.entry(prop).or_insert(ty);
            }
        }
        for (cname, value, line) in defines {
            self.add_const(cname, value, file, line);
        }
        let id = self.methods.len();
        for h in &mut hooks {
            h.from_method = Some(id);
        }
        self.hooks.extend(hooks);
        let return_type = node.child_by_field_name("return_type").and_then(|t| extract_return_type(t, src, scope));
        self.methods.push(MethodSnippet {
            key,
            file_path: file.to_path_buf(),
            start_line: node.start_position().row + 1,
            end_line: node.end_position().row + 1,
            code: node.utf8_text(src.as_bytes()).unwrap_or("").to_string(),
            class,
            return_type,
            calls,
            edges: Vec::new(),
            hook_edges: Vec::new(),
            const_refs,
            notes: Vec::new(),
        });
        id
    }

    fn link(&mut self) {
        self.reverse_edges = vec![Vec::new(); self.methods.len()];
        self.hook_callers.clear();
        for id in 0..self.methods.len() {
            let (mut edges, mut notes) = (Vec::new(), Vec::new());
            let method = &self.methods[id];
            for call in &method.calls {
                match self.resolve_call(method.class, &call.target) {
                    Ok(target) => {
                        if !edges.contains(&target) {
                            edges.push(target);
                        }
                        if !self.reverse_edges[target].contains(&id) {
                            self.reverse_edges[target].push(id);
                        }
                    }
                    Err(reason) => {
                        if matches!(call.target, Target::Func(_))
                            && reason.starts_with("unresolved:")
                            && call.text.strip_suffix("()").is_some_and(is_builtin_or_wp_core)
                        {
                            continue;
                        }
                        notes.push(format!("{}:L{} `{}`: {reason}", method.file_path.display(), call.line, call.text));
                    }
                }
            }
            self.methods[id].edges = edges;
            self.methods[id].notes = notes;
        }

        for h_idx in 0..self.hooks.len() {
            let owner = self.hooks[h_idx].from_method;
            let owner_class = owner.and_then(|id| self.methods[id].class);
            if let Some(hc) = self.hooks[h_idx].hook_const.clone() {
                let raw_val = match hc {
                    HookConst::Class(cref) => self.resolve_const_value(owner_class, &cref.owner, &cref.name),
                    HookConst::Global(cands) => cands
                        .iter()
                        .find_map(|c| self.const_index.get(&c.to_lowercase()).and_then(|ids| ids.first()).map(|&i| self.consts[i].value.as_str())),
                };
                if let Some(unquoted) = raw_val.and_then(unquote_php_string) {
                    self.hooks[h_idx].hook = unquoted;
                }
            }
            let h = &self.hooks[h_idx];
            let resolved = self.resolve_call(owner_class, &h.target);
            self.hook_index.entry(h.hook.to_lowercase()).or_default().push(h_idx);
            if let Ok(target_id) = resolved {
                self.hook_callers.entry(target_id).or_default().push(h_idx);
                // Context: the owner only registers the callback, so the edge is forward-only; `callers` reports it through hook_callers.
                if let Some(owner_id) = owner {
                    let edge = HookEdge { hook: h.hook.clone(), priority: h.priority.clone(), target: target_id };
                    let m = &mut self.methods[owner_id];
                    if !m.edges.contains(&target_id) {
                        m.edges.push(target_id);
                    }
                    m.hook_edges.push(edge);
                }
            }
            match resolved {
                Ok(target_id) => self.hooks[h_idx].resolved = Some(target_id),
                Err(reason) => {
                    let h = &self.hooks[h_idx];
                    let note = format!("{}:L{} `{}`: {reason}", h.file_path.display(), h.line, h.raw);
                    if let Some(owner_id) = owner {
                        self.methods[owner_id].notes.push(note.clone());
                    }
                    self.hooks[h_idx].note = Some(note);
                }
            }
        }
        for ids in self.hook_index.values_mut() {
            ids.sort_by_key(|&i| self.hooks[i].priority_num);
        }
    }

    fn find_prop(&self, class: &ClassInfo, prop: &str, depth: u8) -> Option<String> {
        if depth >= 32 {
            return None;
        }
        if let Some(ty) = class.props.get(prop) {
            return Some(ty.clone());
        }
        for t in &class.traits {
            for &c in self.class_index.get(&t.to_lowercase()).into_iter().flatten() {
                if let Some(ty) = self.find_prop(&self.classes[c], prop, depth + 1) {
                    return Some(ty);
                }
            }
        }
        if let Some(parent) = class.parent.as_deref() {
            for &c in self.class_index.get(&parent.to_lowercase()).into_iter().flatten() {
                if let Some(ty) = self.find_prop(&self.classes[c], prop, depth + 1) {
                    return Some(ty);
                }
            }
        }
        None
    }

    fn resolve_call(&self, class: Option<usize>, target: &Target) -> Result<usize, String> {
        self.resolve_call_inner(class, target, 0)
    }

    fn resolve_target_class(&self, class: Option<usize>, target: &Target, depth: u8) -> Option<String> {
        if depth >= 16 {
            return None;
        }
        let callee_id = self.resolve_call_inner(class, target, depth + 1).ok()?;
        let callee = &self.methods[callee_id];
        match callee.return_type.as_ref()? {
            ReturnType::Class(c) => Some(c.clone()),
            ReturnType::SelfType => callee.class.map(|c| self.classes[c].fqn.clone()),
            // Context: `static` is the late-bound receiver class, which can be a subclass of the declaring class; `parent::` forwards the caller's class.
            ReturnType::StaticType => match target {
                Target::Class(c, _) => Some(c.clone()),
                Target::Own(_) | Target::Parent(_) => class.map(|c| self.classes[c].fqn.clone()),
                Target::Prop(p, _) => class.and_then(|c| self.find_prop(&self.classes[c], p, 0)),
                Target::CallResult(recv, _) => self.resolve_target_class(class, recv, depth + 1),
                Target::Func(_) | Target::Dynamic => None,
            }
            .or_else(|| callee.class.map(|c| self.classes[c].fqn.clone())),
            ReturnType::Parent => callee.class.and_then(|c| self.classes[c].parent.clone()),
        }
    }

    fn resolve_call_inner(&self, class_idx: Option<usize>, target: &Target, depth: u8) -> Result<usize, String> {
        let class = class_idx.map(|c| &self.classes[c]);
        let found = match target {
            Target::Own(m) => match class {
                Some(c) => self.find_in(c, m, 0),
                None => return Err("unresolved: no enclosing class".into()),
            },
            Target::Parent(m) => match class.and_then(|c| c.parent.as_deref()) {
                Some(parent) => self.find(parent, m, 0),
                None => return Err("unresolved: no parent class".into()),
            },
            Target::Class(c, m) => self.find(c, m, 0),
            Target::Prop(p, m) => match class.and_then(|c| self.find_prop(c, p, 0)) {
                Some(prop_cls) => self.find(&prop_cls, m, 0),
                None => return Err("unresolved: receiver type unknown".into()),
            },
            Target::CallResult(recv_call, m) => match self.resolve_target_class(class_idx, recv_call, depth) {
                Some(ret_cls) => self.find(&ret_cls, m, 0),
                None => return Err("unresolved: receiver type unknown".into()),
            },
            Target::Func(candidates) => Found::Hits(
                candidates
                    .iter()
                    .find_map(|c| self.function_index.get(&c.to_lowercase()))
                    .cloned()
                    .unwrap_or_default(),
            ),
            Target::Dynamic => return Err("unresolved: receiver type unknown".into()),
        };
        match found {
            Found::Hits(ids) if ids.len() == 1 => Ok(ids[0]),
            Found::Hits(ids) if ids.is_empty() => Err("unresolved: no matching definition".into()),
            Found::Hits(ids) => Err(format!("ambiguous: {}", self.locate_all(&ids))),
            Found::Conflict(ids) => Err(format!("trait conflict: {}", self.locate_all(&ids))),
        }
    }

    // Context: every definition of the class FQN is searched, so duplicates across files surface as ambiguous.
    fn find(&self, class: &str, method: &str, depth: u8) -> Found {
        let mut hits = Vec::new();
        if depth < 32 {
            for &c in self.class_index.get(&class.to_lowercase()).into_iter().flatten() {
                match self.find_in(&self.classes[c], method, depth + 1) {
                    Found::Hits(h) => hits.extend(h),
                    conflict => return conflict,
                }
            }
        }
        Found::Hits(uniq(hits))
    }

    // Context: PHP precedence is own method, then trait (after insteadof/as), then parent.
    fn find_in(&self, class: &ClassInfo, method: &str, depth: u8) -> Found {
        if let Some(&id) = class.methods.get(method) {
            return Found::Hits(vec![id]);
        }
        let mut hits = Vec::new();
        for (from, original, alias) in &class.aliases {
            if alias == method {
                for t in from.as_ref().map_or(class.traits.as_slice(), std::slice::from_ref) {
                    if let Found::Hits(h) = self.find(t, original, depth) {
                        hits.extend(h);
                    }
                }
            }
        }
        if hits.is_empty() {
            for t in &class.traits {
                let lt = t.to_lowercase();
                if class.excluded.iter().any(|(et, em)| *et == lt && em == method) {
                    continue;
                }
                match self.find(t, method, depth) {
                    Found::Hits(h) => hits.extend(h),
                    conflict => return conflict,
                }
            }
        }
        let hits = uniq(hits);
        match hits.len() {
            0 => class.parent.as_deref().map_or(Found::Hits(hits), |p| self.find(p, method, depth)),
            1 => Found::Hits(hits),
            _ => Found::Conflict(hits),
        }
    }

    fn locate(&self, id: usize) -> String {
        let m = &self.methods[id];
        format!("{} ({}:L{})", m.key, m.file_path.display(), m.start_line)
    }

    fn locate_all(&self, ids: &[usize]) -> String {
        ids.iter().map(|&id| self.locate(id)).collect::<Vec<_>>().join(", ")
    }

    // Context: exact FQN (case-insensitive, optional leading `\`) wins; otherwise a namespace-suffix or bare method-name match.
    fn lookup(&self, query: &str) -> Vec<usize> {
        let q = query.trim_start_matches('\\').to_lowercase();
        let keys: Vec<String> = self.methods.iter().map(|m| m.key.to_lowercase()).collect();
        let ids_where = |pred: &dyn Fn(&str) -> bool| -> Vec<usize> {
            keys.iter().enumerate().filter(|(_, k)| pred(k)).map(|(i, _)| i).collect()
        };
        let exact = ids_where(&|k| k == q);
        if !exact.is_empty() {
            return exact;
        }
        let (ns_suffix, method_suffix) = (format!("\\{q}"), format!("::{q}"));
        ids_where(&|k| k.ends_with(&ns_suffix) || k.ends_with(&method_suffix))
    }

    #[cfg(test)]
    pub fn dump_chain(&self, start_method: &str) -> String {
        self.dump_chain_with(start_method, &ChainOpts::default())
    }

    fn resolve_const_value(&self, class: Option<usize>, owner: &ConstOwner, name: &str) -> Option<&str> {
        let fqn = match owner {
            ConstOwner::Own => self.classes[class?].fqn.as_str(),
            ConstOwner::Parent => self.classes[class?].parent.as_deref()?,
            ConstOwner::Class(c) => c.as_str(),
        };
        self.find_const(fqn, name, 0)
    }

    // Context: PHP looks up a class constant in the class, then its parent chain, interfaces, and traits.
    fn find_const(&self, class: &str, name: &str, depth: u8) -> Option<&str> {
        if depth >= 32 {
            return None;
        }
        if let Some(&i) = self.const_index.get(&format!("{class}::{name}").to_lowercase()).and_then(|ids| ids.first()) {
            return Some(&self.consts[i].value);
        }
        self.class_index.get(&class.to_lowercase()).into_iter().flatten().find_map(|&c| {
            let info = &self.classes[c];
            info.parent
                .iter()
                .chain(&info.interfaces)
                .chain(&info.traits)
                .find_map(|up| self.find_const(up, name, depth + 1))
        })
    }

    fn matches_filter(key: &str, filter: &str) -> bool {
        let k = key.to_lowercase();
        let q = filter.trim_start_matches('\\').to_lowercase();
        k == q || k.ends_with(&format!("\\{q}")) || k.ends_with(&format!("::{q}"))
    }

    pub fn dump_chain_with(&self, start_method: &str, opts: &ChainOpts) -> String {
        let mut walk = ChainWalk {
            seen: vec![false; self.methods.len()],
            queue: VecDeque::new(),
            out: String::new(),
            notes: Vec::new(),
        };
        let emit_header = opts.show.is_none();

        if let Some(hook_name) = start_method.strip_prefix("hook:") {
            let Some(regs) = self.hook_index.get(&hook_name.to_lowercase()) else {
                return format!("ERROR: Hook '{hook_name}' not found.\n");
            };
            self.seed_hook_chain(hook_name, regs, &mut walk, emit_header);
        } else {
            match self.lookup(start_method).as_slice() {
                [] => {
                    let Some(regs) = self.hook_index.get(&start_method.to_lowercase()) else {
                        return format!("ERROR: Method '{start_method}' not found.\n");
                    };
                    self.seed_hook_chain(start_method, regs, &mut walk, emit_header);
                }
                [id] => {
                    walk.seen[*id] = true;
                    walk.queue.push_back((*id, 0));
                }
                ids => {
                    let list: String = ids.iter().map(|&id| format!("- {}\n", self.locate(id))).collect();
                    return format!("ERROR: Method '{start_method}' is ambiguous; use one of:\n{list}");
                }
            }
        }

        let ChainWalk { mut seen, mut queue, mut out, mut notes } = walk;
        let mut step = 1;
        let mut shown = false;
        while let Some((id, depth)) = queue.pop_front() {
            let m = &self.methods[id];
            if opts.show.as_deref().is_none_or(|f| Self::matches_filter(&m.key, f)) {
                shown = true;
                let _ = writeln!(out, "### [{step}] {} ({}:L{}-L{})", m.key, m.file_path.display(), m.start_line, m.end_line);
                for e in &m.hook_edges {
                    let _ = writeln!(out, "- {}@{} → {}", e.hook, e.priority, self.methods[e.target].key);
                }
                if !opts.list {
                    let consts: Vec<String> = m
                        .const_refs
                        .iter()
                        .filter_map(|r| self.resolve_const_value(m.class, &r.owner, &r.name).map(|v| format!("{} = {v}", r.display)))
                        .collect();
                    if !consts.is_empty() {
                        let _ = writeln!(out, "Consts: {}", consts.join(", "));
                    }
                    out.push_str("```php\n");
                    out.push_str(m.code.trim());
                    out.push_str("\n```\n\n");
                }
            }
            step += 1;
            notes.extend(m.notes.iter().cloned());
            if opts.depth.is_none_or(|max| depth < max) {
                for &next in &m.edges {
                    if !seen[next] {
                        seen[next] = true;
                        queue.push_back((next, depth + 1));
                    }
                }
            }
        }

        if let Some(filter) = &opts.show {
            if !shown {
                return format!("ERROR: Method '{filter}' not in chain.\n");
            }
            return out;
        }
        // Context: a hook note is added by the hook seed and again by its owner method when both are in the chain.
        let mut once = std::collections::HashSet::new();
        notes.retain(|n| once.insert(n.clone()));
        if !opts.list && !notes.is_empty() {
            out.push_str("### Unresolved calls\n");
            for note in notes {
                let _ = writeln!(out, "- {note}");
            }
        }
        out
    }

    pub fn dump_callers(&self, target_method: &str) -> String {
        let start = match self.lookup(target_method).as_slice() {
            [] => return format!("ERROR: Method '{target_method}' not found.\n"),
            [id] => *id,
            ids => {
                let list: String = ids.iter().map(|&id| format!("- {}\n", self.locate(id))).collect();
                return format!("ERROR: Method '{target_method}' is ambiguous; use one of:\n{list}");
            }
        };

        let mut out = format!("### Callers of {}\n", self.locate(start));
        let mut seen = vec![false; self.methods.len()];
        // Context: depth-first, so each caller prints directly under the method it calls; a repeat prints once more as "(see above)".
        let mut stack = vec![(start, 0usize)];
        let mut found_any = false;
        while let Some((id, depth)) = stack.pop() {
            if depth > 0 {
                found_any = true;
                let indent = "  ".repeat(depth - 1);
                if seen[id] {
                    let _ = writeln!(out, "{indent}- {} (see above)", self.methods[id].key);
                    continue;
                }
                let _ = writeln!(out, "{indent}- {}", self.locate(id));
            }
            seen[id] = true;
            let indent = "  ".repeat(depth);
            for &h_idx in self.hook_callers.get(&id).into_iter().flatten() {
                found_any = true;
                let h = &self.hooks[h_idx];
                let via = h.from_method.map_or_else(|| format!("{}:L{}", h.file_path.display(), h.line), |m| self.locate(m));
                let _ = writeln!(out, "{indent}- {}@{} → {} (via {via})", h.hook, h.priority, self.methods[id].key);
            }
            stack.extend(self.reverse_edges[id].iter().rev().map(|&caller| (caller, depth + 1)));
        }
        if !found_any {
            out.push_str("(no callers found)\n");
        }
        out
    }

    pub fn dump_const(&self, query: &str) -> String {
        let q = query.trim_start_matches('\\').to_lowercase();
        let exact: Vec<usize> = self.const_index.get(&q).cloned().unwrap_or_default();
        let ids = if !exact.is_empty() {
            exact
        } else {
            let (ns_suffix, cls_suffix) = (format!("\\{q}"), format!("::{q}"));
            self.consts
                .iter()
                .enumerate()
                .filter(|(_, c)| {
                    let k = c.key.to_lowercase();
                    k.ends_with(&ns_suffix) || k.ends_with(&cls_suffix)
                })
                .map(|(i, _)| i)
                .collect()
        };
        if ids.is_empty() {
            return format!("ERROR: Constant '{query}' not found.\n");
        }
        let mut out = String::new();
        for id in ids {
            let c = &self.consts[id];
            let _ = writeln!(out, "{} = {} ({}:L{})", c.key, c.value, c.file_path.display(), c.line);
        }
        out
    }

    fn seed_hook_chain(&self, hook_name: &str, regs: &[usize], walk: &mut ChainWalk, emit_header: bool) {
        if emit_header {
            // Context: fmt::Write for String never returns Err.
            let _ = writeln!(walk.out, "### Hook `{hook_name}`");
        }
        for &h_idx in regs {
            let h = &self.hooks[h_idx];
            match h.resolved {
                Some(target_id) => {
                    if emit_header {
                        let _ = writeln!(walk.out, "- {}@{} → {}", h.hook, h.priority, self.methods[target_id].key);
                    }
                    if !walk.seen[target_id] {
                        walk.seen[target_id] = true;
                        walk.queue.push_back((target_id, 0));
                    }
                }
                None => walk.notes.extend(h.note.iter().cloned()),
            }
        }
        if emit_header {
            walk.out.push('\n');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(name: &str, files: &[(&str, &str)]) -> CodebaseChainScanner {
        let dir = std::env::temp_dir().join(format!("cs-chain-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        for (file, php) in files {
            fs::write(dir.join(file), php).unwrap();
        }
        let mut scanner = CodebaseChainScanner::default();
        scanner.scan_dir(&dir);
        let _ = fs::remove_dir_all(&dir);
        scanner
    }

    fn steps(out: &str) -> Vec<&str> {
        out.lines()
            .filter_map(|l| l.strip_prefix("### ["))
            .filter_map(|l| l.split_once("] "))
            .filter_map(|(_, rest)| rest.split(" (").next())
            .collect()
    }

    fn notes(out: &str) -> Vec<&str> {
        out.lines().filter(|l| l.starts_with("- ")).collect()
    }

    #[test]
    fn parses_declarations_and_scopes_calls() {
        let scanner = scan(
            "basic",
            &[(
                "sample.php",
                r#"<?php
function boot() { helper(); }
function helper() {}
class A {
    function run() { $this->save(); self::stop(); other(); Plain::go(); }
    function save() {}
    function stop() {}
}
class B { function save() {} }
trait T { function t() { $this->save(); } }
interface I { function decl(); }
enum E { case X; function e() { boot(); } }
"#,
            )],
        );

        for key in ["boot", "helper", "A::run", "A::save", "A::stop", "B::save", "T::t", "I::decl", "E::e"] {
            assert!(!scanner.dump_chain(key).contains("ERROR"), "not indexed: {key}");
        }

        let run = scanner.dump_chain("A::run");
        assert_eq!(steps(&run), ["A::run", "A::save", "A::stop"], "{run}");
        assert!(run.contains("`other()`: unresolved") && run.contains("`Plain::go()`: unresolved"), "{run}");

        assert_eq!(steps(&scanner.dump_chain("boot")), ["boot", "helper"]);
        assert_eq!(steps(&scanner.dump_chain("T::t")), ["T::t"], "trait $this call leaked");
        assert_eq!(steps(&scanner.dump_chain("E::e")), ["E::e", "boot", "helper"]);
        assert_eq!(steps(&scanner.dump_chain("run")), ["A::run", "A::save", "A::stop"]);
        assert!(scanner.dump_chain("save").contains("ambiguous"));
        assert!(scanner.dump_chain("nope").contains("not found"));
    }

    #[test]
    fn resolves_namespaces_and_imports() {
        let scanner = scan(
            "ns",
            &[
                (
                    "a.php",
                    r#"<?php
namespace App\Models;
class User { function save() { helper(); \strlen('x'); } }
function helper() {}
"#,
                ),
                (
                    "b.php",
                    r#"<?php
namespace App\Http;
use App\Models\User;
use App\{Models\User as U2};
use function App\Models\helper as h;
class Controller {
    function run() { User::save(); U2::SAVE(); h(); \App\Models\helper(); Models\Nope::x(); }
}
"#,
                ),
                (
                    "c.php",
                    r#"<?php
namespace One { class A { function a() {} } }
namespace Two { use One\A; class B { function b() { A::a(); } } }
namespace Three { class C { function c() { A::a(); } } }
"#,
                ),
            ],
        );

        let run = scanner.dump_chain("App\\Http\\Controller::run");
        assert_eq!(steps(&run), ["App\\Http\\Controller::run", "App\\Models\\User::save", "App\\Models\\helper"], "{run}");
        let n = notes(&run);
        assert_eq!(n.len(), 1, "{run}");
        assert!(n.iter().any(|l| l.contains("b.php:L7 `Models\\Nope::x()`: unresolved")), "{run}");

        assert_eq!(steps(&scanner.dump_chain("\\app\\models\\user::save")), ["App\\Models\\User::save", "App\\Models\\helper"]);
        assert_eq!(steps(&scanner.dump_chain("User::save"))[0], "App\\Models\\User::save");
        assert_eq!(steps(&scanner.dump_chain("Two\\B::b")), ["Two\\B::b", "One\\A::a"]);
        let c = scanner.dump_chain("Three\\C::c");
        assert_eq!(steps(&c), ["Three\\C::c"], "import leaked across namespace blocks: {c}");
        assert!(c.contains("`A::a()`: unresolved"), "{c}");
    }

    #[test]
    fn reports_duplicates_as_ambiguous() {
        let scanner = scan(
            "dup",
            &[
                ("one.php", "<?php\nnamespace App\\One;\nclass Svc { function go() {} }\nclass Dup { function go() {} }\n"),
                ("two.php", "<?php\nnamespace App\\Two;\nclass Svc { function go() {} }\n"),
                ("three.php", "<?php\nnamespace App\\One;\nclass Dup { function go() {} }\nclass Caller { function run() { Dup::go(); } }\n"),
            ],
        );

        let short = scanner.dump_chain("Svc::go");
        assert!(short.contains("ambiguous"), "{short}");
        assert!(short.contains("App\\One\\Svc::go (") && short.contains("one.php:L3"), "{short}");
        assert!(short.contains("App\\Two\\Svc::go (") && short.contains("two.php:L3"), "{short}");
        assert_eq!(steps(&scanner.dump_chain("App\\One\\Svc::go")), ["App\\One\\Svc::go"]);

        let dup = scanner.dump_chain("App\\One\\Dup::go");
        assert!(dup.contains("ambiguous") && dup.contains("one.php:L4") && dup.contains("three.php:L3"), "{dup}");

        let caller = scanner.dump_chain("Caller::run");
        assert_eq!(steps(&caller), ["App\\One\\Caller::run"]);
        assert!(caller.contains("`Dup::go()`: ambiguous") && caller.contains("one.php:L4") && caller.contains("three.php:L3"), "{caller}");
    }

    #[test]
    fn resolves_traits_and_parents() {
        let scanner = scan(
            "traits",
            &[(
                "t.php",
                r#"<?php
trait Hello { function say() {} function hi() {} }
trait World { function say() {} function hi() {} }
class Base { function up() {} function say() {} }
class Child extends Base {
    use Hello, World { Hello::say insteadof World; World::say as worldSay; }
    function run() { $this->say(); $this->worldSay(); self::up(); static::UP(); parent::say(); $this?->say(); }
    function bad() { $this->hi(); $obj->x(); $this->$dyn(); parent::nope(); }
}
class Own extends Base { use Hello; function say() {} function go() { $this->say(); $this->up(); } }
class Mid extends Base { use Hello; function go() { $this->say(); } }
"#,
            )],
        );

        assert_eq!(
            steps(&scanner.dump_chain("Child::run")),
            ["Child::run", "Hello::say", "World::say", "Base::up", "Base::say"]
        );

        let bad = scanner.dump_chain("Child::bad");
        assert_eq!(steps(&bad), ["Child::bad"]);
        let n = notes(&bad);
        assert_eq!(n.len(), 3, "dynamic $this->$dyn() must not be reported: {bad}");
        assert!(n[0].contains("`$this->hi()`: trait conflict") && n[0].contains("Hello::hi (") && n[0].contains("World::hi ("), "{bad}");
        assert!(n[1].contains("`$obj->x()`: unresolved: receiver type unknown"), "{bad}");
        assert!(n[2].contains("`parent::nope()`: unresolved"), "{bad}");

        assert_eq!(steps(&scanner.dump_chain("Own::go")), ["Own::go", "Own::say", "Base::up"]);
        assert_eq!(steps(&scanner.dump_chain("Mid::go")), ["Mid::go", "Hello::say"], "trait must win over parent");
    }

    #[test]
    fn hook_registrations_resolve_callbacks_and_sort_by_priority() {
        let scanner = scan(
            "hooks",
            &[(
                "hooks.php",
                r#"<?php
function func() {}
class Q { function m5() {} function run() {} }
class A {
    function f() {
        add_action('init', [$this, 'm'], 20);
        add_action('init', array(self::class, "m2"), 5);
        add_action('init', 'func');
        add_action('init', [wd_di()->get(Q::class), 'm5'], PRIO);
        add_action('init', [$this, 'missing']);
        wd_di()->get(Q::class)->run();
    }
    function m() {}
    function m2() {}
}
add_filter('top', 'A::m');
"#,
            )],
        );

        let out = scanner.dump_chain("hook:init");
        let regs: Vec<&str> = out.lines().skip(1).take_while(|l| l.starts_with("- ")).collect();
        assert_eq!(regs, ["- init@5 → A::m2", "- init@10 → func", "- init@20 → A::m", "- init@PRIO (unknown priority) → Q::m5"], "{out}");
        assert_eq!(out.matches("`add_action('init', [$this, 'missing'])`").count(), 1, "unresolved hook note must appear once: {out}");

        assert_eq!(steps(&scanner.dump_chain("top")), ["A::m"], "bare hook name falls back to hook lookup");

        let f = steps(&scanner.dump_chain("A::f")).join(",");
        assert!(f.starts_with("A::f,") && f.contains("Q::run") && f.contains("A::m2"), "{f}");
        assert!(scanner.dump_chain("hook:nope").starts_with("ERROR: Hook 'nope' not found."));
    }

    #[test]
    fn callers_print_each_caller_under_its_callee() {
        let scanner = scan(
            "callers",
            &[(
                "c.php",
                r#"<?php
class Svc { function leaf() {} }
class P1 { function a() { (new Svc)->leaf(); } }
class P2 { function b() { (new Svc)->leaf(); (new P1)->a(); } }
class G1 { function g1() { (new P1)->a(); } }
class G2 { function g2() { (new P2)->b(); } }
class H {
    function boot() { add_action('init', [$this, 'cb'], 5); }
    function cb() {}
}
"#,
            )],
        );

        let out = scanner.dump_callers("Svc::leaf");
        let lines: Vec<&str> = out.lines().skip(1).map(|l| l.split(" (").next().unwrap_or(l)).collect();
        assert_eq!(
            lines,
            ["- P1::a", "  - P2::b", "    - G2::g2", "  - G1::g1", "- P2::b"],
            "{out}"
        );
        assert!(out.contains("- P2::b (see above)"), "{out}");

        let cb = scanner.dump_callers("H::cb");
        assert!(cb.contains("- init@5 → H::cb (via H::boot ("), "{cb}");
        assert!(!cb.lines().any(|l| l.starts_with("- H::boot")), "registering a hook is not a call: {cb}");
        assert!(scanner.dump_callers("G1::g1").contains("(no callers found)"));
    }

    #[test]
    fn resolves_locals_typed_and_injected_properties() {
        let scanner = scan(
            "locals",
            &[(
                "l.php",
                r#"<?php
class X { function m() {} }
class Y { function m() {} }
class Q { function add() {} }
class N { function n() {} }
class D { function d() {} }
class Flow {
    function run(X $p) {
        $o = new X(); $o->m();
        $o = new Y(); $o->m();
        $o = make(); $o->m();
        $a = $b = new Q(); $a->add();
        $p->m();
    }
}
class Base {
    private ?Q $queue;
    function __construct(private X $x, D $d) { $this->d = $d; $this->n = new N(); }
}
class Child extends Base {
    function go() { $this->queue->add(); $this->x->m(); $this->d->d(); $this->n->n(); }
}
"#,
            )],
        );

        let run = scanner.dump_chain("Flow::run");
        assert_eq!(steps(&run), ["Flow::run", "X::m", "Y::m", "Q::add"], "{run}");
        assert!(run.contains("`$o->m()`: unresolved: receiver type unknown"), "reassignment to an unknown value must drop the old type: {run}");

        let go = scanner.dump_chain("Child::go");
        assert_eq!(steps(&go), ["Child::go", "Q::add", "X::m", "D::d", "N::n"], "{go}");
    }

    #[test]
    fn chain_list_show_and_depth_limit_output() {
        let scanner = scan(
            "opts",
            &[(
                "o.php",
                "<?php\nclass A { function a() { $this->b(); } function b() { $this->c(); } function c() { other(); } }\n",
            )],
        );
        let opts = |list, show: Option<&str>, depth| ChainOpts { list, show: show.map(String::from), depth };

        let list = scanner.dump_chain_with("A::a", &opts(true, None, None));
        assert_eq!(steps(&list), ["A::a", "A::b", "A::c"]);
        assert!(!list.contains("```") && !list.contains("Unresolved"), "{list}");

        let show = scanner.dump_chain_with("A::a", &opts(false, Some("c"), None));
        assert_eq!(steps(&show), ["A::c"], "{show}");
        assert!(show.contains("function c()") && !show.contains("function b()"), "{show}");
        assert!(scanner.dump_chain_with("A::a", &opts(false, Some("zzz"), None)).contains("not in chain"));

        assert_eq!(steps(&scanner.dump_chain_with("A::a", &opts(false, None, Some(0)))), ["A::a"]);
        assert_eq!(steps(&scanner.dump_chain_with("A::a", &opts(false, None, Some(1)))), ["A::a", "A::b"]);
    }

    #[test]
    fn hides_only_unqualified_builtins_from_unresolved() {
        let scanner = scan(
            "builtins",
            &[(
                "b.php",
                r#"<?php
namespace App;
class A { function a() { strlen('x'); \wp_die(); is_array([]); is_mine(); \App\Helpers\wp_x(); file_helper(); } }
"#,
            )],
        );
        let out = scanner.dump_chain("App\\A::a");
        let n = notes(&out);
        assert_eq!(n.len(), 3, "{out}");
        for kept in ["`is_mine()`", "`\\App\\Helpers\\wp_x()`", "`file_helper()`"] {
            assert!(out.contains(kept), "{kept} must stay listed: {out}");
        }
    }

    #[test]
    fn inlines_inherited_constants_and_indexes_defines() {
        let scanner = scan(
            "consts",
            &[(
                "k.php",
                r#"<?php
namespace App;
interface Limits { const MAX = 9; }
class Base implements Limits { const Z = 'z'; }
class C extends Base {
    const TTL = 12 * HOUR_IN_SECONDS;
    function go() { return self::TTL + parent::Z + static::MAX + Base::MAX + Nope::X; }
}
class Boot { function define_constants() { define('WD_FOO', 42); } }
define('WD_TOP', 'top');
const NS_C = 1;
"#,
            )],
        );

        let go = scanner.dump_chain("App\\C::go");
        assert!(
            go.contains("Consts: self::TTL = 12 * HOUR_IN_SECONDS, parent::Z = 'z', static::MAX = 9, Base::MAX = 9\n"),
            "{go}"
        );

        assert!(scanner.dump_const("WD_FOO").starts_with("WD_FOO = 42 ("), "define() inside a method");
        assert!(scanner.dump_const("WD_TOP").starts_with("WD_TOP = 'top' ("));
        assert!(scanner.dump_const("NS_C").starts_with("App\\NS_C = 1 ("));
        assert!(scanner.dump_const("TTL").starts_with("App\\C::TTL = 12 * HOUR_IN_SECONDS ("));
        assert!(scanner.dump_const("NOPE").starts_with("ERROR"));
    }

    #[test]
    fn resolves_hook_names_from_constants() {
        let scanner = scan(
            "hook_consts",
            &[(
                "h.php",
                r#"<?php
namespace App;
define('GLOBAL_HOOK', 'wpdef_global_evt');
class Hooks { const EXT = 'wpdef_ext_evt'; }
class Worker {
    const HOOK = 'wpdef_crawler_dns_worker';
    function boot() {
        add_action(self::HOOK, [$this, 'run'], 5);
        add_filter(Hooks::EXT, [$this, 'ext']);
        add_action(GLOBAL_HOOK, [$this, 'glob']);
    }
    function run() {}
    function ext() {}
    function glob() {}
}
"#,
            )],
        );

        let boot = scanner.dump_chain("App\\Worker::boot");
        assert!(boot.contains("- wpdef_crawler_dns_worker@5 → App\\Worker::run\n"), "{boot}");
        assert!(boot.contains("- wpdef_ext_evt@10 → App\\Worker::ext\n"), "{boot}");
        assert!(boot.contains("- wpdef_global_evt@10 → App\\Worker::glob\n"), "{boot}");

        let by_hook = scanner.dump_chain("hook:wpdef_crawler_dns_worker");
        assert_eq!(steps(&by_hook), ["App\\Worker::run"], "{by_hook}");
        assert!(by_hook.contains("- wpdef_crawler_dns_worker@5 → App\\Worker::run\n"), "{by_hook}");

        let callers = scanner.dump_callers("App\\Worker::run");
        assert!(callers.contains("wpdef_crawler_dns_worker@5 → App\\Worker::run"), "{callers}");
    }

    #[test]
    fn parses_register_callback_as_cron_hook() {
        let scanner = scan(
            "cron_hooks",
            &[(
                "c.php",
                r#"<?php
namespace App;
class Dns_Queue {
    const CRON_HOOK = 'wpdef_crawler_dns_worker';
    function register($cron) {
        $cron->register_callback(self::CRON_HOOK, [$this, 'process'], 'every_5_min');
    }
    function process() { $this->work(); }
    function work() {}
}
"#,
            )],
        );

        let reg = scanner.dump_chain("App\\Dns_Queue::register");
        assert_eq!(steps(&reg), ["App\\Dns_Queue::register", "App\\Dns_Queue::process", "App\\Dns_Queue::work"], "{reg}");
        assert!(reg.contains("- wpdef_crawler_dns_worker@cron → App\\Dns_Queue::process\n"), "{reg}");
        assert!(!reg.contains("Unresolved calls"), "{reg}");

        let by_hook = scanner.dump_chain("hook:wpdef_crawler_dns_worker");
        assert_eq!(steps(&by_hook), ["App\\Dns_Queue::process", "App\\Dns_Queue::work"], "{by_hook}");
        assert!(by_hook.contains("- wpdef_crawler_dns_worker@cron → App\\Dns_Queue::process\n"), "{by_hook}");

        let callers = scanner.dump_callers("App\\Dns_Queue::process");
        assert!(callers.contains("wpdef_crawler_dns_worker@cron → App\\Dns_Queue::process"), "{callers}");
    }

    #[test]
    fn follows_declared_return_types() {
        let scanner = scan(
            "ret_types",
            &[(
                "r.php",
                r#"<?php
namespace App;
class Known_Bots {
    function is_known_bot(): bool { return true; }
    function chain(): self { return $this; }
}
class Known_Bots_Factory {
    static function create(): Known_Bots { return new Known_Bots(); }
}
class Base {
    static function make(): static { return new static(); }
}
class Sub extends Base {
    function sub_only() {}
}
function get_bots(): ?Known_Bots { return new Known_Bots(); }
class Runner {
    function helper(): ?Known_Bots { return new Known_Bots(); }
    function go() {
        Known_Bots_Factory::create()->is_known_bot();
        $this->helper()->chain()->is_known_bot();
        get_bots()->is_known_bot();
        Sub::make()->sub_only();
        $b = Known_Bots_Factory::create();
        $b->is_known_bot();
    }
}
"#,
            )],
        );

        let go = scanner.dump_chain("App\\Runner::go");
        assert_eq!(
            steps(&go),
            [
                "App\\Runner::go",
                "App\\Known_Bots_Factory::create",
                "App\\Known_Bots::is_known_bot",
                "App\\Runner::helper",
                "App\\Known_Bots::chain",
                "App\\get_bots",
                "App\\Base::make",
                "App\\Sub::sub_only",
            ],
            "{go}"
        );
        assert!(!go.contains("Unresolved calls"), "{go}");
    }

    #[test]
    fn register_callback_keeps_call_edge_for_typed_receiver() {
        let scanner = scan(
            "cron_edge",
            &[(
                "e.php",
                r#"<?php
namespace App;
class Cron {
    function register_callback(string $hook, callable $cb, int $every) {}
}
class Job {
    const HOOK = 'wpdef_job_evt';
    function boot(Cron $cron) {
        $cron->register_callback(self::HOOK, [$this, 'tick'], 3600);
    }
    function tick() {}
}
"#,
            )],
        );

        let boot = scanner.dump_chain("App\\Job::boot");
        assert_eq!(steps(&boot), ["App\\Job::boot", "App\\Cron::register_callback", "App\\Job::tick"], "{boot}");
        assert!(boot.contains("- wpdef_job_evt@cron → App\\Job::tick\n"), "{boot}");
        assert!(!boot.contains("Unresolved calls"), "{boot}");

        let callers = scanner.dump_callers("App\\Cron::register_callback");
        assert!(callers.contains("App\\Job::boot"), "{callers}");
    }

    #[test]
    fn static_return_type_binds_to_receiver_class() {
        let scanner = scan(
            "static_ret",
            &[(
                "s.php",
                r#"<?php
namespace App;
class Base {
    function make(): static { return $this; }
}
class Sub extends Base {
    function sub_only() {}
    function make(): static { return parent::make(); }
    function go() {
        $this->make()->sub_only();
        parent::make()->sub_only();
    }
}
class Holder {
    private Sub $sub;
    function run() {
        $this->sub->make()->sub_only();
        $s = new Sub();
        $s->make()->make()->sub_only();
    }
}
"#,
            )],
        );

        let go = scanner.dump_chain("App\\Sub::go");
        assert!(steps(&go).contains(&"App\\Sub::sub_only"), "{go}");
        assert!(!go.contains("Unresolved calls"), "{go}");

        let run = scanner.dump_chain("App\\Holder::run");
        assert!(steps(&run).contains(&"App\\Sub::sub_only"), "{run}");
        assert!(!run.contains("Unresolved calls"), "{run}");
    }
}
