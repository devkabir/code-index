use super::calls::{Extracted, extract_calls};
use super::constants::collect_const_refs;
use super::declared_types::{declared_class, extract_return_type};
use super::locals::{collect_local_types, collect_params};
use super::scanner::CodebaseChainScanner;
use super::scope::{Scope, join, resolve_class};
use super::syntax::{field, text};
use super::types::{ClassInfo, MethodSnippet};
use std::path::Path;
use tree_sitter::Node;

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

impl CodebaseChainScanner {
    pub(super) fn index_class(&mut self, node: Node, src: &str, file: &Path, scope: &Scope) {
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
                    if let Some(ty) = member.child_by_field_name("type").and_then(|t| declared_class(t, src, scope, Some(&class))) {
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

    pub(super) fn add_method(&mut self, key: String, class: Option<usize>, node: Node, src: &str, file: &Path, scope: &Scope) -> usize {
        let (mut locals, promoted) = collect_params(node, src, scope, class.map(|c| &self.classes[c]));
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
            external: Vec::new(),
        });
        id
    }
}
