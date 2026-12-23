use super::declared_types::declared_class;
use super::receivers::{call_expr_target, resolve_di_get, resolve_new_expr};
use super::scope::Scope;
use super::syntax::{field, text, unwrap_parens};
use super::types::{ClassInfo, Receiver, Target};
use std::collections::HashMap;
use tree_sitter::Node;

#[derive(Clone, Debug)]
pub(super) enum LocalType {
    Class(String),
    Call(Box<Target>),
}

// Context: per variable, (byte offset where the assignment takes effect, type or None when unknown); the latest entry at or before a use wins.
#[derive(Default)]
pub(super) struct Locals(HashMap<String, Vec<(usize, Option<LocalType>)>>);

impl Locals {
    fn set(&mut self, var: &str, at: usize, ty: Option<LocalType>) {
        self.0.entry(var.to_string()).or_default().push((at, ty));
    }

    pub(super) fn get(&self, var: &str, at: usize) -> Option<&LocalType> {
        self.0.get(var)?.iter().filter(|(p, _)| *p <= at).max_by_key(|(p, _)| *p)?.1.as_ref()
    }
}

pub(super) fn collect_params(method_node: Node, src: &str, scope: &Scope, class: Option<&ClassInfo>) -> (Locals, Vec<(String, String)>) {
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
        let Some(ty) = p.child_by_field_name("type").and_then(|t| declared_class(t, src, scope, class)) else {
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
pub(super) fn collect_local_types(node: Node, src: &str, scope: &Scope, locals: &mut Locals, this_props: &mut Vec<(String, String)>) {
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
