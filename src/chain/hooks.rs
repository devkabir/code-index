use super::constants::parse_const_ref;
use super::locals::Locals;
use super::receivers::{resolve_class_const, resolve_receiver};
use super::scope::{Scope, class_ref, function_candidates};
use super::syntax::{call_args, field, string_literal, text, unwrap_parens};
use super::types::{HookConst, HookReg, Receiver, Target};
use std::path::Path;
use tree_sitter::Node;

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
            let receiver = if text(recv, src).is_some_and(|r| r.eq_ignore_ascii_case("__CLASS__")) {
                Some(Receiver::Own)
            } else {
                resolve_class_const(recv, src, scope)
                    .or_else(|| resolve_receiver(recv, src, scope, locals))
                    .or_else(|| string_literal(recv, src).map(|cls| class_ref(&cls, scope)))
            };
            return receiver.map_or(Target::Dynamic, |r| r.into_target(lname));
        }
        return Target::Dynamic;
    }
    if let Some(s) = string_literal(cb, src) {
        if let Some((cls, method)) = s.split_once("::") {
            return class_ref(cls, scope).into_target(method.to_lowercase());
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

// Context: covers add_action(), add_filter(), and ->register_callback(), which yields a @cron hook.
pub(super) fn parse_hook(call_node: Node, src: &str, scope: &Scope, file: &Path, locals: &Locals) -> Option<HookReg> {
    let is_cron = match call_node.kind() {
        "function_call_expression" if field(call_node, "function", src).is_some_and(is_hook_fn) => false,
        "member_call_expression" | "nullsafe_member_call_expression"
            if field(call_node, "name", src).is_some_and(|n| n.eq_ignore_ascii_case("register_callback")) =>
        {
            true
        }
        _ => return None,
    };
    let args = call_args(call_node);
    let [hook_arg, callback, rest @ ..] = args.as_slice() else { return None };
    let (hook, hook_const) = parse_hook_name(*hook_arg, src, scope)?;
    let (priority, priority_num) = match rest.first().and_then(|n| text(*n, src)).map(str::trim) {
        _ if is_cron => ("cron".to_string(), 10),
        None | Some("") => ("10".to_string(), 10),
        Some(p) => match p.parse::<i64>() {
            Ok(n) => (p.to_string(), n),
            // Context: constants like PHP_INT_MAX are not evaluated, so they sort last.
            Err(_) => (format!("{p} (unknown priority)"), i64::MAX),
        },
    };
    Some(HookReg {
        hook,
        hook_const,
        priority,
        priority_num,
        target: parse_hook_callback(*callback, src, scope, locals),
        line: call_node.start_position().row + 1,
        raw: text(call_node, src).and_then(|t| t.lines().next()).unwrap_or("").trim().to_string(),
        from_method: None,
        file_path: file.to_path_buf(),
        resolved: None,
        note: None,
    })
}
