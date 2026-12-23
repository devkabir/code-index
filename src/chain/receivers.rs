use super::locals::{LocalType, Locals};
use super::scope::{Scope, class_ref, function_candidates, resolve_class};
use super::syntax::{call_args, class_const_parts, field, string_literal, text, unwrap_parens};
use super::types::{Receiver, Target};
use tree_sitter::Node;

pub(super) fn resolve_new_expr(node: Node, src: &str, scope: &Scope) -> Option<Receiver> {
    let node = unwrap_parens(node);
    if node.kind() != "object_creation_expression" {
        return None;
    }
    let mut cursor = node.walk();
    let cls_node = node.named_children(&mut cursor).find(|c| {
        matches!(c.kind(), "name" | "qualified_name" | "relative_scope")
    })?;
    Some(class_ref(text(cls_node, src)?, scope))
}

pub(super) fn resolve_class_const(node: Node, src: &str, scope: &Scope) -> Option<Receiver> {
    let (cls, name) = class_const_parts(node, src)?;
    name.eq_ignore_ascii_case("class").then(|| class_ref(cls, scope))
}

pub(super) fn resolve_di_get(node: Node, src: &str, scope: &Scope) -> Option<Receiver> {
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

pub(super) fn call_expr_target(node: Node, src: &str, scope: &Scope, locals: &Locals) -> Option<Target> {
    let node = unwrap_parens(node);
    match node.kind() {
        "scoped_call_expression" => {
            let cls = field(node, "scope", src)?;
            let lname = field(node, "name", src)?.to_lowercase();
            Some(class_ref(cls, scope).into_target(lname))
        }
        "member_call_expression" | "nullsafe_member_call_expression" => {
            if resolve_di_get(node, src, scope).is_some() {
                return None;
            }
            let obj = node.child_by_field_name("object")?;
            let lname = field(node, "name", src)?.to_lowercase();
            Some(resolve_receiver(obj, src, scope, locals)?.into_target(lname))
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

pub(super) fn resolve_receiver(node: Node, src: &str, scope: &Scope, locals: &Locals) -> Option<Receiver> {
    let node = unwrap_parens(node);
    if let Some(r) = resolve_di_get(node, src, scope).or_else(|| resolve_new_expr(node, src, scope)) {
        return Some(r);
    }
    if text(node, src) == Some("$this") {
        return Some(Receiver::Own);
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
