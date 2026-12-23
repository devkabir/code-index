use super::constants::define_const;
use super::hooks::parse_hook;
use super::locals::Locals;
use super::receivers::{resolve_di_get, resolve_receiver};
use super::scope::{Scope, class_ref, function_candidates};
use super::syntax::text;
use super::types::{Call, HookReg, Target};
use std::path::Path;
use tree_sitter::{Node, Query, QueryCursor};

// Context: pattern order is the pattern_index used in extract_calls.
pub(super) const CALL_QUERY: &str = r#"
(member_call_expression object: (_) @target name: (name) @name)
(nullsafe_member_call_expression object: (_) @target name: (name) @name)
(scoped_call_expression scope: [(relative_scope) (name) (qualified_name)] @target name: (name) @name)
(function_call_expression function: [(name) (qualified_name)] @target)
"#;

pub(super) struct Extracted {
    pub(super) calls: Vec<Call>,
    pub(super) hooks: Vec<HookReg>,
    pub(super) defines: Vec<(String, String, usize)>,
}

pub(super) fn extract_calls(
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
        let Some(call_node) = target_node.parent() else { continue };
        let name_node = get(name_idx);
        let name = name_node.and_then(|n| text(n, src)).unwrap_or("");
        let line = name_node.unwrap_or(target_node).start_position().row + 1;
        let lname = name.to_lowercase();
        let hook = parse_hook(call_node, src, scope, file, locals);
        let is_hook = hook.is_some();
        found.hooks.extend(hook);
        let (text, target) = match m.pattern_index {
            0 | 1 => {
                if resolve_di_get(call_node, src, scope).is_some() {
                    continue;
                }
                let resolved = resolve_receiver(target_node, src, scope, locals).map_or(Target::Dynamic, |r| r.into_target(lname));
                (format!("{target}->{name}()"), resolved)
            }
            2 => (format!("{target}::{name}()"), class_ref(target, scope).into_target(lname)),
            _ => {
                if is_hook {
                    continue;
                }
                if let Some((cname, value)) = define_const(call_node, src) {
                    found.defines.push((cname, value, line));
                }
                (format!("{target}()"), Target::Func(function_candidates(scope, target)))
            }
        };
        // Context: a register_callback() call keeps its call edge so `callers` finds the scheduler; an untyped one is already recorded by its @cron hook.
        if is_hook && matches!(target, Target::Dynamic) {
            continue;
        }
        found.calls.push(Call { text, line, target });
    }
    found
}
