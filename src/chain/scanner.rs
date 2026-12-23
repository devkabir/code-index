use super::calls::CALL_QUERY;
use super::constants::define_const;
use super::hooks::parse_hook;
use super::locals::Locals;
use super::scope::{Scope, join, parse_imports};
use super::syntax::field;
use super::types::{ClassInfo, ConstInfo, HookReg, MethodSnippet};
use ignore::WalkBuilder;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use tree_sitter::{Node, Parser, Query};

pub struct CodebaseChainScanner {
    pub(super) methods: Vec<MethodSnippet>,
    pub(super) classes: Vec<ClassInfo>,
    pub(super) class_index: HashMap<String, Vec<usize>>,
    pub(super) function_index: HashMap<String, Vec<usize>>,
    pub(super) hooks: Vec<HookReg>,
    pub(super) hook_index: HashMap<String, Vec<usize>>,
    pub(super) reverse_edges: Vec<Vec<usize>>,
    pub(super) hook_callers: HashMap<usize, Vec<usize>>,
    pub(super) consts: Vec<ConstInfo>,
    pub(super) const_index: HashMap<String, Vec<usize>>,
    pub(super) call_query: Query,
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
            .filter_entry(|e| !matches!(e.file_name().to_str(), Some(".git" | "target")))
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
                "function_call_expression" | "member_call_expression" | "nullsafe_member_call_expression" => {
                    if let Some(reg) = parse_hook(child, src, scope, file, &Locals::default()) {
                        self.hooks.push(reg);
                    } else if let Some((cname, value)) = define_const(child, src) {
                        self.add_const(cname, value, file, child.start_position().row + 1);
                    }
                    self.walk(child, src, file, scope);
                }
                _ => self.walk(child, src, file, scope),
            }
        }
    }
}
