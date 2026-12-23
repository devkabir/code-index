use super::scope::{Scope, resolve_class};
use super::syntax::{text, unwrap_parens};
use super::types::{ClassInfo, ReturnType};
use tree_sitter::Node;

// Context: `self` and `parent` in a parameter or property type name the declaring class, so they need `class` to resolve.
pub(super) fn declared_class(node: Node, src: &str, scope: &Scope, class: Option<&ClassInfo>) -> Option<String> {
    match extract_return_type(node, src, scope)? {
        ReturnType::Class(c) => Some(c),
        ReturnType::SelfType | ReturnType::StaticType => class.map(|c| c.fqn.clone()),
        ReturnType::Parent => class.and_then(|c| c.parent.clone()),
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

pub(super) fn extract_return_type(node: Node, src: &str, scope: &Scope) -> Option<ReturnType> {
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
            let mut found: Vec<ReturnType> = node
                .named_children(&mut cursor)
                .filter_map(|c| extract_return_type(c, src, scope))
                .collect();
            found.pop().filter(|_| found.is_empty())
        }
        "intersection_type" => None,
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
