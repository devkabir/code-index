use super::syntax::{has_keyword, text};
use super::types::Receiver;
use std::collections::HashMap;
use tree_sitter::Node;

// Context: imports reset at every namespace declaration; keys are lowercase aliases, values are FQNs.
#[derive(Default)]
pub(super) struct Scope {
    pub(super) ns: String,
    pub(super) classes: HashMap<String, String>,
    pub(super) functions: HashMap<String, String>,
}

pub(super) fn join(ns: &str, name: &str) -> String {
    if ns.is_empty() { name.to_string() } else { format!("{ns}\\{name}") }
}

fn last_segment(name: &str) -> &str {
    name.rsplit('\\').next().unwrap_or(name)
}

// Context: fully qualified names skip imports; otherwise the first segment goes through the import table, else the namespace is prepended.
pub(super) fn resolve_class(scope: &Scope, name: &str) -> String {
    if let Some(abs) = name.strip_prefix('\\') {
        return abs.to_string();
    }
    let (first, rest) = name.split_once('\\').map_or((name, None), |(f, r)| (f, Some(r)));
    match scope.classes.get(&first.to_lowercase()) {
        Some(fqn) => rest.map_or(fqn.clone(), |r| format!("{fqn}\\{r}")),
        None => join(&scope.ns, name),
    }
}

pub(super) fn class_ref(name: &str, scope: &Scope) -> Receiver {
    if name.eq_ignore_ascii_case("self") || name.eq_ignore_ascii_case("static") {
        Receiver::Own
    } else if name.eq_ignore_ascii_case("parent") {
        Receiver::Parent
    } else {
        Receiver::Class(resolve_class(scope, name))
    }
}

// Context: unqualified function calls try `use function`, then the current namespace, then the global function.
pub(super) fn function_candidates(scope: &Scope, name: &str) -> Vec<String> {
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
pub(super) fn parse_imports(node: Node, src: &str, scope: &mut Scope) {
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
