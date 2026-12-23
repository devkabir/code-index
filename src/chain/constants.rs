use super::scanner::CodebaseChainScanner;
use super::scope::{Scope, class_ref, join};
use super::syntax::{call_args, class_const_parts, field, string_literal, text};
use super::types::{ConstInfo, ConstRef, Receiver};
use std::fmt::Write as _;
use std::path::Path;
use tree_sitter::Node;

pub(super) fn parse_const_ref(node: Node, src: &str, scope: &Scope) -> Option<ConstRef> {
    let (cls, name) = class_const_parts(node, src).filter(|(_, name)| !name.eq_ignore_ascii_case("class"))?;
    Some(ConstRef { display: format!("{cls}::{name}"), owner: class_ref(cls, scope), name: name.to_string() })
}

pub(super) fn collect_const_refs(node: Node, src: &str, scope: &Scope, out: &mut Vec<ConstRef>) {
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

pub(super) fn define_const(call_node: Node, src: &str) -> Option<(String, String)> {
    if !field(call_node, "function", src).is_some_and(|f| f.trim_start_matches('\\').eq_ignore_ascii_case("define")) {
        return None;
    }
    let args = call_args(call_node);
    let name = string_literal(*args.first()?, src)?;
    let value = text(*args.get(1)?, src)?.trim().to_string();
    Some((name, value))
}

impl CodebaseChainScanner {
    pub(super) fn add_const(&mut self, key: String, value: String, file: &Path, line: usize) {
        let idx = self.consts.len();
        self.const_index.entry(key.to_lowercase()).or_default().push(idx);
        self.consts.push(ConstInfo {
            key,
            value,
            file_path: file.to_path_buf(),
            line,
        });
    }

    pub(super) fn index_const_decl(&mut self, node: Node, src: &str, file: &Path, prefix: &str, is_class: bool) {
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

    pub(super) fn resolve_const_value(&self, class: Option<usize>, owner: &Receiver, name: &str) -> Option<&str> {
        let fqn = match owner {
            Receiver::Own => self.classes[class?].fqn.as_str(),
            Receiver::Parent => self.classes[class?].parent.as_deref()?,
            Receiver::Class(c) => c.as_str(),
            Receiver::Prop(_) | Receiver::Call(_) => return None,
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
}
